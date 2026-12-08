use std::fs::File;
use std::sync::Arc;

use ail_proto::fam::tool::{JobEnded, JobOutput, JobStarted, Release};
use ail_proto::{Empty, Link, Msg};
use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

use super::{Job, JobHost, Status, encode, preview, storage};

const CHUNK_BYTES: u64 = 1024 * 1024;
const BATCH_BYTES: u64 = 4 * 1024 * 1024;

struct Pending {
    job: Arc<Job>,
    msgs: Vec<Msg>,
    release: Option<Msg>,
    state: Option<Status>,
    bytes: u64,
}

pub(super) async fn run(host: JobHost, link: Link, stop: CancellationToken) {
    let reported = tokio::select! {
        _ = stop.cancelled() => return,
        reported = report(&host, &link) => reported,
    };
    if let Err(error) = reported {
        tracing::warn!(
            event = "job.report_failed",
            instance = %host.0.instance,
            detail = %format!("{error:#}"),
        );
    }
}

async fn report(host: &JobHost, link: &Link) -> Result<()> {
    loop {
        let batch = {
            let host = host.clone();
            tokio::task::spawn_blocking(move || host.pending())
                .await
                .context("joining the job report reader")??
        };
        if batch.is_empty() {
            host.0.reports.changed.notified().await;
            continue;
        }
        for pending in &batch {
            for msg in &pending.msgs {
                link.send(msg.clone())
                    .with_context(|| format!("reporting job {}", pending.job.id))?;
            }
        }
        for pending in &batch {
            if let Some(release) = &pending.release {
                link.request(release.clone())
                    .await
                    .with_context(|| format!("releasing the resource slot of job {}", pending.job.id))?;
            }
        }
        link.request(Msg::new("link", "ping", Empty {})?)
            .await
            .context("confirming that the Desk received the job reports")?;
        tokio::task::spawn_blocking(move || {
            batch
                .into_iter()
                .try_for_each(|pending| pending.job.delivered(pending.state, pending.bytes))
        })
        .await
        .context("joining the job report recorder")??;
    }
}

impl JobHost {
    fn pending(&self) -> Result<Vec<Pending>> {
        let jobs: Vec<Arc<Job>> = self
            .0
            .registry
            .lock()
            .expect("job registry mutex poisoned")
            .jobs
            .values()
            .cloned()
            .collect();
        let mut budget = BATCH_BYTES;
        let mut batch = Vec::new();
        for job in jobs {
            if budget == 0 {
                break;
            }
            if let Some(pending) = job.pending(&mut budget)? {
                batch.push(pending);
            }
        }
        Ok(batch)
    }
}

impl Job {
    fn pending(self: &Arc<Self>, budget: &mut u64) -> Result<Option<Pending>> {
        let state = self.state.lock().expect("job state mutex poisoned");
        let meta = &state.meta;
        if !meta.desk_job() || state.unsaved || meta.reported(state.len) {
            return Ok(None);
        }
        let now = storage::now_ms()?;
        let mut msgs = Vec::new();
        let mut release = None;
        let mut sent = meta.desk_state;
        let mut bytes = meta.desk_bytes;
        if sent.is_none() {
            let started = match &meta.slot {
                Some(slot) if !slot.granted => Status::Queued,
                _ => Status::Running,
            };
            msgs.push(Msg::new(
                "tool",
                "job_started",
                JobStarted {
                    job_id: self.id.clone(),
                    session_id: meta.session_id.clone(),
                    call_id: self.id.clone(),
                    command: preview(&meta.command),
                    resource: meta.slot.as_ref().map(|slot| slot.key.clone()),
                    state: started,
                    age_ms: now.saturating_sub(meta.started_at_ms),
                },
            )?);
            sent = Some(started);
        }
        if !meta.log_removed && bytes < state.len {
            let path = self.dir.join("output.log");
            let mut log =
                File::open(&path).with_context(|| format!("opening {}", path.display()))?;
            while bytes < state.len && *budget > 0 {
                let end = state.len.min(bytes + CHUNK_BYTES.min(*budget));
                let data = storage::bytes(&mut log, bytes, end)
                    .with_context(|| format!("reading {}", path.display()))?;
                msgs.push(Msg::new(
                    "tool",
                    "job_output",
                    JobOutput {
                        job_id: self.id.clone(),
                        session_id: meta.session_id.clone(),
                        offset: bytes,
                        data: encode(&data),
                    },
                )?);
                *budget -= end - bytes;
                bytes = end;
            }
        }
        let caught_up = meta.log_removed || bytes >= state.len;
        if !meta.active() && caught_up && sent != Some(meta.status) && state.watchers == 0 {
            let ended = meta.ended_at_ms.context("an ended job has an end time")?;
            msgs.push(Msg::new(
                "tool",
                "job_ended",
                JobEnded {
                    job_id: self.id.clone(),
                    session_id: meta.session_id.clone(),
                    state: meta.status,
                    exit_code: meta.exit_code,
                    age_ms: now.saturating_sub(ended),
                    notify: !meta.end_shown,
                },
            )?);
            if let Some(slot) = meta.slot.as_ref().filter(|slot| slot.granted) {
                release = Some(Msg::new(
                    "tool",
                    "release",
                    Release {
                        session_id: meta.session_id.clone(),
                        resource: slot.key.clone(),
                        request_id: self.id.clone(),
                    },
                )?);
            }
            sent = Some(meta.status);
        }
        if msgs.is_empty() {
            return Ok(None);
        }
        Ok(Some(Pending {
            job: self.clone(),
            msgs,
            release,
            state: sent,
            bytes,
        }))
    }

    fn delivered(&self, state: Option<Status>, bytes: u64) -> Result<()> {
        let mut run = self.state.lock().expect("job state mutex poisoned");
        let previous = (run.meta.desk_state, run.meta.desk_bytes);
        run.meta.desk_state = match (previous.0, state) {
            (Some(Status::Running), Some(Status::Queued)) => previous.0,
            _ => state,
        };
        run.meta.desk_bytes = bytes;
        if let Err(error) = storage::save_meta(&self.dir, &run.meta) {
            (run.meta.desk_state, run.meta.desk_bytes) = previous;
            return Err(error);
        }
        drop(run);
        if state.is_some() {
            self.known.send_replace(true);
        }
        Ok(())
    }
}
