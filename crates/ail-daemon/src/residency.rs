#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as native;
#[cfg(windows)]
use windows as native;

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{ALREADY_INSTALLED, DaemonError, INVALID_ARGUMENT, SERVICE_FAILED};
use crate::switch::{LAUNCHER_ENV, SWITCH_EXIT_CODE};

const BIN_DIR: &str = "bin";
const LOG_DIR: &str = "logs";
const LOG_FILE: &str = "launcher.log";
const LOCK_FILE: &str = "launcher.lock";
const PID_FILE: &str = "launcher.pid";
const SWITCH_BEGIN: &str = "@SWITCH_BEGIN@";
const SWITCH_END: &str = "@SWITCH_END@";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resident {
    Desk,
    Daemon,
}

impl Resident {
    fn role(self) -> &'static str {
        match self {
            Resident::Desk => "desk",
            Resident::Daemon => "daemon",
        }
    }

    fn dir_option(self) -> &'static str {
        match self {
            Resident::Desk => "--data-dir",
            Resident::Daemon => "--state-dir",
        }
    }

    pub fn service_name(self, instance: &str) -> String {
        format!("ail-{}-{instance}", self.role())
    }

    fn launcher_file(self, extension: &str) -> String {
        format!("{}-launcher.{extension}", self.role())
    }

    fn render(self, template: &str) -> String {
        let mut kept = String::new();
        let mut switching = false;
        for line in template.split_inclusive('\n') {
            match (line.trim(), switching) {
                (SWITCH_BEGIN, false) => switching = true,
                (SWITCH_END, true) => switching = false,
                (SWITCH_BEGIN | SWITCH_END, _) => panic!("launcher template has an unbalanced {}", line.trim()),
                (_, true) if self == Resident::Desk => {}
                _ => kept.push_str(line),
            }
        }
        assert!(!switching, "launcher template leaves a {SWITCH_BEGIN} block open");
        kept.replace("@ROLE@", self.role())
            .replace("@DIR_OPTION@", self.dir_option())
            .replace("@LAUNCHER_ENV@", LAUNCHER_ENV)
            .replace("@SWITCH_EXIT@", &SWITCH_EXIT_CODE.to_string())
    }
}

#[derive(Debug)]
pub struct Installed {
    pub service: String,
    pub binary: PathBuf,
    pub launcher: PathBuf,
    pub log: PathBuf,
}

#[derive(Debug)]
pub struct Uninstalled {
    pub service: String,
    pub dir: PathBuf,
}

pub fn launcher_log(dir: &Path) -> PathBuf {
    dir.join(LOG_DIR).join(LOG_FILE)
}

pub fn write_launcher(resident: Resident, dir: &Path) -> Result<PathBuf, DaemonError> {
    for (extension, template) in native::LAUNCHER {
        let path = dir.join(resident.launcher_file(extension));
        fs::write(&path, native::line_endings(&resident.render(template)))
            .map_err(|e| DaemonError::io(format!("write {}", path.display()), e))?;
    }
    Ok(dir.join(resident.launcher_file(native::SCRIPT)))
}

pub fn install(resident: Resident, dir: &Path, instance: &str) -> Result<Installed, DaemonError> {
    check_instance(instance)?;
    let dir = std::path::absolute(dir)
        .map_err(|e| DaemonError::io(format!("resolve {}", dir.display()), e))?;
    let service = resident.service_name(instance);
    if native::installed(&service)? {
        return Err(DaemonError::new(
            ALREADY_INSTALLED,
            format!(
                "{service} is already installed; run ail {} uninstall --instance {instance} first",
                resident.role()
            ),
        ));
    }
    let binary = place_binary(&dir)?;
    write_launcher(resident, &dir)?;
    native::register(resident, &service, &dir, instance)?;
    Ok(Installed {
        service,
        binary,
        launcher: dir.join(resident.launcher_file(native::ENTRY)),
        log: launcher_log(&dir),
    })
}

pub fn uninstall(resident: Resident, instance: &str) -> Result<Uninstalled, DaemonError> {
    check_instance(instance)?;
    let service = resident.service_name(instance);
    let stopped = native::unregister(resident, &service, instance)?;
    let mut files: Vec<String> = native::LAUNCHER
        .iter()
        .map(|(extension, _)| resident.launcher_file(extension))
        .collect();
    files.extend([PID_FILE.to_string(), LOCK_FILE.to_string()]);
    for file in files {
        remove_file(&stopped.dir.join(file))?;
    }
    if !stopped.left.is_empty() {
        return Err(DaemonError::new(
            SERVICE_FAILED,
            format!(
                "{service} is removed but processes of {} are still running: {}",
                stopped.dir.display(),
                stopped.left.join("; ")
            ),
        ));
    }
    Ok(Uninstalled {
        service,
        dir: stopped.dir,
    })
}

struct Stopped {
    dir: PathBuf,
    left: Vec<String>,
}

fn check_instance(instance: &str) -> Result<(), DaemonError> {
    let valid = !instance.is_empty()
        && instance
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if valid {
        return Ok(());
    }
    Err(DaemonError::new(
        INVALID_ARGUMENT,
        format!(
            "instance {instance:?} cannot name a resident service; use letters, digits, '-', '_' and '.'"
        ),
    ))
}

fn place_binary(dir: &Path) -> Result<PathBuf, DaemonError> {
    let source =
        env::current_exe().map_err(|e| DaemonError::io("locate the running ail executable", e))?;
    let bin = dir.join(BIN_DIR);
    fs::create_dir_all(&bin)
        .map_err(|e| DaemonError::io(format!("create {}", bin.display()), e))?;
    let target = bin.join(format!("ail{}", env::consts::EXE_SUFFIX));
    if same_file(&source, &target)? {
        return Ok(target);
    }
    fs::copy(&source, &target).map_err(|e| {
        DaemonError::io(
            format!("copy {} to {}", source.display(), target.display()),
            e,
        )
    })?;
    Ok(target)
}

fn same_file(source: &Path, target: &Path) -> Result<bool, DaemonError> {
    let target = match fs::canonicalize(target) {
        Ok(target) => target,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(DaemonError::io(format!("resolve {}", target.display()), e)),
    };
    let source = fs::canonicalize(source)
        .map_err(|e| DaemonError::io(format!("resolve {}", source.display()), e))?;
    Ok(source == target)
}

fn remove_file(path: &Path) -> Result<(), DaemonError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(DaemonError::io(format!("remove {}", path.display()), e)),
    }
}

fn utf8<'a>(path: &'a Path, what: &str) -> Result<&'a str, DaemonError> {
    path.to_str().ok_or_else(|| {
        DaemonError::new(
            INVALID_ARGUMENT,
            format!("{what} {} is not UTF-8", path.display()),
        )
    })
}

fn run(label: &str, mut command: Command) -> Result<String, DaemonError> {
    let output = command
        .output()
        .map_err(|e| DaemonError::new(SERVICE_FAILED, format!("{label}: cannot start: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(stdout);
    }
    Err(DaemonError::new(
        SERVICE_FAILED,
        format!(
            "{label}: {}; stdout: {}; stderr: {}",
            output.status,
            stdout.trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    ))
}
