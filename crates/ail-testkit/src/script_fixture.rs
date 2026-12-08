use std::path::PathBuf;

pub const GRANDCHILD_MARKER: &str = "grandchild.pid";

pub fn script_fixture() -> PathBuf {
    PathBuf::from(env!("AIL_SCRIPT_FIXTURE"))
}

#[cfg(target_os = "linux")]
pub fn process_alive(pid: u32) -> bool {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(e) => panic!("read /proc/{pid}/stat: {e}"),
    };
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .unwrap_or_else(|| panic!("/proc/{pid}/stat has no command name"));
    let state = stat[end + 1..]
        .iter()
        .find(|byte| !byte.is_ascii_whitespace())
        .copied();
    state != Some(b'Z')
}

#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return false;
        }
        panic!("open process {pid}: {error}");
    }
    let waited = unsafe { WaitForSingleObject(handle, 0) };
    unsafe { CloseHandle(handle) };
    match waited {
        WAIT_TIMEOUT => true,
        WAIT_OBJECT_0 => false,
        other => panic!("wait for process {pid}: {other}"),
    }
}
