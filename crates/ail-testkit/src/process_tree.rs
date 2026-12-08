use std::io;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ail_harness::{ProcessTree, TreeChild, TreeCommand, TreeHandle, TreeProcess};
use futures_util::future::BoxFuture;

const WAIT_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, Default)]
pub struct FaultProcessTree;

impl ProcessTree for FaultProcessTree {
    fn spawn(&self, command: &TreeCommand) -> io::Result<TreeProcess> {
        let (stdin_read, stdin) = io::pipe()?;
        let (stdout, stdout_write) = io::pipe()?;
        let (stderr, stderr_write) = io::pipe()?;
        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .current_dir(&command.cwd)
            .envs(&command.env)
            .stdin(Stdio::from(stdin_read))
            .stdout(Stdio::from(stdout_write))
            .stderr(Stdio::from(stderr_write));
        for name in &command.env_remove {
            process.env_remove(name);
        }
        let child = process.spawn()?;
        drop(process);
        let pid = child.id();
        let survivor = Arc::new(Survivor {
            child: Mutex::new(child),
        });
        Ok(TreeProcess {
            tree: survivor.clone(),
            child: Box::new(SurvivorChild { pid, survivor }),
            stdin,
            stdout,
            stderr,
        })
    }
}

struct Survivor {
    child: Mutex<Child>,
}

impl Survivor {
    fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.child
            .lock()
            .expect("fault process tree child mutex poisoned")
            .try_wait()
    }
}

impl TreeHandle for Survivor {
    fn pids(&self) -> io::Result<Vec<u32>> {
        let child = self
            .child
            .lock()
            .expect("fault process tree child mutex poisoned");
        let pid = child.id();
        drop(child);
        Ok(match self.try_wait()? {
            Some(_) => Vec::new(),
            None => vec![pid],
        })
    }

    fn terminate(&self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Survivor {
    fn drop(&mut self) {
        let child = self
            .child
            .get_mut()
            .expect("fault process tree child mutex poisoned");
        if child
            .try_wait()
            .expect("poll the fault process tree child")
            .is_none()
        {
            child.kill().expect("kill the fault process tree child");
            child.wait().expect("reap the fault process tree child");
        }
    }
}

struct SurvivorChild {
    pid: u32,
    survivor: Arc<Survivor>,
}

impl TreeChild for SurvivorChild {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn wait(self: Box<Self>) -> BoxFuture<'static, io::Result<ExitStatus>> {
        Box::pin(async move {
            loop {
                if let Some(status) = self.survivor.try_wait()? {
                    return Ok(status);
                }
                tokio::time::sleep(WAIT_POLL).await;
            }
        })
    }
}
