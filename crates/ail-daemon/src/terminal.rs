mod shells;

#[cfg(target_os = "linux")]
mod linux_io;
#[cfg(windows)]
mod windows_conpty;
#[cfg(windows)]
mod windows_host;

use std::collections::HashMap;
use std::io;
#[cfg(windows)]
use std::io::{Read, Write};
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, BorrowedFd};
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
#[cfg(windows)]
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::sync::Condvar;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use ail_harness::{JobTree, TreeHandle};
use ail_proto::fam::term as wire;
use ail_proto::{ErrBody, Link, Msg};
#[cfg(target_os = "linux")]
use anyhow::anyhow;
use anyhow::{Context, Result};
#[cfg(windows)]
use anyhow::ensure;
#[cfg(target_os = "linux")]
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::error::INVALID_ARGUMENT;

const READ_BYTES: usize = 16 * 1024;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(windows)]
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const HANGUP_GRACE: Duration = Duration::from_secs(1);
#[cfg(target_os = "linux")]
const REAP_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(target_os = "linux")]
const DRAIN_BYTES: usize = 8 * 1024 * 1024;
#[cfg(windows)]
const HOME: &str = "USERPROFILE";
#[cfg(target_os = "linux")]
const HOME: &str = "HOME";

#[derive(Clone, Default)]
pub struct PtyGate(Arc<Mutex<()>>);

impl PtyGate {
    fn hold(&self) -> MutexGuard<'_, ()> {
        self.0.lock().expect("PTY gate poisoned")
    }
}

#[derive(Clone, Copy)]
struct Size {
    cols: u16,
    rows: u16,
}

impl Size {
    fn new(cols: u16, rows: u16) -> Result<Size, ErrBody> {
        if !wire::size_ok(cols, rows) {
            return Err(ErrBody::new(
                INVALID_ARGUMENT,
                format!("terminal size {cols}x{rows} is outside 1..={}", wire::SIZE_MAX),
            ));
        }
        Ok(Size { cols, rows })
    }
}

pub(crate) struct Terminals {
    instance: String,
    client: String,
    gate: PtyGate,
    entries: Mutex<HashMap<String, Entry>>,
    pending_stop: Mutex<HashMap<String, PendingStop>>,
    stopping: AtomicBool,
}

struct Entry {
    process: Arc<Process>,
    writes: mpsc::Sender<Vec<u8>>,
    ended: CancellationToken,
}

enum PendingStop {
    Process(Arc<Process>),
    #[cfg(windows)]
    Host(windows_host::Host),
}

struct Spawned {
    process: Arc<Process>,
    read: Box<dyn FnMut(&mut [u8]) -> io::Result<usize> + Send>,
    write: Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>,
    wait: Box<dyn FnOnce() -> Result<u32> + Send>,
}

struct Process {
    #[cfg(target_os = "linux")]
    pid: i32,
    #[cfg(target_os = "linux")]
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    #[cfg(target_os = "linux")]
    stop_poll: Mutex<Option<UnixStream>>,
    #[cfg(target_os = "linux")]
    done: (Mutex<Option<Result<(), String>>>, Condvar),
    #[cfg(windows)]
    handle: OwnedHandle,
    #[cfg(windows)]
    host: windows_host::Host,
    #[cfg(windows)]
    tree: JobTree,
    #[cfg(windows)]
    master: Mutex<Option<windows_conpty::PseudoConsole>>,
    alive: AtomicBool,
}

impl Terminals {
    pub(crate) fn new(instance: String, client: String, gate: PtyGate) -> Terminals {
        Terminals {
            instance,
            client,
            gate,
            entries: Mutex::new(HashMap::new()),
            pending_stop: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
        }
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().expect("terminal registry poisoned")
    }

    fn pending_stop(&self) -> MutexGuard<'_, HashMap<String, PendingStop>> {
        self.pending_stop
            .lock()
            .expect("terminal pending stop lock poisoned")
    }

    pub(crate) fn open(self: &Arc<Self>, link: Link, body: wire::Open) -> Result<wire::Opened, ErrBody> {
        let size = Size::new(body.cols, body.rows)?;
        let kind = body
            .shell
            .unwrap_or_else(|| shells::DEFAULT_SHELL.to_string());
        let Some(executable) = shells::shell(&kind) else {
            return Err(ErrBody::new(
                wire::SHELL_NOT_AVAILABLE,
                format!(
                    "{kind} is not available on {}; available shells: {:?}",
                    self.client,
                    shells::shells()
                ),
            ));
        };
        let cwd = match body.cwd {
            Some(cwd) => PathBuf::from(cwd),
            None => home()?,
        };
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(ErrBody::new(
                INVALID_ARGUMENT,
                format!(
                    "terminal directory {} is not an existing absolute directory on {}",
                    cwd.display(),
                    self.client
                ),
            ));
        }
        let mut entries = self.entries();
        if self.stopping.load(Ordering::Relaxed) {
            return Err(ErrBody::new(wire::TERMINAL_FAILED, "the daemon is stopping"));
        }
        if entries.contains_key(&body.terminal) {
            return Err(ErrBody::new(
                INVALID_ARGUMENT,
                format!("terminal {} is already open", body.terminal),
            ));
        }
        let used = entries.len() + self.pending_stop().len();
        if used as u64 >= body.capacity {
            return Err(ErrBody::new(
                wire::PTY_CAPACITY,
                format!(
                    "{used} terminals are open or still closing on {}; the capacity is {}",
                    self.client, body.capacity
                ),
            ));
        }
        let spawned = self
            .spawn(&body.terminal, &executable, &kind, &cwd, size)
            .map_err(|error| {
                tracing::error!(
                    event = "terminal.open_failed",
                    instance = %self.instance,
                    client = %self.client,
                    terminal = %body.terminal,
                    shell = %kind,
                    cwd = %cwd.display(),
                    detail = %format!("{error:#}"),
                );
                ErrBody::new(wire::TERMINAL_FAILED, format!("{error:#}"))
            })?;
        let entry = self.start(&body.terminal, link, spawned);
        entries.insert(body.terminal.clone(), entry);
        tracing::info!(
            event = "terminal.opened",
            instance = %self.instance,
            client = %self.client,
            terminal = %body.terminal,
            shell = %kind,
            cwd = %cwd.display(),
        );
        Ok(wire::Opened {
            shell: kind,
            cwd: cwd.display().to_string(),
        })
    }

    #[cfg(target_os = "linux")]
    fn spawn(&self, _terminal: &str, executable: &Path, kind: &str, cwd: &Path, size: Size) -> Result<Spawned> {
        let _opening = self.gate.hold();
        let pair = native_pty_system()
            .openpty(pty_size(size))
            .context("opening a pseudo-terminal")?;
        let raw = linux_io::nonblocking(pair.master.as_ref()).context("setting the PTY nonblocking")?;
        let poll_fd = Arc::new(
            unsafe { BorrowedFd::borrow_raw(raw) }
                .try_clone_to_owned()
                .context("duplicating the PTY descriptor")?,
        );
        let (stop_poll, stopped_poll) = UnixStream::pair().context("creating the PTY stop signal")?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .context("opening the PTY output")?;
        let mut writer = pair.master.take_writer().context("opening the PTY input")?;
        let mut command = CommandBuilder::new(executable);
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        if kind == "powershell" {
            command.arg("-NoLogo");
        }
        let mut child = pair
            .slave
            .spawn_command(command)
            .with_context(|| format!("starting {kind} in {}", cwd.display()))?;
        drop(pair.slave);
        let pid = child.process_id().context("the PTY shell has no PID")?;
        let process = Arc::new(Process {
            pid: i32::try_from(pid).context("the PTY shell PID does not fit in i32")?,
            master: Mutex::new(Some(pair.master)),
            stop_poll: Mutex::new(Some(stop_poll)),
            done: (Mutex::new(None), Condvar::new()),
            alive: AtomicBool::new(true),
        });
        let stopped_poll = Arc::new(stopped_poll);
        let (read_fd, read_stop, reading) = (poll_fd.clone(), stopped_poll.clone(), process.clone());
        let mut drain_left = DRAIN_BYTES;
        Ok(Spawned {
            process,
            read: Box::new(move |buffer: &mut [u8]| {
                if drain_left == 0 {
                    return Ok(0);
                }
                let count = linux_io::read(&mut reader, read_fd.as_raw_fd(), &read_stop, buffer)?;
                if !reading.alive.load(Ordering::Acquire) {
                    drain_left = drain_left.saturating_sub(count);
                }
                Ok(count)
            }),
            write: Box::new(move |data: &[u8]| linux_io::write(&mut writer, poll_fd.as_raw_fd(), &stopped_poll, data)),
            wait: Box::new(move || {
                child
                    .wait()
                    .map(|status| status.exit_code())
                    .context("waiting for the terminal shell")
            }),
        })
    }

    #[cfg(windows)]
    fn spawn(&self, terminal: &str, executable: &Path, kind: &str, cwd: &Path, size: Size) -> Result<Spawned> {
        let tree = JobTree::new().with_context(|| format!("creating the Job Object for terminal {terminal}"))?;
        let ((master, mut reader, mut writer), host) =
            windows_host::open(&self.gate, || windows_conpty::PseudoConsole::open(size))?;
        let handle = match master
            .spawn(executable, cwd, kind == "powershell", tree.job())
            .with_context(|| format!("starting {kind} in {}", cwd.display()))
        {
            Ok(handle) => handle,
            Err(error) => {
                let pending = PendingStop::Host(host);
                if let Err(cleanup) = pending.stop() {
                    self.pending_stop().insert(terminal.to_string(), pending);
                    return Err(cleanup.context(format!("cleaning up after the terminal failed to start: {error:#}")));
                }
                return Err(error);
            }
        };
        let process = Arc::new(Process {
            handle,
            host,
            tree,
            master: Mutex::new(Some(master)),
            alive: AtomicBool::new(true),
        });
        let waiting = process.clone();
        Ok(Spawned {
            process,
            read: Box::new(move |buffer: &mut [u8]| reader.read(buffer)),
            write: Box::new(move |data: &[u8]| writer.write_all(data)),
            wait: Box::new(move || windows_conpty::wait(&waiting.handle).context("waiting for the terminal shell")),
        })
    }

    fn start(self: &Arc<Self>, terminal: &str, link: Link, spawned: Spawned) -> Entry {
        let Spawned {
            process,
            mut read,
            mut write,
            wait,
        } = spawned;
        let (exit, status) = mpsc::sync_channel(1);
        let waiting = process.clone();
        thread::spawn(move || {
            let result = wait();
            exit.send(waiting.exited(result))
                .expect("the terminal reader waits for the shell status");
        });
        let (writes, queued) = mpsc::channel::<Vec<u8>>();
        let registry = self.clone();
        let id = terminal.to_string();
        thread::spawn(move || {
            while let Ok(data) = queued.recv() {
                if let Err(error) = write(&data) {
                    tracing::warn!(
                        event = "terminal.write_failed",
                        instance = %registry.instance,
                        client = %registry.client,
                        terminal = %id,
                        detail = %error,
                    );
                    break;
                }
            }
        });
        let registry = self.clone();
        let id = terminal.to_string();
        thread::spawn(move || {
            let mut buffer = vec![0; READ_BYTES];
            let mut linked = true;
            loop {
                match read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        if linked {
                            linked = registry.send(&link, "output", &id, wire::Output::new(&id, &buffer[..count]));
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        tracing::warn!(
                            event = "terminal.read_failed",
                            instance = %registry.instance,
                            client = %registry.client,
                            terminal = %id,
                            detail = %error,
                        );
                        break;
                    }
                }
            }
            let status = status.recv().expect("the shell waiter reports once");
            registry.finish(&id, &link, status);
        });
        Entry {
            process,
            writes,
            ended: CancellationToken::new(),
        }
    }

    fn send(&self, link: &Link, t: &str, terminal: &str, body: impl Serialize) -> bool {
        match Msg::new("term", t, body).and_then(|msg| link.send(msg)) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    event = "terminal.unsent",
                    instance = %self.instance,
                    client = %self.client,
                    terminal,
                    t,
                    code = %err.code,
                    detail = %err.message,
                );
                false
            }
        }
    }

    fn finish(&self, terminal: &str, link: &Link, status: Result<u32>) {
        let exit = match &status {
            Ok(code) => wire::Exit {
                terminal: terminal.to_string(),
                code: Some(*code),
                error: None,
            },
            Err(error) => wire::Exit {
                terminal: terminal.to_string(),
                code: None,
                error: Some(ErrBody::new(wire::TERMINAL_FAILED, format!("{error:#}"))),
            },
        };
        self.send(link, "exit", terminal, &exit);
        let mut entries = self.entries();
        let entry = entries
            .remove(terminal)
            .expect("a terminal stays registered until its reader finishes");
        match status {
            Ok(code) => tracing::info!(
                event = "terminal.exited",
                instance = %self.instance,
                client = %self.client,
                terminal,
                code,
            ),
            Err(error) => {
                tracing::error!(
                    event = "terminal.failed",
                    instance = %self.instance,
                    client = %self.client,
                    terminal,
                    detail = %format!("{error:#}"),
                );
                self.pending_stop()
                    .insert(terminal.to_string(), PendingStop::Process(entry.process));
            }
        }
        drop(entries);
        entry.ended.cancel();
    }

    pub(crate) fn input(&self, input: wire::Input) -> Result<(), ErrBody> {
        let bytes = input.bytes().map_err(|err| err.body())?;
        let entries = self.entries();
        let entry = entries
            .get(&input.terminal)
            .ok_or_else(|| not_found(&input.terminal))?;
        entry.writes.send(bytes).map_err(|_| {
            ErrBody::new(
                wire::TERMINAL_FAILED,
                format!("the input writer of terminal {} stopped", input.terminal),
            )
        })
    }

    pub(crate) fn resize(&self, resize: wire::Resize) -> Result<(), ErrBody> {
        let size = Size::new(resize.cols, resize.rows)?;
        let process = self
            .entries()
            .get(&resize.terminal)
            .map(|entry| entry.process.clone())
            .ok_or_else(|| not_found(&resize.terminal))?;
        match process.resize(size) {
            Ok(()) => Ok(()),
            Err(_) if process.shell_exited() => Ok(()),
            Err(error) => Err(ErrBody::new(
                wire::TERMINAL_FAILED,
                format!("resizing terminal {} to {}x{}: {error:#}", resize.terminal, size.cols, size.rows),
            )),
        }
    }

    pub(crate) async fn close(self: &Arc<Self>, terminal: String) -> Result<(), ErrBody> {
        let (process, ended) = {
            let entries = self.entries();
            let entry = entries.get(&terminal).ok_or_else(|| not_found(&terminal))?;
            (entry.process.clone(), entry.ended.clone())
        };
        let stopping = process.clone();
        let stopped = tokio::task::spawn_blocking(move || stopping.stop())
            .await
            .expect("the terminal stop task does not panic");
        if let Err(error) = stopped {
            let error = error.context(format!("closing terminal {terminal}"));
            self.stop_failed(terminal, PendingStop::Process(process), &error);
            return Err(ErrBody::new(wire::TERMINAL_FAILED, format!("{error:#}")));
        }
        if tokio::time::timeout(CLOSE_TIMEOUT, ended.cancelled()).await.is_err() {
            return Err(ErrBody::new(
                wire::TERMINAL_FAILED,
                format!(
                    "terminal {terminal} stopped but its output did not end within {} s",
                    CLOSE_TIMEOUT.as_secs()
                ),
            ));
        }
        Ok(())
    }

    pub(crate) async fn stop_all(self: &Arc<Self>, stopping: bool) {
        let registry = self.clone();
        tokio::task::spawn_blocking(move || {
            let processes: Vec<(String, PendingStop)> = {
                let entries = registry.entries();
                if stopping {
                    registry.stopping.store(true, Ordering::Relaxed);
                }
                let mut processes: Vec<_> = entries
                    .iter()
                    .map(|(id, entry)| (id.clone(), PendingStop::Process(entry.process.clone())))
                    .collect();
                processes.extend(registry.pending_stop().drain());
                processes
            };
            #[cfg(target_os = "linux")]
            let outcomes: Vec<Result<()>> = stop_linux(processes.iter().map(|(_, pending)| {
                let PendingStop::Process(process) = pending;
                process.as_ref()
            }))
            .collect();
            #[cfg(windows)]
            let outcomes: Vec<Result<()>> = processes.iter().map(|(_, pending)| pending.stop()).collect();
            for ((id, pending), outcome) in processes.into_iter().zip(outcomes) {
                if let Err(error) = outcome {
                    let error = error.context(format!("closing terminal {id}"));
                    registry.stop_failed(id, pending, &error);
                }
            }
        })
        .await
        .expect("the terminal stop task does not panic");
    }

    fn stop_failed(&self, terminal: String, pending: PendingStop, error: &anyhow::Error) {
        tracing::error!(
            event = "terminal.stop_failed",
            instance = %self.instance,
            client = %self.client,
            terminal = %terminal,
            detail = %format!("{error:#}"),
        );
        self.pending_stop().insert(terminal, pending);
    }
}

#[cfg(windows)]
impl PendingStop {
    fn stop(&self) -> Result<()> {
        match self {
            PendingStop::Process(process) => process.stop(),
            PendingStop::Host(host) => {
                let deadline = Instant::now() + STOP_TIMEOUT;
                host.terminate().and_then(|()| host.wait_until(deadline))
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn stop_linux<'a>(processes: impl IntoIterator<Item = &'a Process>) -> impl Iterator<Item = Result<()>> + 'a {
    let mut closing: Vec<_> = processes
        .into_iter()
        .map(|process| {
            let result = process
                .signal(libc::SIGHUP)
                .and_then(|()| process.signal(libc::SIGCONT));
            (process, result)
        })
        .collect();
    let grace = Instant::now() + HANGUP_GRACE;
    for (process, result) in &mut closing {
        if result.is_ok() && process.wait_until(grace).is_none() {
            *result = process.signal(libc::SIGKILL);
        }
    }
    let reap = Instant::now() + REAP_TIMEOUT;
    closing.into_iter().map(move |(process, result)| {
        result?;
        match process
            .wait_until(reap)
            .as_ref()
            .with_context(|| format!("the terminal shell did not exit within {} s", REAP_TIMEOUT.as_secs()))?
        {
            Ok(()) => Ok(()),
            Err(error) => Err(anyhow!("{error}")),
        }
    })
}

impl Process {
    fn shell_exited(&self) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return true;
        }
        #[cfg(windows)]
        return windows_host::exited(&self.handle);
        #[cfg(target_os = "linux")]
        false
    }

    fn resize(&self, size: Size) -> Result<()> {
        #[cfg(target_os = "linux")]
        let size = pty_size(size);
        self.master
            .lock()
            .expect("terminal I/O lock poisoned")
            .as_ref()
            .context("the terminal shell already exited")?
            .resize(size)
            .context("resizing the pseudo-terminal")
    }

    #[cfg(target_os = "linux")]
    fn exited(&self, result: Result<u32>) -> Result<u32> {
        self.alive.store(false, Ordering::Release);
        let stop_poll = self.stop_poll.lock().expect("terminal stop lock poisoned").take();
        drop(stop_poll);
        let master = self.master.lock().expect("terminal I/O lock poisoned").take();
        drop(master);
        let (done, changed) = &self.done;
        *done.lock().expect("terminal exit lock poisoned") =
            Some(result.as_ref().map(|_| ()).map_err(|error| format!("{error:#}")));
        changed.notify_all();
        result
    }

    #[cfg(windows)]
    fn exited(&self, result: Result<u32>) -> Result<u32> {
        self.alive.store(false, Ordering::Release);
        let master = self.master.lock().expect("terminal I/O lock poisoned").take();
        drop(master);
        self.host.wait().and(result)
    }

    #[cfg(target_os = "linux")]
    fn stop(&self) -> Result<()> {
        stop_linux([self]).next().expect("one stop result")
    }

    #[cfg(target_os = "linux")]
    fn signal(&self, signal: libc::c_int) -> Result<()> {
        let done = self.done.0.lock().expect("terminal exit lock poisoned");
        if done.is_some() || !self.alive.load(Ordering::Acquire) {
            return Ok(());
        }
        if unsafe { libc::kill(self.pid, signal) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error).with_context(|| format!("sending signal {signal} to PTY shell {}", self.pid));
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn wait_until(&self, deadline: Instant) -> MutexGuard<'_, Option<Result<(), String>>> {
        let (lock, changed) = &self.done;
        let guard = lock.lock().expect("terminal exit lock poisoned");
        changed
            .wait_timeout_while(guard, deadline.saturating_duration_since(Instant::now()), |done| {
                done.is_none()
            })
            .expect("terminal exit lock poisoned")
            .0
    }

    #[cfg(windows)]
    fn stop(&self) -> Result<()> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        let tree = self
            .tree
            .terminate()
            .context("terminating the terminal Job Object");
        let host = self.host.terminate();
        tree.and(host)?;
        windows_host::wait_until(&self.handle, deadline).context("waiting for the ConPTY shell to exit")?;
        self.host.wait_until(deadline)?;
        while !self
            .tree
            .pids()
            .context("listing the terminal Job Object members")?
            .is_empty()
        {
            ensure!(
                Instant::now() < deadline,
                "terminal Job Object members did not exit within {} s",
                STOP_TIMEOUT.as_secs()
            );
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

fn home() -> Result<PathBuf, ErrBody> {
    std::env::var_os(HOME).map(PathBuf::from).ok_or_else(|| {
        ErrBody::new(
            INVALID_ARGUMENT,
            format!("no cwd was given and {HOME} is not set for the daemon"),
        )
    })
}

fn not_found(terminal: &str) -> ErrBody {
    ErrBody::new(wire::TERMINAL_NOT_FOUND, format!("no terminal {terminal} is open"))
}

#[cfg(target_os = "linux")]
fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}
