use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use ail_daemon::{Resident, launcher_log, write_launcher};

use super::WAIT;

pub const LOG_WAIT: Duration = Duration::from_secs(60);

pub fn installed_binary(state_dir: &Path) -> PathBuf {
    state_dir
        .join("bin")
        .join(format!("ail{}", env::consts::EXE_SUFFIX))
}

pub fn prepare(state_dir: &Path) -> PathBuf {
    fs::create_dir_all(state_dir.join("bin")).expect("create bin/");
    fs::copy(env!("CARGO_BIN_EXE_ail"), installed_binary(state_dir)).expect("copy ail into bin/");
    write_launcher(Resident::Daemon, state_dir).expect("write the launcher")
}

pub fn launcher_command(script: &Path, instance: &str) -> Command {
    if cfg!(windows) {
        let root = env::var_os("SystemRoot").expect("SystemRoot is set");
        let mut command =
            Command::new(PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe"));
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ]);
        command.arg(script).arg(instance);
        command
    } else {
        let mut command = Command::new("/bin/sh");
        command.arg(script).arg(instance);
        command
    }
}

pub fn lines(log: &Path) -> Vec<String> {
    match fs::read_to_string(log) {
        Ok(text) => text.lines().map(str::to_string).collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("read {}: {e}", log.display()),
    }
}

pub fn started(lines: &[String]) -> Vec<u32> {
    lines
        .iter()
        .filter_map(|line| line.split_once(" started daemon pid="))
        .map(|(_, pid)| pid.trim().parse().expect("a daemon pid"))
        .collect()
}

pub fn assert_in_order(lines: &[String], expected: &[String]) {
    let mut at = 0;
    for want in expected {
        match lines[at..].iter().position(|line| line.contains(want.as_str())) {
            Some(found) => at += found + 1,
            None => panic!("launcher.log lacks {want:?} after line {at}: {lines:#?}"),
        }
    }
}

pub struct Launcher {
    child: Child,
    log: PathBuf,
}

impl Launcher {
    pub fn start(script: &Path, state_dir: &Path, instance: &str, out: &Path) -> Launcher {
        Launcher::start_with(script, state_dir, instance, out, &[])
    }

    pub fn start_with(
        script: &Path,
        state_dir: &Path,
        instance: &str,
        out: &Path,
        env: &[(&str, OsString)],
    ) -> Launcher {
        let out = File::create(out).expect("create the launcher output file");
        let child = launcher_command(script, instance)
            .envs(env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(out.try_clone().expect("clone the output file"))
            .stderr(out)
            .spawn()
            .expect("start the launcher");
        Launcher {
            child,
            log: launcher_log(state_dir),
        }
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn lines(&self) -> Vec<String> {
        lines(&self.log)
    }

    pub async fn daemon(&self, index: usize) -> u32 {
        let deadline = Instant::now() + LOG_WAIT;
        loop {
            let lines = self.lines();
            if let Some(pid) = started(&lines).get(index) {
                return *pid;
            }
            assert!(
                Instant::now() < deadline,
                "the launcher did not start daemon #{} within {LOG_WAIT:?}: {lines:#?}",
                index + 1
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll the launcher") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the launcher did not exit within {WAIT:?}: {:#?}",
                self.lines()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn running(&mut self) -> bool {
        self.child.try_wait().expect("poll the launcher").is_none()
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        let pid = self.child.id().to_string();
        let stopped = if cfg!(windows) {
            Command::new("taskkill")
                .args(["/PID", &pid, "/T", "/F"])
                .stdout(Stdio::null())
                .status()
        } else {
            Command::new("kill").args(["-TERM", &pid]).status()
        };
        if stopped.is_ok_and(|status| status.success()) {
            self.child.wait().ok();
        }
    }
}
