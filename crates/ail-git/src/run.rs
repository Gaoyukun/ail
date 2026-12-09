use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::{GIT_FAILED, GitError};

const STDERR_TAIL: usize = 2000;
const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(120);
const HEAVY_GIT_TIMEOUT: Duration = Duration::from_secs(480);
const REMOVE_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(150),
    Duration::from_millis(300),
    Duration::from_millis(600),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCall {
    pub dir: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(String, OsString)>,
    pub input: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub trait GitRunner: Send + Sync {
    fn run(&self, call: &GitCall) -> Result<GitOutput, GitError>;
}

impl GitCall {
    pub fn new(dir: Option<&Path>, args: &[&str]) -> GitCall {
        GitCall {
            dir: dir.map(Path::to_path_buf),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            env: Vec::new(),
            input: None,
            timeout: None,
        }
    }

    pub fn effective_timeout(&self) -> Duration {
        if let Some(timeout) = self.timeout {
            return timeout;
        }
        let subcmd = self
            .args
            .iter()
            .find(|arg| !arg.starts_with('-'))
            .map(String::as_str);
        match subcmd {
            Some("clone" | "fetch" | "pull" | "push" | "submodule" | "worktree" | "gc") => HEAVY_GIT_TIMEOUT,
            _ => DEFAULT_GIT_TIMEOUT,
        }
    }

    pub fn describe(&self) -> String {
        match &self.dir {
            Some(dir) => format!("git {} (in {})", self.args.join(" "), dir.display()),
            None => format!("git {}", self.args.join(" ")),
        }
    }

    pub fn failed(&self, output: &GitOutput) -> GitError {
        let status = match output.code {
            Some(code) => format!("exit code {code}"),
            None => "a signal".to_string(),
        };
        GitError::new(
            GIT_FAILED,
            format!("{} exited with {status}: {}", self.describe(), stderr_tail(&output.stderr)),
        )
    }
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let start = text.len().saturating_sub(STDERR_TAIL);
    let start = (start..text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(text.len());
    text[start..].to_string()
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemGit;

impl SystemGit {
    fn run_once(&self, call: &GitCall) -> Result<GitOutput, GitError> {
        let mut command = Command::new("git");
        #[cfg(windows)]
        command.args(["-c", "core.longpaths=true"]);
        if let Some(dir) = &call.dir {
            command.arg("-C").arg(dir);
        }
        command
            .args(&call.args)
            .envs(call.env.iter().map(|(key, value)| (key, value)))
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(if call.input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let failed = |err: std::io::Error| GitError::new(GIT_FAILED, format!("{} could not run: {err}", call.describe()));
        let mut child = command.spawn().map_err(failed)?;
        let writer = match (call.input.clone(), child.stdin.take()) {
            (Some(bytes), Some(mut stdin)) => Some(thread::spawn(move || stdin.write_all(&bytes))),
            _ => None,
        };
        let mut out_pipe = child.stdout.take().expect("piped stdout");
        let mut err_pipe = child.stderr.take().expect("piped stderr");
        let out_reader = thread::spawn(move || {
            let mut buf = Vec::new();
            out_pipe.read_to_end(&mut buf).map(|_| buf)
        });
        let err_reader = thread::spawn(move || {
            let mut buf = Vec::new();
            err_pipe.read_to_end(&mut buf).map(|_| buf)
        });

        let limit = call.effective_timeout();
        let deadline = Instant::now() + limit;
        let mut poll = Duration::from_millis(1);
        let status = loop {
            if let Some(status) = child.try_wait().map_err(failed)? {
                break status;
            }
            let now = Instant::now();
            if now >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                if let Some(w) = writer {
                    let _ = w.join();
                }
                return Err(GitError::new(
                    GIT_FAILED,
                    format!("{} timed out after {:?}", call.describe(), limit),
                ));
            }
            thread::sleep(poll.min(deadline - now));
            poll = (poll * 2).min(Duration::from_millis(10));
        };

        let stdout = out_reader
            .join()
            .map_err(|_| GitError::new(GIT_FAILED, format!("{}: stdout reader panicked", call.describe())))?
            .map_err(failed)?;
        let stderr = err_reader
            .join()
            .map_err(|_| GitError::new(GIT_FAILED, format!("{}: stderr reader panicked", call.describe())))?
            .map_err(failed)?;

        if let Some(writer) = writer {
            let written = writer
                .join()
                .map_err(|_| GitError::new(GIT_FAILED, format!("{}: the stdin writer panicked", call.describe())))?;
            if let Err(err) = written
                && status.success()
            {
                return Err(failed(err));
            }
        }
        Ok(GitOutput {
            code: status.code(),
            stdout,
            stderr,
        })
    }
}

impl GitRunner for SystemGit {
    fn run(&self, call: &GitCall) -> Result<GitOutput, GitError> {
        run_with_remove_retry(call, &REMOVE_RETRY_DELAYS, || self.run_once(call))
    }
}

fn is_worktree_remove(args: &[String]) -> bool {
    args.len() >= 2 && args[0] == "worktree" && args[1] == "remove"
}

fn is_transient_lock_stderr(stderr: &[u8]) -> bool {
    let lower = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    [
        "permission denied",
        "access is denied",
        "sharing violation",
        "used by another process",
        "device or resource busy",
        "directory not empty",
        "invalid argument",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub fn run_with_remove_retry(
    call: &GitCall,
    delays: &[Duration],
    mut exec: impl FnMut() -> Result<GitOutput, GitError>,
) -> Result<GitOutput, GitError> {
    let mut output = exec()?;
    if !is_worktree_remove(&call.args) {
        return Ok(output);
    }
    for delay in delays {
        if output.code == Some(0) || !is_transient_lock_stderr(&output.stderr) {
            break;
        }
        if !delay.is_zero() {
            thread::sleep(*delay);
        }
        output = exec()?;
    }
    Ok(output)
}
