use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

use super::PtyGate;

pub(super) struct Host {
    pid: u32,
    handle: OwnedHandle,
}

pub(super) fn open<T>(gate: &PtyGate, create: impl FnOnce() -> Result<T>) -> Result<(T, Host)> {
    let _opening = gate.hold();
    let before = children().context("snapshotting ConPTY children before open")?;
    let pair = create()?;
    let created: Vec<_> = children()
        .with_context(|| {
            format!("snapshotting ConPTY children after open (previous PIDs {before:?})")
        })?
        .into_iter()
        .filter(|pid| !before.contains(pid))
        .collect();
    ensure!(
        created.len() == 1,
        "expected one new ConPTY host, found {created:?} (previous PIDs {before:?})"
    );
    let pid = created[0];
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error())
            .with_context(|| format!("opening ConPTY host {pid}"));
    }
    Ok((
        pair,
        Host {
            pid,
            handle: unsafe { OwnedHandle::from_raw_handle(handle) },
        },
    ))
}

impl Host {
    pub(super) fn terminate(&self) -> Result<()> {
        terminate(&self.handle).with_context(|| format!("terminating ConPTY host {}", self.pid))
    }

    pub(super) fn wait(&self) -> Result<()> {
        self.wait_until(Instant::now() + Duration::from_secs(10))
    }

    pub(super) fn wait_until(&self, deadline: Instant) -> Result<()> {
        wait_until(&self.handle, deadline)
            .with_context(|| format!("waiting for ConPTY host {}", self.pid))
    }
}

pub(super) fn wait_until(handle: &OwnedHandle, deadline: Instant) -> Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let millis = remaining.as_nanos().div_ceil(1_000_000) as u32;
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), millis) } {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => bail!("process did not exit by the shutdown deadline"),
        _ => Err(io::Error::last_os_error().into()),
    }
}

fn terminate(handle: &OwnedHandle) -> io::Result<()> {
    if unsafe { TerminateProcess(handle.as_raw_handle(), 1) } == 0 {
        let error = io::Error::last_os_error();
        if !exited(handle) {
            return Err(error);
        }
    }
    Ok(())
}

pub(super) fn exited(handle: &OwnedHandle) -> bool {
    (unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }) == WAIT_OBJECT_0
}

fn children() -> Result<Vec<u32>> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error()).context("taking ConPTY process snapshot");
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } == 0 {
        return Err(io::Error::last_os_error()).context("reading ConPTY process snapshot");
    }
    let mut hosts = Vec::new();
    loop {
        if entry.th32ParentProcessID == std::process::id() {
            let end = entry
                .szExeFile
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if name.eq_ignore_ascii_case("conhost.exe")
                || name.eq_ignore_ascii_case("openconsole.exe")
            {
                hosts.push(entry.th32ProcessID);
            }
        }
        if unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(hosts);
            }
            return Err(error).context("reading ConPTY process snapshot");
        }
    }
}
