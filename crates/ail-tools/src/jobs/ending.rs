use std::sync::Arc;
use std::time::Duration;

use ail_harness::{OutputStop, TreeHandle};
use anyhow::{Context, Result};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout_at};

use super::{Job, wait_empty_until};

const DRAIN_GRACE: Duration = Duration::from_secs(5);
const CLEANUP_GRACE: Duration = Duration::from_secs(5);
const PIDS_LIMIT: usize = 10;

pub(super) struct Cleanup {
    tree: Result<Result<Vec<u32>>>,
    stopped_reading: bool,
}

struct Termination {
    tree: Arc<dyn TreeHandle>,
    members: Result<Vec<u32>>,
}

impl Cleanup {
    pub(super) fn tree_empty(&self) -> bool {
        self.tree.is_ok()
    }

    pub(super) fn describe(self, job: &Job) -> String {
        let mut description = match self.tree {
            Ok(Ok(pids)) => {
                let mut text = format!("ended {} process(es) left in the job", pids.len());
                if !pids.is_empty() {
                    let shown: Vec<String> =
                        pids.iter().take(PIDS_LIMIT).map(u32::to_string).collect();
                    text.push_str(": pid ");
                    text.push_str(&shown.join(", "));
                    if pids.len() > PIDS_LIMIT {
                        text.push_str(&format!(", and {} more", pids.len() - PIDS_LIMIT));
                    }
                }
                text
            }
            Ok(Err(error)) => {
                format!("ended the processes left in the job, could not list them: {error:#}")
            }
            Err(error) => {
                let text = format!("failed to end the processes left in the job: {error:#}");
                tracing::error!(
                    event = "job.cleanup_failed",
                    instance = %job.instance,
                    job_id = %job.id,
                    detail = %text,
                );
                text
            }
        };
        if self.stopped_reading {
            description.push_str("; stopped reading output still open");
        }
        description.replace(['\r', '\n'], " ")
    }
}

impl Job {
    pub(super) async fn drain(
        &self,
        mut pumps: JoinHandle<Result<()>>,
        stoppers: [OutputStop; 2],
    ) -> (Result<()>, Option<Cleanup>) {
        let drain_until = Instant::now() + DRAIN_GRACE;
        if let Ok(drained) = timeout_at(drain_until, &mut pumps).await {
            return (joined(drained), None);
        }
        let deadline = drain_until + CLEANUP_GRACE;
        let Some(termination) = self.end_leftovers() else {
            return (self.stop_readers(stoppers, pumps).await, None);
        };
        let collect = async {
            if let Ok(drained) = timeout_at(deadline, &mut pumps).await {
                (joined(drained), false)
            } else {
                (self.stop_readers(stoppers, pumps).await, true)
            }
        };
        let confirm = async {
            let Termination { tree, members } = termination?;
            wait_empty_until(&tree, deadline)
                .await
                .context("confirming the job process tree is empty")?;
            Ok(members)
        };
        let ((drained, stopped_reading), tree) = tokio::join!(collect, confirm);
        (
            drained,
            Some(Cleanup {
                tree,
                stopped_reading,
            }),
        )
    }

    fn end_leftovers(&self) -> Option<Result<Termination>> {
        let state = self.state.lock().expect("job state mutex poisoned");
        if state.killing {
            return None;
        }
        let tree = state.tree.clone().expect("running job owns its tree");
        drop(state);
        let members = tree.pids().context("listing processes left in the job");
        if let Err(error) = &members {
            tracing::error!(
                event = "job.cleanup_failed",
                instance = %self.instance,
                job_id = %self.id,
                detail = %format!("{error:#}"),
            );
        }
        Some(
            tree.terminate()
                .context("terminating the job process tree")
                .map(|()| Termination { tree, members }),
        )
    }

    async fn stop_readers(
        &self,
        stoppers: [OutputStop; 2],
        pumps: JoinHandle<Result<()>>,
    ) -> Result<()> {
        let mut cancelled = Ok(());
        for stopper in stoppers {
            let stopped = stopper
                .cancel()
                .await
                .with_context(|| format!("cancelling an output reader of job {}", self.id));
            if let Err(error) = &stopped {
                tracing::error!(
                    event = "job.cleanup_failed",
                    instance = %self.instance,
                    job_id = %self.id,
                    detail = %format!("{error:#}"),
                );
            }
            cancelled = cancelled.and(stopped);
        }
        let drained = joined(pumps.await);
        cancelled.and(drained)
    }
}

fn joined(result: Result<Result<()>, tokio::task::JoinError>) -> Result<()> {
    result.context("joining the output readers")?
}
