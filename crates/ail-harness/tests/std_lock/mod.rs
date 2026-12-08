use std::fs;
use std::io;
use std::mem::size_of;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::process::Output;
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::ERROR_IO_PENDING;
use windows_sys::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};

const FSCTL_REQUEST_OPLOCK: u32 = 0x0009_0240;
const OPLOCK_LEVEL_READ_HANDLE_WRITE: u32 = 0x7;
const REQUEST_OPLOCK_INPUT_FLAG_REQUEST: u32 = 0x1;
const SHARE_ALL: u32 = 0x7;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

#[repr(C)]
struct Request {
    version: u16,
    length: u16,
    level: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Default)]
struct Answer {
    version: u16,
    length: u16,
    original: u32,
    new: u32,
    flags: u32,
    access: u32,
    share: u16,
}

pub struct HeldStdStart {
    file: Option<fs::File>,
    start: Option<JoinHandle<io::Result<Output>>>,
}

impl HeldStdStart {
    pub fn hold(scratch: &Path) -> HeldStdStart {
        let system = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .expect("SystemRoot is set")
            .join("System32");
        let held = scratch.join("held.exe");
        fs::copy(system.join("whoami.exe"), &held).expect("copy whoami.exe");
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_ALL)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(&held)
            .expect("open the held copy");
        let request = Request {
            version: 1,
            length: size_of::<Request>() as u16,
            level: OPLOCK_LEVEL_READ_HANDLE_WRITE,
            flags: REQUEST_OPLOCK_INPUT_FLAG_REQUEST,
        };
        let mut answer = Answer::default();
        let mut overlapped = OVERLAPPED::default();
        let asked = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_REQUEST_OPLOCK,
                (&raw const request).cast(),
                size_of::<Request>() as u32,
                (&raw mut answer).cast(),
                size_of::<Answer>() as u32,
                std::ptr::null_mut(),
                &mut overlapped,
            )
        };
        let error = io::Error::last_os_error();
        assert!(
            asked == 0 && error.raw_os_error() == Some(ERROR_IO_PENDING as i32),
            "the oplock on {} was not granted: {error}",
            held.display()
        );
        let start = std::thread::spawn(move || {
            std::process::Command::new(held)
                .stdout(std::process::Stdio::null())
                .output()
        });
        let mut moved = 0;
        let broke =
            unsafe { GetOverlappedResult(file.as_raw_handle(), &overlapped, &mut moved, 1) };
        assert!(
            broke != 0,
            "waiting for the oplock break: {}",
            io::Error::last_os_error()
        );
        HeldStdStart {
            file: Some(file),
            start: Some(start),
        }
    }

    pub fn release(mut self) {
        self.close();
    }

    fn close(&mut self) {
        drop(self.file.take());
        let Some(start) = self.start.take() else {
            return;
        };
        let output = start
            .join()
            .expect("the std start does not panic")
            .expect("the held std start runs");
        assert!(output.status.success(), "the held std start failed: {output:?}");
    }
}

impl Drop for HeldStdStart {
    fn drop(&mut self) {
        if self.start.is_some() && !std::thread::panicking() {
            self.close();
        }
    }
}
