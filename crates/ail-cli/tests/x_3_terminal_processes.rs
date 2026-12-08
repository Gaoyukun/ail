mod support;

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use ail_desk::DeskHandle;
use ail_testkit::{process_alive, temp_dir};
use serde_json::json;
use tokio::sync::Mutex;

use support::WAIT;
use support::terminals::{CLIENT, Page, delete, id, open, stage};

static SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

const CHILD_ROOT: &str = "AIL_X3_CHILD_ROOT";
const READY: &str = "ready.json";
const KILLED: &str = "x_3_a_killed_daemon_process_takes_its_terminal_processes_with_it";
const KILL_WAIT: Duration = Duration::from_secs(10);

#[cfg(target_os = "linux")]
const HALFWAY: Duration = Duration::from_millis(500);
#[cfg(target_os = "linux")]
const GRACE_BOUNDS: std::ops::Range<Duration> = Duration::from_millis(900)..Duration::from_millis(2500);

struct Opened {
    terminal: String,
    pids: Vec<u32>,
    _page: Page,
}

async fn reported(page: &mut Page, labels: &[&str]) -> Vec<u32> {
    page.until("the shell reports its processes", |page| {
        labels.iter().all(|label| !page.numbers(label, "-ready").is_empty())
    })
    .await;
    labels.iter().map(|label| page.numbers(label, "-ready")[0]).collect()
}

#[cfg(target_os = "linux")]
async fn open_shell(desk: &DeskHandle, cwd: &Path, ignore_hangup: bool) -> Opened {
    let item = open(desk, json!({ "client": CLIENT, "shell": "bash", "cwd": cwd, "cols": 90, "rows": 26 })).await;
    let terminal = id(&item);
    let mut page = Page::attach(desk, &terminal).await;
    let trap = if ignore_hangup { "trap '' HUP; " } else { "" };
    page.type_text(&format!("{trap}echo pid-$$-ready\r")).await;
    let pids = reported(&mut page, &["pid-"]).await;
    let status = fs::read_to_string(format!("/proc/{}/status", pids[0]))
        .unwrap_or_else(|e| panic!("read the status of shell {}: {e}", pids[0]));
    let ignored = status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .expect("SigIgn in /proc status");
    let mask = u64::from_str_radix(ignored.trim(), 16).expect("SigIgn is hexadecimal");
    assert_eq!(mask & 1 != 0, ignore_hangup, "shell {} ignores SIGHUP", pids[0]);
    Opened {
        terminal,
        pids,
        _page: page,
    }
}

#[cfg(target_os = "linux")]
async fn open_tree(desk: &DeskHandle, cwd: &Path) -> Opened {
    let item = open(desk, json!({ "client": CLIENT, "shell": "bash", "cwd": cwd, "cols": 90, "rows": 26 })).await;
    let terminal = id(&item);
    let mut page = Page::attach(desk, &terminal).await;
    page.type_text("sleep 300 & echo pid-$$-ready kid-$!-ready\r").await;
    let pids = reported(&mut page, &["pid-", "kid-"]).await;
    Opened {
        terminal,
        pids,
        _page: page,
    }
}

#[cfg(windows)]
fn console_hosts() -> Vec<u32> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    assert!(
        snapshot != INVALID_HANDLE_VALUE,
        "take a process snapshot: {}",
        std::io::Error::last_os_error()
    );
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    assert!(
        unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0,
        "read the process snapshot: {}",
        std::io::Error::last_os_error()
    );
    let mut hosts = Vec::new();
    loop {
        if entry.th32ParentProcessID == std::process::id() {
            let end = entry.szExeFile.iter().position(|&unit| unit == 0).expect("NUL-terminated image name");
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if name.eq_ignore_ascii_case("conhost.exe") || name.eq_ignore_ascii_case("openconsole.exe") {
                hosts.push(entry.th32ProcessID);
            }
        }
        if unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } == 0 {
            let error = std::io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(ERROR_NO_MORE_FILES as i32), "read the process snapshot: {error}");
            return hosts;
        }
    }
}

#[cfg(windows)]
async fn open_tree(desk: &DeskHandle, cwd: &Path) -> Opened {
    let before = console_hosts();
    let item = open(desk, json!({ "client": CLIENT, "shell": "powershell", "cwd": cwd, "cols": 90, "rows": 26 })).await;
    let terminal = id(&item);
    let hosts: Vec<u32> = console_hosts().into_iter().filter(|pid| !before.contains(pid)).collect();
    assert_eq!(hosts.len(), 1, "terminal {terminal} has one new console host: {hosts:?}");
    let mut page = Page::attach(desk, &terminal).await;
    page.type_text(
        "$kid = Start-Process powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 300' -NoNewWindow -PassThru; \
         Write-Output (\"pid-\" + $PID + \"-ready kid-\" + $kid.Id + \"-ready\")\r",
    )
    .await;
    let mut pids = reported(&mut page, &["pid-", "kid-"]).await;
    pids.extend(hosts);
    Opened {
        terminal,
        pids,
        _page: page,
    }
}

fn assert_all(pids: &[u32], alive: bool, what: &str) {
    let wrong: Vec<u32> = pids.iter().copied().filter(|&pid| process_alive(pid) != alive).collect();
    assert!(wrong.is_empty(), "{what}: processes {wrong:?} of {pids:?}");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn x_3_closing_a_shell_that_ignores_hangup_waits_one_grace_then_kills_it() {
    let _serial = SERIAL.lock().await;
    let root = temp_dir();
    let (desk, daemon) = stage(root.path(), "dev-x3-hup").await;
    let shell = open_shell(&desk, root.path(), true).await;
    let pid = shell.pids[0];

    let begin = Instant::now();
    let halfway = async {
        tokio::time::sleep_until((begin + HALFWAY).into()).await;
        process_alive(pid)
    };
    let ((status, body), alive) = tokio::join!(delete(&desk, &shell.terminal), halfway);
    let elapsed = begin.elapsed();
    assert_eq!(status, 204, "{body}");
    assert!(alive, "shell {pid} ignores SIGHUP and is still alive {HALFWAY:?} into the close");
    assert!(GRACE_BOUNDS.contains(&elapsed), "closing shell {pid} took {elapsed:?}");
    assert!(!process_alive(pid), "shell {pid} still runs after DELETE answered");

    daemon.shutdown().await.expect("shut down the daemon");
    desk.shutdown().await.expect("shut down the desk");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn x_3_shutdown_signals_every_shell_before_one_grace_and_kills_those_that_ignore_hangup() {
    let _serial = SERIAL.lock().await;
    let root = temp_dir();
    let (desk, daemon) = stage(root.path(), "dev-x3-down").await;
    let mut shells = Vec::new();
    for index in 0..4 {
        shells.push(open_shell(&desk, root.path(), index < 3).await);
    }
    let pids: Vec<u32> = shells.iter().map(|shell| shell.pids[0]).collect();

    let begin = Instant::now();
    let halfway = async {
        tokio::time::sleep_until((begin + HALFWAY).into()).await;
        pids.iter().map(|&pid| process_alive(pid)).collect::<Vec<_>>()
    };
    let (stopped, alive) = tokio::join!(daemon.shutdown(), halfway);
    let elapsed = begin.elapsed();
    stopped.expect("shut down the daemon");
    assert_eq!(
        alive,
        vec![true, true, true, false],
        "{HALFWAY:?} into shutdown the three shells ignoring SIGHUP of {pids:?} live and the fourth is gone"
    );
    assert!(GRACE_BOUNDS.contains(&elapsed), "four shells share one grace; shutdown took {elapsed:?}");
    assert_all(&pids, false, "shells still run after shutdown");

    desk.shutdown().await.expect("shut down the desk");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn x_3_close_and_shutdown_end_the_shell_its_children_and_its_console_host() {
    let _serial = SERIAL.lock().await;
    let root = temp_dir();
    let (desk, daemon) = stage(root.path(), "dev-x3-tree").await;
    let closed = open_tree(&desk, root.path()).await;
    let kept = open_tree(&desk, root.path()).await;
    assert_all(&closed.pids, true, "processes of the first terminal are not running");
    assert_all(&kept.pids, true, "processes of the second terminal are not running");

    let (status, body) = delete(&desk, &closed.terminal).await;
    assert_eq!(status, 204, "{body}");
    assert_all(&closed.pids, false, "processes of a closed terminal still run after DELETE answered");
    assert_all(&kept.pids, true, "closing one terminal ended processes of another");

    daemon.shutdown().await.expect("shut down the daemon");
    assert_all(&kept.pids, false, "processes of an open terminal still run after shutdown");
    desk.shutdown().await.expect("shut down the desk");
}

#[cfg(windows)]
const SHELL_CHILD: &str = "AIL_X3_SHELL_CHILD";
#[cfg(windows)]
const GIT_BASH: &str = "x_3_windows_bash_is_git_for_windows_bash_and_never_a_windows_apps_stub";

#[cfg(windows)]
async fn open_bash(root: &Path) {
    let (desk, daemon) = stage(root, "dev-x3-bash").await;
    let (status, body) =
        support::terminals::post(&desk, json!({ "client": CLIENT, "shell": "bash", "cwd": root, "cols": 80, "rows": 24 }))
            .await;
    if status == 200 {
        let (closed, answer) = delete(&desk, &id(&body)).await;
        assert_eq!(closed, 204, "{answer}");
    }
    fs::write(root.join(READY), json!({ "status": status, "body": body }).to_string()).expect("write the result");
    daemon.shutdown().await.expect("shut down the daemon");
    desk.shutdown().await.expect("shut down the desk");
}

#[cfg(windows)]
fn git_layout(root: &Path) -> std::path::PathBuf {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).expect("create the bin directory");
    fs::write(root.join("git-bash.exe"), b"").expect("write git-bash.exe");
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot is set"));
    fs::copy(system.join("System32").join("cmd.exe"), bin.join("bash.exe")).expect("place bin/bash.exe");
    bin
}

#[cfg(windows)]
async fn bash_with(root: &Path, path_dir: &Path) -> (u64, serde_json::Value) {
    let programs = root.join("programs");
    fs::create_dir_all(&programs).expect("create an empty Program Files");
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot is set"));
    let path = std::env::join_paths([path_dir.to_path_buf(), system.join("System32")]).expect("join PATH");
    let mut command = Command::new(std::env::current_exe().expect("locate the test binary"));
    command
        .args([GIT_BASH, "--exact", "--nocapture", "--test-threads=1"])
        .env(SHELL_CHILD, root)
        .env("PATH", path)
        .env("ProgramFiles", &programs)
        .env("ProgramW6432", &programs)
        .env("ProgramFiles(x86)", &programs)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    let status = tokio::task::spawn_blocking(move || command.status())
        .await
        .expect("the child runner does not panic")
        .expect("run the child Desk and Daemon");
    assert!(status.success(), "the child Desk and Daemon failed: {status}");
    let result: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join(READY)).expect("read the result")).expect("the result is JSON");
    (result["status"].as_u64().expect("a status"), result["body"].clone())
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn x_3_windows_bash_is_git_for_windows_bash_and_never_a_windows_apps_stub() {
    if let Some(root) = std::env::var_os(SHELL_CHILD) {
        open_bash(Path::new(&root)).await;
        return;
    }
    let _serial = SERIAL.lock().await;
    let stub_root = temp_dir();
    let stub = git_layout(&stub_root.path().join("Microsoft").join("WindowsApps"));
    let (status, body) = bash_with(stub_root.path(), &stub).await;
    assert_eq!(status, 422, "a bash under WindowsApps is not Git for Windows: {body}");
    assert_eq!(body["code"], json!("SHELL_NOT_AVAILABLE"), "{body}");

    let git_root = temp_dir();
    let git = git_layout(&git_root.path().join("Git"));
    let (status, body) = bash_with(git_root.path(), &git).await;
    assert_eq!(status, 200, "bin/bash.exe beside git-bash.exe is Git for Windows bash: {body}");
    assert_eq!(body["shell"], json!("bash"), "{body}");
}

async fn hold_terminals(root: &Path) {
    let (desk, _daemon) = stage(root, "dev-x3-kill").await;
    let mut pids = Vec::new();
    let mut held = Vec::new();
    for _ in 0..2 {
        let opened = open_tree(&desk, root).await;
        pids.extend(opened.pids.iter().copied());
        held.push(opened);
    }
    let pending = root.join("ready.pending");
    fs::write(&pending, serde_json::to_vec(&pids).expect("encode the PIDs")).expect("write ready.pending");
    fs::rename(&pending, root.join(READY)).expect("publish ready.json");
    tokio::task::spawn_blocking(|| std::io::stdin().read_line(&mut String::new()))
        .await
        .expect("the stdin reader does not panic")
        .expect("read stdin until the parent goes away");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_a_killed_daemon_process_takes_its_terminal_processes_with_it() {
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        hold_terminals(Path::new(&root)).await;
        return;
    }
    let _serial = SERIAL.lock().await;
    let root = temp_dir();
    let mut child = Command::new(std::env::current_exe().expect("locate the test binary"))
        .args([KILLED, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_ROOT, root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the child Desk and Daemon");
    let ready = root.path().join(READY);
    let deadline = Instant::now() + WAIT;
    let pids: Vec<u32> = loop {
        match fs::read(&ready) {
            Ok(bytes) => break serde_json::from_slice(&bytes).expect("ready.json lists PIDs"),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => panic!("read {}: {e}", ready.display()),
        }
        assert!(
            child.try_wait().expect("poll the child").is_none(),
            "the child exited before its terminals were ready"
        );
        assert!(Instant::now() < deadline, "the child reported no terminals within {WAIT:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_all(&pids, true, "terminal processes are not running before the kill");

    child.kill().expect("kill the child process");
    child.wait().expect("reap the child process");
    let deadline = Instant::now() + KILL_WAIT;
    loop {
        let alive: Vec<u32> = pids.iter().copied().filter(|&pid| process_alive(pid)).collect();
        if alive.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "terminal processes {alive:?} of {pids:?} outlived the killed daemon process by {KILL_WAIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
