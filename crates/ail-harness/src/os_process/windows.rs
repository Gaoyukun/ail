use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::io;
use std::mem::{offset_of, size_of, size_of_val};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use windows_sys::Win32::Foundation::{
    DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_PARAMETER,
    ERROR_MORE_DATA, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CSTR_GREATER_THAN, CompareStringOrdinal};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, GetProcessId, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use crate::process::{TreeChild, TreeCommand, TreeHandle, TreeProcess};

fn create_job() -> io::Result<OwnedHandle> {
    let job = unsafe { CreateJobObjectW(null(), null()) };
    check(!job.is_null())?;
    Ok(unsafe { OwnedHandle::from_raw_handle(job) })
}

struct Tree {
    handle: OwnedHandle,
    terminating: Mutex<Vec<OwnedHandle>>,
}

impl TreeHandle for Tree {
    fn pids(&self) -> io::Result<Vec<u32>> {
        let mut terminating = self.terminating.lock().unwrap();
        let mut living = Vec::new();
        for process in terminating.iter().chain(&self.members()?) {
            if !exited(process)? {
                let pid = unsafe { GetProcessId(process.as_raw_handle()) };
                check(pid != 0)?;
                if !living.contains(&pid) {
                    living.push(pid);
                }
            }
        }
        if living.is_empty() {
            terminating.clear();
        }
        Ok(living)
    }

    fn terminate(&self) -> io::Result<()> {
        let mut terminating = self.terminating.lock().unwrap();
        set_limits(self.handle(), true)?;
        terminating.extend(self.members()?);
        check(unsafe { TerminateJobObject(self.handle(), 1) != 0 })
    }
}

impl Tree {
    fn new() -> io::Result<Self> {
        let handle = create_job()?;
        set_limits(handle.as_raw_handle(), false)?;
        Ok(Self {
            handle,
            terminating: Mutex::new(Vec::new()),
        })
    }

    fn handle(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    fn active_processes(&self) -> io::Result<u32> {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        check(unsafe {
            QueryInformationJobObject(
                self.handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                size_of_val(&accounting) as u32,
                null_mut(),
            ) != 0
        })?;
        Ok(accounting.ActiveProcesses)
    }

    fn members(&self) -> io::Result<Vec<OwnedHandle>> {
        let mut members = Vec::new();
        for pid in self.job_pids()? {
            let handle = unsafe {
                OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    pid as u32,
                )
            };
            if handle.is_null() {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                    continue;
                }
                return Err(error);
            }
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut in_job = 0;
            check(unsafe {
                IsProcessInJob(handle.as_raw_handle(), self.handle(), &mut in_job) != 0
            })?;
            if in_job != 0 {
                members.push(handle);
            }
        }
        Ok(members)
    }

    fn job_pids(&self) -> io::Result<Vec<usize>> {
        let mut count = self.active_processes()? as usize;
        loop {
            let offset = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
            let bytes = offset + count.max(1) * size_of::<usize>();
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let list = storage
                .as_mut_ptr()
                .cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            unsafe {
                if QueryInformationJobObject(
                    self.handle(),
                    JobObjectBasicProcessIdList,
                    list.cast(),
                    bytes as u32,
                    null_mut(),
                ) != 0
                {
                    let first = storage.as_ptr().add(offset / size_of::<usize>());
                    return Ok(std::slice::from_raw_parts(
                        first,
                        (*list).NumberOfProcessIdsInList as usize,
                    )
                    .to_vec());
                }
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                    return Err(error);
                }
                count = (*list).NumberOfAssignedProcesses as usize;
            }
        }
    }
}

pub struct JobTree(Tree);

impl JobTree {
    pub fn new() -> io::Result<JobTree> {
        Tree::new().map(JobTree)
    }

    pub fn job(&self) -> HANDLE {
        self.0.handle()
    }
}

impl TreeHandle for JobTree {
    fn pids(&self) -> io::Result<Vec<u32>> {
        self.0.pids()
    }

    fn terminate(&self) -> io::Result<()> {
        self.0.terminate()
    }
}

fn exited(process: &OwnedHandle) -> io::Result<bool> {
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

fn set_limits(job: HANDLE, terminating: bool) -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if terminating {
        limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
    }
    set_job_limits(job, &limits)
}

fn set_job_limits(job: HANDLE, limits: &JOBOBJECT_EXTENDED_LIMIT_INFORMATION) -> io::Result<()> {
    check(unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(limits).cast(),
            size_of_val(limits) as u32,
        ) != 0
    })
}

struct Child {
    process: OwnedHandle,
    pid: u32,
}

impl TreeChild for Child {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn wait(self: Box<Self>) -> BoxFuture<'static, io::Result<ExitStatus>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || self.wait_here())
                .await
                .map_err(io::Error::other)?
        })
    }
}

impl Child {
    fn wait_here(&self) -> io::Result<ExitStatus> {
        let process = self.process.as_raw_handle();
        check(unsafe { WaitForSingleObject(process, INFINITE) == WAIT_OBJECT_0 })?;
        let mut code = 0;
        check(unsafe { GetExitCodeProcess(process, &mut code) != 0 })?;
        Ok(ExitStatus::from_raw(code))
    }
}

#[derive(Default)]
pub(super) struct Launcher {
    source: Mutex<Option<Arc<HandleSource>>>,
}

impl Launcher {
    pub(super) fn spawn(&self, exe: &Path, command: &TreeCommand) -> io::Result<TreeProcess> {
        let mut env = environment(
            command
                .env
                .iter()
                .map(|(name, value)| (name.as_str(), OsStr::new(value))),
        )?;
        for name in &command.env_remove {
            let name = name.encode_utf16().collect::<Vec<_>>();
            env.retain(|(existing, _)| compare_names(existing, &name) != Ordering::Equal);
        }
        let (exe, line) = command_line(exe.to_path_buf(), &command.args, &env)?;
        let env = environment_block(env);
        let (reader, stdin) = io::pipe()?;
        let (stdout, output) = io::pipe()?;
        let (stderr, error) = io::pipe()?;
        let handles = [
            reader.as_raw_handle(),
            output.as_raw_handle(),
            error.as_raw_handle(),
        ];
        let (tree, child) = self.launch(&exe, &line, &command.cwd, &env, handles)?;
        Ok(TreeProcess {
            tree: Arc::new(tree),
            child: Box::new(child),
            stdin,
            stdout,
            stderr,
        })
    }

    fn launch(
        &self,
        exe: &Path,
        command: &str,
        cwd: &Path,
        env: &[u16],
        handles: [HANDLE; 3],
    ) -> io::Result<(Tree, Child)> {
        let tree = Tree::new()?;
        let source = self.handle_source()?;
        let stdin = source.duplicate(handles[0])?;
        let stdout = source.duplicate(handles[1])?;
        let stderr = source.duplicate(handles[2])?;
        let inherited = [stdin.handle, stdout.handle, stderr.handle];
        let parent = [source.process.as_raw_handle()];
        let jobs = [tree.handle()];
        let mut attrs = Attributes::new(3)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, &inherited)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, &parent)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, &jobs)?;
        let mut command: Vec<_> = command.encode_utf16().chain([0]).collect();
        let exe: Vec<_> = exe.as_os_str().encode_wide().chain([0]).collect();
        let cwd: Vec<_> = cwd.as_os_str().encode_wide().chain([0]).collect();
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdin.handle;
        startup.StartupInfo.hStdOutput = stdout.handle;
        startup.StartupInfo.hStdError = stderr.handle;
        startup.lpAttributeList = attrs.ptr();
        let mut info = PROCESS_INFORMATION::default();
        check(unsafe {
            CreateProcessW(
                exe.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            ) != 0
        })?;
        let child = unsafe {
            drop(OwnedHandle::from_raw_handle(info.hThread));
            Child {
                process: OwnedHandle::from_raw_handle(info.hProcess),
                pid: info.dwProcessId,
            }
        };
        Ok((tree, child))
    }

    fn handle_source(&self) -> io::Result<Arc<HandleSource>> {
        let mut source = self.source.lock().unwrap();
        if let Some(source) = source.as_ref() {
            return Ok(Arc::clone(source));
        }
        let new =
            Arc::new(HandleSource::start().map_err(|error| {
                io::Error::other(format!("starting the stdio handle source: {error}"))
            })?);
        *source = Some(Arc::clone(&new));
        Ok(new)
    }
}

struct HandleSource {
    process: OwnedHandle,
    _job: OwnedHandle,
}

impl HandleSource {
    fn start() -> io::Result<Self> {
        let job = create_job()?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        set_job_limits(job.as_raw_handle(), &limits)?;
        let jobs = [job.as_raw_handle()];
        let mut attrs = Attributes::new(1)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, &jobs)?;
        let exe: Vec<_> = std::env::current_exe()?
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attrs.ptr();
        let mut info = PROCESS_INFORMATION::default();
        check(unsafe {
            CreateProcessW(
                exe.as_ptr(),
                null_mut(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
                null(),
                null(),
                &startup.StartupInfo,
                &mut info,
            ) != 0
        })?;
        let process = unsafe {
            drop(OwnedHandle::from_raw_handle(info.hThread));
            OwnedHandle::from_raw_handle(info.hProcess)
        };
        Ok(Self { process, _job: job })
    }

    fn duplicate(&self, handle: HANDLE) -> io::Result<InheritedHandle<'_>> {
        let process = self.process.as_raw_handle();
        let mut duplicate = null_mut();
        check(unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle,
                process,
                &mut duplicate,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            ) != 0
        })
        .map_err(|error| {
            io::Error::other(format!("duplicating stdio into handle source: {error}"))
        })?;
        Ok(InheritedHandle {
            source: self,
            handle: duplicate,
        })
    }
}

struct InheritedHandle<'a> {
    source: &'a HandleSource,
    handle: HANDLE,
}

impl Drop for InheritedHandle<'_> {
    fn drop(&mut self) {
        if let Err(error) = check(unsafe {
            DuplicateHandle(
                self.source.process.as_raw_handle(),
                self.handle,
                null_mut(),
                null_mut(),
                0,
                0,
                DUPLICATE_CLOSE_SOURCE,
            ) != 0
        }) {
            tracing::warn!(
                event = "process.handle_source_close_failed",
                error = %error,
                "closing stdio in the handle source failed"
            );
        }
    }
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes) };
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        check(unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), count, 0, &mut bytes)
                != 0
        })?;
        Ok(Self(storage))
    }

    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    fn set<T>(&mut self, attribute: usize, value: &[T]) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.ptr(),
                0,
                attribute,
                value.as_ptr().cast(),
                size_of_val(value),
                null_mut(),
                null_mut(),
            ) != 0
        })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

fn check(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

type Environment = Vec<(Vec<u16>, OsString)>;

fn environment<'a>(
    overrides: impl IntoIterator<Item = (&'a str, &'a OsStr)>,
) -> io::Result<Environment> {
    let mut vars = std::env::vars_os()
        .map(|(name, value)| (name.encode_wide().collect::<Vec<_>>(), value))
        .collect::<Vec<_>>();
    for (name, value) in overrides {
        if name.is_empty()
            || name.contains(['=', '\0'])
            || value.encode_wide().any(|unit| unit == 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid environment variable {name:?}"),
            ));
        }
        let name = name.encode_utf16().collect::<Vec<_>>();
        vars.retain(|(existing, _)| compare_names(existing, &name) != Ordering::Equal);
        vars.push((name, value.to_owned()));
    }
    vars.sort_by(|(a, _), (b, _)| compare_names(a, b));
    Ok(vars)
}

fn env_value<'a>(env: &'a Environment, name: &str) -> Option<&'a OsStr> {
    let name = name.encode_utf16().collect::<Vec<_>>();
    env.binary_search_by(|(key, _)| compare_names(key, &name))
        .ok()
        .map(|index| env[index].1.as_os_str())
}

fn environment_block(env: Environment) -> Vec<u16> {
    let mut block = Vec::new();
    for (name, value) in env {
        block.extend(name);
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn compare_names(a: &[u16], b: &[u16]) -> Ordering {
    match unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) }
    {
        CSTR_EQUAL => Ordering::Equal,
        CSTR_GREATER_THAN => Ordering::Greater,
        _ => Ordering::Less,
    }
}

pub(super) fn program_candidates(
    program: &Path,
    variable: impl Fn(&str) -> Option<OsString>,
) -> Vec<PathBuf> {
    if program.extension().is_some() {
        return vec![program.into()];
    }
    variable("PATHEXT")
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
        .to_string_lossy()
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            let mut name = program.as_os_str().to_owned();
            name.push(ext);
            PathBuf::from(name)
        })
        .collect()
}

pub(super) fn is_program(path: &Path) -> bool {
    path.is_file()
}

fn command_line(exe: PathBuf, args: &[String], env: &Environment) -> io::Result<(PathBuf, String)> {
    let path = exe.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("non-Unicode executable path {}", exe.display()),
        )
    })?;
    let batch = exe
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
    if batch {
        let comspec =
            PathBuf::from(env_value(env, "COMSPEC").ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "COMSPEC is not defined")
            })?);
        let mut command = format!(
            "\"{}\" /d /s /c \"{}",
            comspec.display(),
            escape_cmd_meta(&path.replace('/', "\\"))
        );
        for arg in args {
            command.push(' ');
            command.push_str(&escape_cmd_arg(arg));
        }
        command.push('"');
        Ok((comspec, command))
    } else {
        let mut command = format!("\"{path}\"");
        for arg in args {
            command.push_str(&format!(" \"{}\"", escape_backslashes_for_quoting(arg)));
        }
        Ok((exe, command))
    }
}

fn is_cmd_meta(ch: char) -> bool {
    matches!(
        ch,
        '(' | ')'
            | '['
            | ']'
            | '%'
            | '!'
            | '^'
            | '"'
            | '`'
            | '<'
            | '>'
            | '&'
            | '|'
            | ';'
            | ','
            | ' '
            | '*'
            | '?'
    )
}

fn escape_cmd_meta(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if is_cmd_meta(ch) {
            out.push('^');
        }
        out.push(ch);
    }
    out
}

fn escape_backslashes_for_quoting(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut slashes = 0usize;
    for ch in value.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == '"' {
            for _ in 0..(slashes * 2 + 1) {
                out.push('\\');
            }
        } else {
            for _ in 0..slashes {
                out.push('\\');
            }
        }
        out.push(ch);
        slashes = 0;
    }
    for _ in 0..(slashes * 2) {
        out.push('\\');
    }
    out
}

fn escape_cmd_arg(value: &str) -> String {
    let quoted = format!("\"{}\"", escape_backslashes_for_quoting(value));
    escape_cmd_meta(&quoted)
}
