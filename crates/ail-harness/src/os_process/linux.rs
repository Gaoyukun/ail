use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::{fs, io};

use futures_util::future::BoxFuture;
use tokio::process::Command;

use crate::process::{TreeChild, TreeCommand, TreeHandle, TreeProcess};

pub(super) fn program_candidates(
    program: &Path,
    _variable: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<PathBuf> {
    vec![program.into()]
}

pub(super) fn is_program(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
        && unsafe { libc::faccessat(libc::AT_FDCWD, name.as_ptr(), libc::X_OK, libc::AT_EACCESS) }
            == 0
}

struct Tree(i32);

impl TreeHandle for Tree {
    fn pids(&self) -> io::Result<Vec<u32>> {
        if !self.signal(0)? {
            return Ok(Vec::new());
        }
        let mut members = Vec::new();
        for entry in fs::read_dir("/proc")? {
            let entry = entry?;
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let stat = match fs::read(entry.path().join("stat")) {
                Ok(stat) => stat,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let Some(end) = stat.iter().rposition(|byte| *byte == b')') else {
                continue;
            };
            let mut fields = stat[end + 1..]
                .split(u8::is_ascii_whitespace)
                .filter(|field| !field.is_empty());
            let state = fields.next();
            let group = fields
                .nth(1)
                .and_then(|group| std::str::from_utf8(group).ok())
                .and_then(|group| group.parse().ok());
            if state != Some(b"Z".as_slice()) && group == Some(self.0) {
                members.push(pid);
            }
        }
        Ok(members)
    }

    fn terminate(&self) -> io::Result<()> {
        self.signal(libc::SIGKILL).map(|_| ())
    }
}

impl Tree {
    fn signal(&self, signal: i32) -> io::Result<bool> {
        if unsafe { libc::killpg(self.0, signal) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(false);
        }
        Err(error)
    }
}

struct Child {
    child: tokio::process::Child,
    pid: u32,
}

impl TreeChild for Child {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn wait(mut self: Box<Self>) -> BoxFuture<'static, io::Result<ExitStatus>> {
        Box::pin(async move { self.child.wait().await })
    }
}

#[derive(Default)]
pub(super) struct Launcher;

impl Launcher {
    pub(super) fn spawn(&self, exe: &Path, command: &TreeCommand) -> io::Result<TreeProcess> {
        let (reader, stdin) = io::pipe()?;
        let (stdout, output) = io::pipe()?;
        let (stderr, error) = io::pipe()?;
        let mut launch = Command::new(exe);
        for name in &command.env_remove {
            launch.env_remove(name);
        }
        let child = launch
            .arg0(&command.program)
            .args(&command.args)
            .current_dir(&command.cwd)
            .envs(&command.env)
            .stdin(Stdio::from(reader))
            .stdout(output)
            .stderr(error)
            .process_group(0)
            .spawn()?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("the new process has no PID"))?;
        Ok(TreeProcess {
            tree: Arc::new(Tree(pid as i32)),
            child: Box::new(Child { child, pid }),
            stdin,
            stdout,
            stderr,
        })
    }
}
