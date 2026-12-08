use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, PipeReader, PipeWriter};
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::Arc;

use futures_util::future::BoxFuture;

#[derive(Clone, PartialEq, Eq)]
pub struct TreeCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub env_remove: Vec<String>,
}

impl fmt::Debug for TreeCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TreeCommand")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("env_remove", &self.env_remove)
            .finish()
    }
}

pub struct TreeProcess {
    pub tree: Arc<dyn TreeHandle>,
    pub child: Box<dyn TreeChild>,
    pub stdin: PipeWriter,
    pub stdout: PipeReader,
    pub stderr: PipeReader,
}

pub trait ProcessTree: Send + Sync {
    fn spawn(&self, command: &TreeCommand) -> io::Result<TreeProcess>;
}

pub trait TreeHandle: Send + Sync {
    fn pids(&self) -> io::Result<Vec<u32>>;

    fn terminate(&self) -> io::Result<()>;
}

pub trait TreeChild: Send {
    fn pid(&self) -> u32;

    fn wait(self: Box<Self>) -> BoxFuture<'static, io::Result<ExitStatus>>;
}
