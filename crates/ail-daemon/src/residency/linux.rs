use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Resident, Stopped, run, utf8};
use crate::error::{DaemonError, NOT_INSTALLED, SERVICE_FAILED};

pub(super) const LAUNCHER: [(&str, &str); 1] = [("sh", include_str!("launcher.sh"))];
pub(super) const SCRIPT: &str = "sh";
pub(super) const ENTRY: &str = "sh";

pub(super) fn line_endings(text: &str) -> String {
    text.to_string()
}

fn systemctl(args: &[&str]) -> Result<String, DaemonError> {
    let mut command = Command::new("systemctl");
    command.arg("--user").args(args);
    if env::var_os("XDG_RUNTIME_DIR").is_none() {
        let euid = unsafe { libc::geteuid() };
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{euid}"));
    }
    run(&format!("systemctl --user {}", args.join(" ")), command)
}

fn unit_name(service: &str) -> String {
    format!("{service}.service")
}

fn unit_path(service: &str) -> Result<PathBuf, DaemonError> {
    let config = match env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(env::var_os("HOME").ok_or_else(|| {
            DaemonError::new(
                SERVICE_FAILED,
                "HOME is not set, so the systemd user unit directory is unknown",
            )
        })?)
        .join(".config"),
    };
    Ok(config
        .join("systemd")
        .join("user")
        .join(unit_name(service)))
}

pub(super) fn installed(service: &str) -> Result<bool, DaemonError> {
    let path = unit_path(service)?;
    path.try_exists()
        .map_err(|e| DaemonError::io(format!("check {}", path.display()), e))
}

pub(super) fn register(
    resident: Resident,
    service: &str,
    dir: &Path,
    instance: &str,
) -> Result<(), DaemonError> {
    let mut linger = Command::new("loginctl");
    linger.args(["enable-linger", "--no-ask-password"]);
    run("loginctl enable-linger --no-ask-password", linger)?;
    let path = unit_path(service)?;
    let units = path.parent().expect("a unit path has a parent directory");
    fs::create_dir_all(units)
        .map_err(|e| DaemonError::io(format!("create {}", units.display()), e))?;
    fs::write(&path, unit_content(resident, service, dir, instance)?)
        .map_err(|e| DaemonError::io(format!("write systemd user unit {}", path.display()), e))?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--now", &unit_name(service)])?;
    Ok(())
}

fn unit_content(
    resident: Resident,
    service: &str,
    dir: &Path,
    instance: &str,
) -> Result<String, DaemonError> {
    Ok(format!(
        "[Unit]\nDescription=aiL {} ({service})\nStartLimitIntervalSec=0\n\n\
         [Service]\nType=simple\nWorkingDirectory={}\n{}\n\
         Restart=on-failure\nRestartSec=2s\nRestartSteps=5\nRestartMaxDelaySec=30s\n\
         KillMode=control-group\n\n\
         [Install]\nWantedBy=default.target\n",
        resident.role(),
        utf8(dir, "directory")?.replace('%', "%%"),
        unit_exec(resident, dir, instance)?,
    ))
}

fn unit_exec(resident: Resident, dir: &Path, instance: &str) -> Result<String, DaemonError> {
    let launcher = dir.join(resident.launcher_file(ENTRY));
    Ok(format!(
        "ExecStart=:/bin/sh {} {}",
        systemd_quote(utf8(&launcher, "launcher")?),
        systemd_quote(instance)
    ))
}

fn systemd_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:/".contains(&byte))
    {
        return value.to_owned();
    }
    let value = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('%', "%%");
    format!("\"{value}\"")
}

pub(super) fn unregister(
    resident: Resident,
    service: &str,
    instance: &str,
) -> Result<Stopped, DaemonError> {
    let path = unit_path(service)?;
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(DaemonError::new(
                NOT_INSTALLED,
                format!("{service} is not installed: {} does not exist", path.display()),
            ));
        }
        Err(e) => return Err(DaemonError::io(format!("read {}", path.display()), e)),
    };
    let dir = content
        .lines()
        .find_map(|line| line.strip_prefix("WorkingDirectory="))
        .map(|value| PathBuf::from(value.replace("%%", "%")))
        .ok_or_else(|| {
            DaemonError::new(
                SERVICE_FAILED,
                format!("{} has no WorkingDirectory=; left as is", path.display()),
            )
        })?;
    let exec = unit_exec(resident, &dir, instance)?;
    if !content.lines().any(|line| line == exec) {
        return Err(DaemonError::new(
            SERVICE_FAILED,
            format!(
                "{} does not run {}; it was not installed by ail {} install and is left as is",
                path.display(),
                dir.join(resident.launcher_file(ENTRY)).display(),
                resident.role()
            ),
        ));
    }
    systemctl(&["disable", "--now", &unit_name(service)])?;
    fs::remove_file(&path)
        .map_err(|e| DaemonError::io(format!("remove {}", path.display()), e))?;
    systemctl(&["daemon-reload"])?;
    Ok(Stopped {
        dir,
        left: Vec::new(),
    })
}
