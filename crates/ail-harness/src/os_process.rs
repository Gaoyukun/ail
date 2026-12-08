use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use crate::process::{ProcessTree, TreeCommand, TreeProcess};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;
#[cfg(windows)]
pub use windows::JobTree;

#[cfg_attr(unix, path = "os_process/output_linux.rs")]
#[cfg_attr(windows, path = "os_process/output_windows.rs")]
pub mod output;

#[derive(Default)]
pub struct OsProcessTree {
    launcher: os::Launcher,
}

impl OsProcessTree {
    pub fn new() -> OsProcessTree {
        OsProcessTree::default()
    }
}

impl ProcessTree for OsProcessTree {
    fn spawn(&self, command: &TreeCommand) -> io::Result<TreeProcess> {
        let exe = find_program(&command.program, &command.env, &command.cwd).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "{} not found from {}",
                    command.program.display(),
                    command.cwd.display()
                ),
            )
        })?;
        self.launcher.spawn(&exe, command).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "starting {} in {}: {error}",
                    exe.display(),
                    command.cwd.display()
                ),
            )
        })
    }
}

fn find_program(
    program: &Path,
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Option<PathBuf> {
    let candidates = os::program_candidates(program, |name| variable(env, name));
    let first = |dir: &Path| {
        candidates
            .iter()
            .map(|candidate| dir.join(candidate))
            .find(|candidate| os::is_program(candidate))
    };
    if program.is_absolute() {
        return first(Path::new(""));
    }
    if program
        .parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        return first(cwd);
    }
    variable(env, "PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .find_map(|dir| {
            if dir.is_absolute() {
                first(&dir)
            } else {
                first(&cwd.join(dir))
            }
        })
}

fn variable(env: &BTreeMap<String, String>, name: &str) -> Option<OsString> {
    env.iter()
        .find(|(key, _)| {
            if cfg!(windows) {
                key.eq_ignore_ascii_case(name)
            } else {
                *key == name
            }
        })
        .map(|(_, value)| value.into())
        .or_else(|| std::env::var_os(name))
}
