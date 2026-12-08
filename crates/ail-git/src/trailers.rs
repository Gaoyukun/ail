use std::ffi::OsString;
use std::fs;
use std::path::Path;

use crate::cli::CliGit;
use crate::run::GitCall;
use crate::{GIT_FAILED, GitError, WORKTREE_TRAILER};

const SCRATCH: &str = ".trailers";
const MESSAGE: &str = "message";

#[cfg(windows)]
const NO_CONFIG: &str = "NUL";
#[cfg(not(windows))]
const NO_CONFIG: &str = "/dev/null";

fn io_failure(path: &Path, error: std::io::Error) -> GitError {
    GitError::new(GIT_FAILED, format!("{}: {error}", path.display()))
}

pub(crate) fn add(git: &CliGit, worktree: &Path, message: &str, worktree_id: &str) -> Result<Vec<u8>, GitError> {
    let group = worktree
        .parent()
        .ok_or_else(|| GitError::new(GIT_FAILED, format!("{} has no parent directory", worktree.display())))?;
    let scratch = group.join(SCRATCH);
    if scratch.exists() {
        fs::remove_dir_all(&scratch).map_err(|error| io_failure(&scratch, error))?;
    }
    fs::create_dir_all(&scratch).map_err(|error| io_failure(&scratch, error))?;
    let file = scratch.join(MESSAGE);
    let mut message = message.as_bytes().to_vec();
    fs::write(&file, &message).map_err(|error| io_failure(&file, error))?;
    let trailer = format!("{WORKTREE_TRAILER}: {worktree_id}");
    let mut call = GitCall::new(
        Some(&scratch),
        &[
            "interpret-trailers",
            "--in-place",
            "--no-divider",
            "--where=end",
            "--if-exists=addIfDifferent",
            "--if-missing=add",
            "--trailer",
            &trailer,
            MESSAGE,
        ],
    );
    call.env = vec![
        ("GIT_DIR".to_string(), scratch.clone().into_os_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), OsString::from("1")),
        ("GIT_CONFIG_GLOBAL".to_string(), OsString::from(NO_CONFIG)),
    ];
    git.succeed(&call)?;
    let added = fs::read(&file).map_err(|error| io_failure(&file, error))?;
    if keyed(&added) != keyed(&message) {
        let separated = added[..added.len() - closing(&added)].ends_with(format!("\n\n{trailer}").as_bytes());
        let closed = closing(&message);
        let ending = message.split_off(message.len() - closed);
        message.extend_from_slice(if separated { b"\n\n" } else { b"\n" });
        message.extend_from_slice(format!("{trailer}\n").as_bytes());
        message.extend(ending.iter().skip(1));
    }
    fs::remove_dir_all(&scratch).map_err(|error| io_failure(&scratch, error))?;
    Ok(message)
}

pub(crate) fn carries(message: &[u8], worktree_id: &str) -> bool {
    values(message).any(|value| value == worktree_id.as_bytes())
}

fn closing(message: &[u8]) -> usize {
    message
        .iter()
        .rev()
        .take_while(|byte| **byte == b'\n')
        .count()
}

fn keyed(message: &[u8]) -> usize {
    values(message).count()
}

fn values(message: &[u8]) -> impl Iterator<Item = &[u8]> {
    message.split(|byte| *byte == b'\n').filter_map(|line| {
        if line.len() <= WORKTREE_TRAILER.len()
            || !line[..WORKTREE_TRAILER.len()].eq_ignore_ascii_case(WORKTREE_TRAILER.as_bytes())
        {
            return None;
        }
        let rest = &line[WORKTREE_TRAILER.len()..];
        let separator = rest.iter().position(|byte| *byte != b' ' && *byte != b'\t')?;
        if rest[separator] != b':' {
            return None;
        }
        Some(rest[separator + 1..].trim_ascii())
    })
}
