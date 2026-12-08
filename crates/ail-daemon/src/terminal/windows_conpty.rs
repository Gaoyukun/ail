use std::io::{self, PipeReader, PipeWriter};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use anyhow::{Context, Result, ensure};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, S_OK, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
    SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::Size;

pub(super) struct PseudoConsole(HPCON);

unsafe impl Send for PseudoConsole {}

impl PseudoConsole {
    pub(super) fn open(size: Size) -> Result<(Self, PipeReader, PipeWriter)> {
        let (input, writer) = io::pipe().context("creating ConPTY input pipe")?;
        let (reader, output) = io::pipe().context("creating ConPTY output pipe")?;
        let mut console = 0;
        let result = unsafe {
            CreatePseudoConsole(
                coord(size),
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut console,
            )
        };
        ensure!(
            result == S_OK,
            "CreatePseudoConsole for {}x{}: HRESULT {:#010x}",
            size.cols,
            size.rows,
            result as u32
        );
        Ok((Self(console), reader, writer))
    }

    pub(super) fn resize(&self, size: Size) -> Result<()> {
        let result = unsafe { ResizePseudoConsole(self.0, coord(size)) };
        ensure!(
            result == S_OK,
            "ResizePseudoConsole: HRESULT {:#010x}",
            result as u32
        );
        Ok(())
    }

    pub(super) fn spawn(
        &self,
        executable: &Path,
        cwd: &Path,
        powershell: bool,
        job: HANDLE,
    ) -> Result<OwnedHandle> {
        let jobs = [job];
        let mut attributes = Attributes::new(self.0, &jobs)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        startup.lpAttributeList = attributes.ptr();

        let path = executable.as_os_str();
        let exe: Vec<_> = path.encode_wide().chain([0]).collect();
        let cwd: Vec<_> = cwd.as_os_str().encode_wide().chain([0]).collect();
        let args = if powershell { "\" -NoLogo" } else { "\"" };
        let mut command: Vec<_> = [u16::from(b'"')]
            .into_iter()
            .chain(path.encode_wide())
            .chain(args.encode_utf16())
            .chain([0])
            .collect();
        let environment = term_environment();
        let mut info = PROCESS_INFORMATION::default();
        check(unsafe { SetConsoleCtrlHandler(None, 0) })
            .context("clearing inherited Ctrl-C ignore flag")?;
        check(unsafe {
            CreateProcessW(
                exe.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        })
        .context("CreateProcessW with ConPTY and terminal Job Object")?;
        unsafe {
            drop(OwnedHandle::from_raw_handle(info.hThread));
            Ok(OwnedHandle::from_raw_handle(info.hProcess))
        }
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) };
    }
}

pub(super) fn wait(process: &OwnedHandle) -> io::Result<u32> {
    let handle = process.as_raw_handle();
    if unsafe { WaitForSingleObject(handle, INFINITE) } != WAIT_OBJECT_0 {
        return Err(io::Error::last_os_error());
    }
    exit_code(process)
}

pub(super) fn exit_code(process: &OwnedHandle) -> io::Result<u32> {
    let mut code = 0;
    check(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })?;
    Ok(code)
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(console: HPCON, jobs: &[HANDLE]) -> Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        ensure!(
            bytes > 0,
            "InitializeProcThreadAttributeList reported no storage"
        );
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        check(unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 2, 0, &mut bytes)
        })
        .context("initializing ConPTY process attributes")?;
        let mut attributes = Self(storage);
        check(unsafe {
            UpdateProcThreadAttribute(
                attributes.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console as *const _,
                size_of::<HPCON>(),
                null_mut(),
                null_mut(),
            )
        })
        .context("setting ConPTY process attribute")?;
        check(unsafe {
            UpdateProcThreadAttribute(
                attributes.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                jobs.as_ptr().cast(),
                std::mem::size_of_val(jobs),
                null_mut(),
                null_mut(),
            )
        })
        .context("setting terminal Job Object process attribute")?;
        Ok(attributes)
    }

    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

fn coord(size: Size) -> COORD {
    COORD {
        X: size.cols as i16,
        Y: size.rows as i16,
    }
}

fn term_environment() -> Vec<u16> {
    let mut variables: Vec<_> = std::env::vars_os()
        .filter(|(key, _)| !key.eq_ignore_ascii_case("TERM"))
        .collect();
    variables.push(("TERM".into(), "xterm-256color".into()));
    variables.sort_by_cached_key(|(key, _)| key.to_ascii_uppercase());
    let mut block = Vec::new();
    for (key, value) in variables {
        block.extend(key.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn check(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
