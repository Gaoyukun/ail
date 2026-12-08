use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use ail_proto::HarnessInfo;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const GIT_MIN: (u32, u32) = (2, 40);
pub const SCRIPT_ENGINE: &str = "script-engine";
pub(crate) const NODE: &str = "node";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopFacts<'a> {
    pub os: &'a str,
    pub session_id: Option<u32>,
    pub window_station: Option<&'a str>,
}

pub fn desktop_capable(facts: DesktopFacts<'_>) -> bool {
    facts.os == "windows"
        && facts.session_id.is_some_and(|id| id != 0)
        && facts.window_station == Some("WinSta0")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub capabilities: Vec<String>,
    pub harnesses: Vec<HarnessInfo>,
}

pub fn probe(instance: &str, harness_programs: &BTreeMap<String, String>) -> Probe {
    let programs: BTreeSet<&str> = harness_programs.values().map(String::as_str).collect();
    thread::scope(|scope| {
        let git = scope.spawn(|| git_capable(instance));
        let node = scope.spawn(|| {
            version_of(instance, "node").is_some() && version_of(instance, "npm").is_some()
        });
        let versions: Vec<_> = programs
            .into_iter()
            .map(|program| (program, scope.spawn(move || version_of(instance, program))))
            .collect();
        let mut capabilities = Vec::new();
        if git.join().expect("git probe thread") {
            capabilities.push("git".to_string());
        }
        if pty_capable() {
            capabilities.push("pty".to_string());
        }
        if node.join().expect("node probe thread") {
            capabilities.push(NODE.to_string());
        }
        let (session_id, window_station) = desktop_facts();
        if desktop_capable(DesktopFacts {
            os: env::consts::OS,
            session_id,
            window_station: window_station.as_deref(),
        }) {
            capabilities.push("desktop".to_string());
        }
        let versions: BTreeMap<&str, String> = versions
            .into_iter()
            .filter_map(|(program, handle)| {
                handle
                    .join()
                    .expect("harness probe thread")
                    .map(|version| (program, version))
            })
            .collect();
        let mut found = vec![HarnessInfo {
            name: SCRIPT_ENGINE.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }];
        found.extend(harness_programs.iter().filter_map(|(name, program)| {
            versions.get(program.as_str()).map(|version| HarnessInfo {
                name: name.clone(),
                version: format!("{program}: {version}"),
            })
        }));
        Probe {
            capabilities,
            harnesses: found,
        }
    })
}

pub fn probe_capabilities(instance: &str) -> Vec<String> {
    probe(instance, &BTreeMap::new()).capabilities
}

fn git_capable(instance: &str) -> bool {
    let Some(text) = version_of(instance, "git") else {
        return false;
    };
    let Some(number) = text.split_whitespace().find(|word| word.starts_with(|c: char| c.is_ascii_digit())) else {
        return false;
    };
    let mut parts = number.split('.').map(|part| part.parse::<u32>());
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= GIT_MIN,
        _ => false,
    }
}

fn program_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        [".exe", ".cmd", ".bat", ".com"]
            .iter()
            .map(|ext| format!("{name}{ext}"))
            .collect()
    } else {
        vec![name.to_string()]
    }
}

fn find_program(name: &str) -> Option<PathBuf> {
    find_program_in(name, env::var_os("PATH").as_deref())
}

pub(crate) fn find_program_in(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let names = program_names(name);
    env::split_paths(path?)
        .flat_map(|dir| names.iter().map(move |file| dir.join(file)))
        .find(|candidate| candidate.is_file())
}

#[cfg(windows)]
fn quiet(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn quiet(_command: &mut Command) {}

fn version_of(instance: &str, name: &str) -> Option<String> {
    let program = find_program(name)?;
    match run_version(&program) {
        Ok(version) => Some(version),
        Err(detail) => {
            tracing::warn!(
                event = "daemon.probe_failed",
                instance,
                program = %program.display(),
                detail = %detail,
            );
            None
        }
    }
}

fn run_version(program: &Path) -> Result<String, String> {
    let mut command = Command::new(program);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    quiet(&mut command);
    let mut child = command.spawn().map_err(|e| format!("spawn: {e}"))?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait().map_err(|e| format!("wait: {e}"))? {
            Some(status) if status.success() => break,
            Some(status) => return Err(format!("--version exited with {status}")),
            None if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            None => {
                let killed = child.kill().and_then(|()| child.wait());
                return Err(format!(
                    "--version did not finish within {} s; kill: {killed:?}",
                    PROBE_TIMEOUT.as_secs()
                ));
            }
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("read --version output: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "--version printed nothing".to_string())
}

#[cfg(windows)]
fn pty_capable() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let kernel32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    unsafe {
        let module = GetModuleHandleW(kernel32.as_ptr());
        !module.is_null() && GetProcAddress(module, c"CreatePseudoConsole".as_ptr().cast()).is_some()
    }
}

#[cfg(not(windows))]
fn pty_capable() -> bool {
    Path::new("/dev/ptmx").exists()
}

#[cfg(windows)]
fn desktop_facts() -> (Option<u32>, Option<String>) {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetProcessWindowStation, GetUserObjectInformationW, UOI_NAME,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    let mut session = 0u32;
    let session_id = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) != 0 }
        .then_some(session);
    let mut name = [0u16; 256];
    let mut needed = 0u32;
    let station = unsafe {
        let handle = GetProcessWindowStation();
        !handle.is_null()
            && GetUserObjectInformationW(
                handle,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                u32::try_from(std::mem::size_of_val(&name)).expect("buffer size fits u32"),
                &mut needed,
            ) != 0
    };
    let window_station = station.then(|| {
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..len])
    });
    (session_id, window_station)
}

#[cfg(not(windows))]
fn desktop_facts() -> (Option<u32>, Option<String>) {
    (None, None)
}
