mod cli;
mod run;
mod trailers;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

pub use cli::CliGit;
pub use run::{GitCall, GitOutput, GitRunner, SystemGit, run_with_remove_retry};

pub const HEAD_MISMATCH: &str = "HEAD_MISMATCH";
pub const WORKTREE_DIRTY: &str = "WORKTREE_DIRTY";
pub const CHECKOUT_DIRTY: &str = "CHECKOUT_DIRTY";
pub const NOTHING_TO_LAND: &str = "NOTHING_TO_LAND";
pub const MERGE_CONFLICT: &str = "MERGE_CONFLICT";
pub const GIT_FAILED: &str = "GIT_FAILED";
pub const NOT_FOUND: &str = "NOT_FOUND";
pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";

pub const WORKTREES_DIR: &str = ".worktrees";
pub const BRANCH_PREFIX: &str = "ail/";
pub const WORKTREE_TRAILER: &str = "Ail-Worktree";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitError {
    pub code: &'static str,
    pub message: String,
}

impl GitError {
    pub fn new(code: &'static str, message: impl Into<String>) -> GitError {
        GitError {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for GitError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub commit: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub head: String,
    pub clean: bool,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landing {
    pub worktree_id: String,
    pub target: String,
    pub expected_head: String,
    pub message: String,
}

pub trait GitOps: Send + Sync {
    fn ensure_clone(&self, dir: &Path, remote: Option<&str>, branch: Option<&str>) -> Result<String, GitError>;
    fn head(&self, dir: &Path) -> Result<String, GitError>;
    fn read_committed(&self, dir: &Path, pathspecs: &[&str]) -> Result<Committed, GitError>;
    fn worktree_add(&self, repo: &Path, name: &str, base: &str) -> Result<Worktree, GitError>;
    fn inspect(&self, repo: &Path, name: &str, base: &str) -> Result<Inspection, GitError>;
    fn land(&self, repo: &Path, name: &str, landing: &Landing) -> Result<String, GitError>;
    fn discard(&self, repo: &Path, name: &str) -> Result<(), GitError>;
}

pub fn worktree_branch(name: &str) -> String {
    format!("{BRANCH_PREFIX}{name}")
}

pub fn worktree_path(repo: &Path, name: &str) -> Result<PathBuf, GitError> {
    let mut parts = Path::new(name).components();
    let single = matches!((parts.next(), parts.next()), (Some(Component::Normal(part)), None) if part == name);
    if !single || name.contains(['/', '\\']) {
        return Err(GitError::new(
            INVALID_ARGUMENT,
            format!("worktree name {name:?} is not a single directory name"),
        ));
    }
    let repo = std::path::absolute(repo)
        .map_err(|err| GitError::new(GIT_FAILED, format!("cannot resolve {}: {err}", repo.display())))?;
    let (Some(projects), Some(project)) = (repo.parent(), repo.file_name()) else {
        return Err(GitError::new(
            INVALID_ARGUMENT,
            format!("{} is not a project checkout inside a projects directory", repo.display()),
        ));
    };
    Ok(projects.join(WORKTREES_DIR).join(name).join(project))
}
