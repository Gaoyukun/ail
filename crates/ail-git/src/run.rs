use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{GIT_FAILED, GitError};

const STDERR_TAIL: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCall {
    pub dir: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(String, OsString)>,
    pub input: Option<Vec<u8>>,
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

impl GitRunner for SystemGit {
    fn run(&self, call: &GitCall) -> Result<GitOutput, GitError> {
        let mut command = Command::new("git");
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
            (Some(bytes), Some(mut stdin)) => Some(std::thread::spawn(move || stdin.write_all(&bytes))),
            _ => None,
        };
        let output = child.wait_with_output().map_err(failed)?;
        if let Some(writer) = writer {
            let written = writer
                .join()
                .map_err(|_| GitError::new(GIT_FAILED, format!("{}: the stdin writer panicked", call.describe())))?;
            if let Err(err) = written
                && output.status.success()
            {
                return Err(failed(err));
            }
        }
        Ok(GitOutput {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}
