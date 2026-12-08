use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, timeout};

use crate::process::{ProcessTree, TreeCommand, TreeHandle};

use super::wire::Wire;

const STDERR_TAIL_LINES: usize = 8;
const STDERR_LINE_CHARS: usize = 512;
const GRACEFUL_EXIT: Duration = Duration::from_millis(1500);
const TERMINATED_EXIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(10);

struct WriteLine {
    line: String,
    done: oneshot::Sender<io::Result<()>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub error: Option<String>,
}

pub(crate) struct Adapter {
    tree: Arc<dyn TreeHandle>,
    pub pid: u32,
    input: Mutex<Option<mpsc::UnboundedSender<WriteLine>>>,
    exited: watch::Receiver<Option<Exit>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    stderr_done: watch::Receiver<bool>,
    secrets: Arc<Vec<String>>,
    pub program: String,
    session: String,
    instance: String,
    closing: AsyncMutex<()>,
}

impl Adapter {
    pub fn spawn(
        tree: &dyn ProcessTree,
        command: &TreeCommand,
        wire: Arc<Wire>,
        hidden: &[String],
    ) -> io::Result<(Arc<Adapter>, mpsc::UnboundedReceiver<io::Result<String>>)> {
        let process = tree.spawn(command)?;
        let pid = process.child.pid();
        let (exited_tx, exited) = watch::channel(None);
        let (input_tx, mut input_rx) = mpsc::unbounded_channel::<WriteLine>();
        let (output_tx, output_rx) = mpsc::unbounded_channel();
        let (stderr_tx, stderr_done) = watch::channel(false);
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let mut secrets = secret_values(command);
        secrets.extend(hidden.iter().filter(|value| !value.is_empty()).cloned());
        let secrets = Arc::new(secrets);
        let adapter = Arc::new(Adapter {
            tree: process.tree,
            pid,
            input: Mutex::new(Some(input_tx)),
            exited,
            stderr: Arc::clone(&stderr),
            stderr_done,
            secrets: Arc::clone(&secrets),
            program: command.program.display().to_string(),
            session: wire.session().to_string(),
            instance: wire.instance().to_string(),
            closing: AsyncMutex::new(()),
        });
        let wait = process.child.wait();
        tokio::spawn(async move {
            let exit = match wait.await {
                Ok(status) => Exit {
                    code: status.code(),
                    signal: signal_of(&status),
                    error: None,
                },
                Err(e) => Exit {
                    code: None,
                    signal: None,
                    error: Some(e.to_string()),
                },
            };
            exited_tx.send_replace(Some(exit));
        });
        let mut stdin = process.stdin;
        tokio::task::spawn_blocking(move || {
            while let Some(WriteLine { line, done }) = input_rx.blocking_recv() {
                let result = stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.write_all(b"\n"))
                    .and_then(|()| stdin.flush());
                let failed = result.is_err();
                if done.send(result).is_err() || failed {
                    break;
                }
            }
        });
        let stdout = process.stdout;
        tokio::task::spawn_blocking(move || {
            for line in BufReader::new(stdout).lines() {
                let line = line.and_then(|line| {
                    wire.inbound(&line).map_err(io::Error::other)?;
                    Ok(line)
                });
                let failed = line.is_err();
                if output_tx.send(line).is_err() || failed {
                    break;
                }
            }
        });
        let stderr_pipe = process.stderr;
        tokio::task::spawn_blocking(move || {
            for line in BufReader::new(stderr_pipe).split(b'\n') {
                let Ok(line) = line else {
                    break;
                };
                let line = sanitize(String::from_utf8_lossy(&line).trim(), &secrets);
                if !line.is_empty() {
                    let mut tail = stderr.lock().expect("stderr tail mutex poisoned");
                    if tail.len() == STDERR_TAIL_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(line);
                }
            }
            stderr_tx.send_replace(true);
        });
        Ok((adapter, output_rx))
    }

    pub async fn send(&self, line: String) -> io::Result<()> {
        let (done, wait) = oneshot::channel();
        {
            let input = self.input.lock().expect("adapter input mutex poisoned");
            input
                .as_ref()
                .ok_or_else(closed_pipe)?
                .send(WriteLine { line, done })
                .map_err(|_| closed_pipe())?;
        }
        wait.await.map_err(|_| closed_pipe())?
    }

    pub async fn wait_exit(&self) -> Exit {
        let mut exited = self.exited.clone();
        let exit = exited
            .wait_for(Option::is_some)
            .await
            .expect("the exit watcher keeps its sender until it reports");
        exit.clone().expect("waited for an exit")
    }

    pub fn exited(&self) -> Option<Exit> {
        self.exited.borrow().clone()
    }

    pub async fn output_tail(&self) -> String {
        let mut done = self.stderr_done.clone();
        let _ = timeout(Duration::from_millis(250), done.wait_for(|done| *done)).await;
        let tail = self.stderr.lock().expect("stderr tail mutex poisoned");
        tail.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    pub fn pids(&self) -> io::Result<Vec<u32>> {
        self.tree.pids()
    }

    pub fn redact(&self, message: &str) -> String {
        let mut message = message.to_string();
        for value in self.secrets.iter() {
            if message.contains(value.as_str()) {
                message = message.replace(value.as_str(), "[redacted]");
            }
        }
        message
    }

    pub async fn close(&self) -> Result<(), Vec<u32>> {
        let _closing = self.closing.lock().await;
        self.input
            .lock()
            .expect("adapter input mutex poisoned")
            .take();
        if self.wait_empty(GRACEFUL_EXIT).await {
            return Ok(());
        }
        if let Err(e) = self.tree.terminate() {
            tracing::error!(
                event = "harness.terminate_failed",
                instance = %self.instance,
                session_id = %self.session,
                pid = self.pid,
                program = %self.program,
                error = %e,
            );
        }
        if self.wait_empty(TERMINATED_EXIT).await {
            return Ok(());
        }
        Err(self.tree.pids().unwrap_or_else(|e| {
            tracing::error!(
                event = "harness.tree_unreadable",
                instance = %self.instance,
                session_id = %self.session,
                pid = self.pid,
                program = %self.program,
                error = %e,
            );
            vec![self.pid]
        }))
    }

    async fn wait_empty(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            match self.tree.pids() {
                Ok(pids) if pids.is_empty() => return true,
                Ok(_) => {}
                Err(e) => {
                    tracing::error!(
                        event = "harness.tree_unreadable",
                        instance = %self.instance,
                        session_id = %self.session,
                        pid = self.pid,
                        program = %self.program,
                        error = %e,
                    );
                    return false;
                }
            }
            if Instant::now() >= deadline {
                return false;
            }
            sleep(POLL).await;
        }
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        if matches!(self.tree.pids(), Ok(pids) if !pids.is_empty())
            && let Err(e) = self.tree.terminate()
        {
            tracing::error!(
                event = "harness.terminate_failed",
                instance = %self.instance,
                session_id = %self.session,
                pid = self.pid,
                program = %self.program,
                error = %e,
            );
        }
    }
}

#[cfg(unix)]
fn signal_of(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn signal_of(_: &std::process::ExitStatus) -> Option<i32> {
    None
}

fn closed_pipe() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "adapter stdin closed")
}

fn secret_values(command: &TreeCommand) -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .chain(command.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .filter(|(key, value)| sensitive(key) && !value.is_empty())
        .map(|(_, value)| value)
        .collect()
}

fn sensitive(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "private_key",
        "authorization",
        "_auth",
    ]
    .iter()
    .any(|name| text.contains(name))
}

fn sanitize(text: &str, secrets: &[String]) -> String {
    let lower = text.to_ascii_lowercase();
    let labelled = text
        .split_once([':', '='])
        .is_some_and(|(key, _)| sensitive(key));
    if labelled
        || ["bearer ", "sk-", "ghp_", "github_pat_", "eyj", "-----begin"]
            .iter()
            .any(|prefix| lower.contains(prefix))
        || secrets.iter().any(|value| text.contains(value.as_str()))
    {
        return "[redacted]".into();
    }
    text.chars()
        .filter(|c| !c.is_control())
        .take(STDERR_LINE_CHARS)
        .collect()
}
