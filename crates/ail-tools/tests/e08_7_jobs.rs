#[path = "e08_7_jobs/ending.rs"]
mod ending;

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ail_harness::{OsProcessTree, ProcessTree, TreeCommand, TreeHandle, TreeProcess};
use ail_proto::fam::tool::{JobEnded, JobOutput, JobStarted, JobState};
use ail_proto::{
    ErrBody, Hello, Inbound, Incoming, Link, LinkConfig, MemTransport, Welcome, accept, connect,
    offered_range,
};
use ail_testkit::{capture, process_alive};
use ail_tools::{
    ContentBlock, JOB_LOG_LIMIT, JOB_RETENTION_MS, JobHost, JobHostConfig, MachineDir, MachineSet,
    ToolCtx, ToolError, ToolHost, WorkspaceCall,
};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use tokio::time::{Instant, sleep, timeout};

const INSTANCE: &str = "dev-e08-7-jobs";
const SESSION: &str = "s-jobs";
const WAIT: Duration = Duration::from_secs(20);

pub(crate) struct Fixture {
    dir: TempDir,
    tree: Arc<dyn ProcessTree>,
    log_limit: u64,
    host: ToolHost,
}

impl Fixture {
    pub(crate) fn new() -> Result<Fixture> {
        Fixture::with(Arc::new(OsProcessTree::new()), JOB_LOG_LIMIT)
    }

    pub(crate) fn with(tree: Arc<dyn ProcessTree>, log_limit: u64) -> Result<Fixture> {
        capture();
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("work"))?;
        let host = open(&dir.path().join("jobs"), tree.clone(), log_limit)?;
        Ok(Fixture {
            dir,
            tree,
            log_limit,
            host,
        })
    }

    pub(crate) fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    fn jobs_dir(&self) -> PathBuf {
        self.dir.path().join("jobs")
    }

    pub(crate) fn job_dir(&self, id: &str) -> PathBuf {
        self.jobs_dir().join(id)
    }

    pub(crate) fn jobs(&self) -> &JobHost {
        self.host.jobs()
    }

    fn second(&self) -> Result<ToolHost> {
        open(&self.jobs_dir(), self.tree.clone(), self.log_limit)
    }

    pub(crate) fn reopen(&mut self) -> Result<()> {
        self.host = self.second()?;
        Ok(())
    }

    fn ctx(&self, session: &str) -> ToolCtx {
        ToolCtx {
            session_id: session.to_string(),
            machine_set: MachineSet::new(
                MachineDir {
                    name: "home".to_string(),
                    cwd: self.work().to_string_lossy().into_owned(),
                },
                Vec::new(),
            )
            .expect("one machine"),
            permissions: BTreeSet::new(),
        }
    }

    async fn call_on(
        &self,
        host: &ToolHost,
        session: &str,
        tool: &str,
        args: Value,
    ) -> Result<String, ToolError> {
        let call = WorkspaceCall {
            tool: tool.to_string(),
            args: args.as_object().expect("arguments are an object").clone(),
        };
        let output = host.call(&self.ctx(session), call).await?;
        let [ContentBlock::Text { text }] = output.content.as_slice() else {
            panic!("expected one text block: {output:?}");
        };
        Ok(text.clone())
    }

    async fn call(&self, session: &str, tool: &str, args: Value) -> Result<String, ToolError> {
        self.call_on(&self.host, session, tool, args).await
    }

    pub(crate) async fn run(&self, command: &str, wait_s: u64) -> String {
        self.call(
            SESSION,
            "run",
            json!({"command": command, "wait_s": wait_s}),
        )
        .await
        .unwrap_or_else(|error| panic!("run {command:?}: {error}"))
    }

    pub(crate) async fn job(&self, id: &str, wait_s: u64, kill: bool) -> String {
        self.call(
            SESSION,
            "job",
            json!({"id": id, "wait_s": wait_s, "kill": kill}),
        )
        .await
        .unwrap_or_else(|error| panic!("job {id}: {error}"))
    }
}

fn open(dir: &Path, tree: Arc<dyn ProcessTree>, log_limit: u64) -> Result<ToolHost> {
    let mut config = JobHostConfig::new(dir.to_path_buf(), tree, INSTANCE);
    config.log_limit = log_limit;
    let jobs = JobHost::open(config).map_err(|error| anyhow!("{error}"))?;
    Ok(ToolHost::new(jobs))
}

pub(crate) fn field<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(key))
        .unwrap_or_else(|| panic!("missing {key:?} in {text}"))
}

fn body(text: &str) -> &str {
    text.split_once("\n\n").expect("a result body").1
}

fn script<'a>(bash: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { bash }
}

fn wait_for_file(file: &str, code: i32) -> String {
    if cfg!(windows) {
        format!(
            "$until = [DateTime]::UtcNow.AddSeconds(40); while ([DateTime]::UtcNow -lt $until) {{ if (Test-Path {file}) {{ exit {code} }}; Start-Sleep -Milliseconds 10 }}; exit 91"
        )
    } else {
        format!(
            "for ((i=0;i<4000;i++)); do if [ -f {file} ]; then exit {code}; fi; sleep .01; done; exit 91"
        )
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_millis() as u64
}

fn meta(dir: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(dir.join("meta.json"))?)?)
}

pub(crate) async fn pid(dir: &Path, name: &str) -> Result<u32> {
    let path = dir.join(format!("{name}.pid"));
    timeout(Duration::from_secs(8), async {
        loop {
            match fs::read_to_string(&path) {
                Ok(text) if !text.trim().is_empty() => return Ok(text.trim().parse()?),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| format!("waiting for {}", path.display()))?
}

pub(crate) async fn gone(pid: u32, within: Duration) -> bool {
    let until = Instant::now() + within;
    while process_alive(pid) {
        if Instant::now() >= until {
            return false;
        }
        sleep(Duration::from_millis(10)).await;
    }
    true
}

pub(crate) fn kill_pid(pid: u32) {
    if !process_alive(pid) {
        return;
    }
    #[cfg(unix)]
    {
        let killed = unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        assert!(
            killed == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH),
            "killing test process {pid}: {}",
            io::Error::last_os_error()
        );
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if handle.is_null() {
            return;
        }
        unsafe {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

#[cfg(windows)]
pub(crate) fn start_child(script: &str, name: &str, redirect: bool) -> String {
    let (script, window) = if redirect {
        (
            format!("& {{ {script} }} *> detached.stdout"),
            "-WindowStyle Hidden",
        )
    } else {
        (script.to_owned(), "-NoNewWindow")
    };
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    format!(
        r#"
        ${name} = Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile -NonInteractive -EncodedCommand {encoded}' {window} -PassThru
        [IO.File]::WriteAllText((Join-Path $PWD '{name}.pid'), [string]${name}.Id)
    "#
    )
}

#[derive(Default)]
pub(crate) struct FaultTree {
    inner: OsProcessTree,
    spawn_fails: bool,
    list_fails: Arc<AtomicU32>,
    terminate_fails: Arc<AtomicU32>,
    outside: Mutex<Option<std::sync::mpsc::Sender<io::PipeWriter>>>,
}

impl FaultTree {
    pub(crate) fn failing(list: u32, terminate: u32) -> FaultTree {
        FaultTree {
            list_fails: Arc::new(AtomicU32::new(list)),
            terminate_fails: Arc::new(AtomicU32::new(terminate)),
            ..FaultTree::default()
        }
    }

    #[cfg(windows)]
    pub(crate) fn hand_out_output(&self) -> std::sync::mpsc::Receiver<io::PipeWriter> {
        let (sender, receiver) = std::sync::mpsc::channel();
        *self.outside.lock().expect("outside writer mutex") = Some(sender);
        receiver
    }
}

impl ProcessTree for FaultTree {
    fn spawn(&self, command: &TreeCommand) -> io::Result<TreeProcess> {
        if self.spawn_fails {
            return Err(io::Error::other("the test process tree refuses to start"));
        }
        let mut process = self.inner.spawn(command)?;
        process.tree = Arc::new(FaultHandle {
            inner: process.tree,
            list_fails: self.list_fails.clone(),
            terminate_fails: self.terminate_fails.clone(),
        });
        if let Some(sender) = self.outside.lock().expect("outside writer mutex").take() {
            let (reader, mut writer) = io::pipe()?;
            let outside = writer.try_clone()?;
            let mut stdout = std::mem::replace(&mut process.stdout, reader);
            std::thread::spawn(move || io::copy(&mut stdout, &mut writer));
            sender
                .send(outside)
                .map_err(|_| io::Error::other("the test dropped the outside writer receiver"))?;
        }
        Ok(process)
    }
}

struct FaultHandle {
    inner: Arc<dyn TreeHandle>,
    list_fails: Arc<AtomicU32>,
    terminate_fails: Arc<AtomicU32>,
}

fn take(counter: &AtomicU32) -> bool {
    counter
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
            left.checked_sub(1)
        })
        .is_ok()
}

impl TreeHandle for FaultHandle {
    fn pids(&self) -> io::Result<Vec<u32>> {
        if take(&self.list_fails) {
            return Err(io::Error::other("the test process tree cannot list"));
        }
        self.inner.pids()
    }

    fn terminate(&self) -> io::Result<()> {
        if take(&self.terminate_fails) {
            return Err(io::Error::other("the test process tree cannot terminate"));
        }
        self.inner.terminate()
    }
}

#[derive(Debug)]
pub(crate) enum Report {
    Started(JobStarted),
    Output(JobOutput),
    Ended(JobEnded),
}

pub(crate) struct Desk {
    _link: Link,
    incoming: Incoming,
}

impl Desk {
    pub(crate) async fn attach(jobs: &JobHost) -> Result<Desk> {
        let (daemon_side, desk_side) = MemTransport::pair();
        let desk = tokio::spawn(accept(
            Box::new(desk_side),
            |_: &Hello| -> Result<Welcome, ErrBody> {
                Ok(Welcome {
                    proto: offered_range().max,
                    capabilities: Vec::new(),
                    capacity: Map::new(),
                    config: Map::new(),
                })
            },
            LinkConfig::new(INSTANCE, "c1"),
        ));
        let hello = Hello {
            proto: offered_range(),
            binary: "0.0.0".to_string(),
            client_name: "c1".to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            capabilities: Vec::new(),
            harnesses: Vec::new(),
            switch_id: None,
            home: std::env::temp_dir().to_str().expect("a UTF-8 temp directory").to_string(),
        };
        let (daemon, _) = connect(
            Box::new(daemon_side),
            hello,
            LinkConfig::new(INSTANCE, "c1"),
        )
        .await
        .context("connecting the test link")?;
        let (link, _) = desk.await?.context("accepting the test link")?;
        jobs.attach(daemon);
        let incoming = link.incoming();
        Ok(Desk {
            _link: link,
            incoming,
        })
    }

    pub(crate) async fn next(&mut self, within: Duration) -> Result<Option<Report>> {
        let Ok(inbound) = timeout(within, self.incoming.next()).await else {
            return Ok(None);
        };
        let Inbound::Oneway(msg) = inbound.context("the daemon link closed")? else {
            bail!("expected a oneway job report");
        };
        Ok(Some(match msg.t() {
            "job_started" => Report::Started(msg.parse()?),
            "job_output" => Report::Output(msg.parse()?),
            "job_ended" => Report::Ended(msg.parse()?),
            other => bail!("unexpected message tool.{other}"),
        }))
    }

    async fn expect(&mut self) -> Result<Report> {
        self.next(WAIT)
            .await?
            .context("a job report within the wait")
    }
}

fn decoded(output: &JobOutput) -> String {
    String::from_utf8(STANDARD.decode(&output.data).expect("base64 job output"))
        .expect("UTF-8 job output")
}

async fn until_meta(dir: &Path, key: &str, expected: Value) -> Result<()> {
    timeout(WAIT, async {
        loop {
            if meta(dir)?[key] == expected {
                return Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| {
        format!(
            "waiting for meta.json {key} = {expected}; report failures: {:?}",
            capture().named(INSTANCE, "job.report_failed")
        )
    })?
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_run_returns_utf8_output_exit_code_and_working_directory() -> Result<()> {
    let f = Fixture::new()?;
    fs::create_dir(f.work().join("sub"))?;
    fs::write(f.work().join("sub").join("marker.txt"), "here")?;
    let command = script(
        "printf 'héllo ✓ '; cat marker.txt; exit 3",
        "[Console]::Write('héllo ✓ '); [Console]::Write([IO.File]::ReadAllText((Join-Path $PWD 'marker.txt'))); exit 3",
    );
    let text = f
        .call(
            SESSION,
            "run",
            json!({"command": command, "wait_s": 30, "cwd": "sub"}),
        )
        .await
        .map_err(|error| anyhow!("{error}"))?;
    assert_eq!(field(&text, "status: "), "exited", "{text}");
    assert_eq!(field(&text, "exit_code: "), "3", "{text}");
    assert_eq!(body(&text), "héllo ✓ here", "{text}");
    assert_eq!(
        fs::read_to_string(field(&text, "log_path: "))?,
        "héllo ✓ here"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_log_limit_keeps_a_utf8_tail_and_does_not_stop_the_shell() -> Result<()> {
    let f = Fixture::with(Arc::new(OsProcessTree::new()), 32 * 1024 + 1)?;
    let command = script(
        "yes é | head -n 51200 | tr -d '\\n'; echo done > after; exit 4",
        "[Console]::Write('é' * 51200); Set-Content -Path after -Value done; exit 4",
    );
    let text = f.run(command, 30).await;
    assert_eq!(field(&text, "status: "), "exited", "{text}");
    assert_eq!(field(&text, "exit_code: "), "4", "{text}");
    assert!(f.work().join("after").is_file());
    assert!(text.contains("Output dropped after the job log reached its size limit.\n"));
    assert!(text.len() <= 16384, "{} bytes", text.len());
    let tail = body(&text)
        .strip_prefix("[… earlier output omitted. See log_path for the full log.]\n")
        .with_context(|| format!("tail notice missing: {text}"))?;
    assert!(!tail.is_empty() && tail.chars().all(|c| c == 'é'), "{tail}");
    let log = String::from_utf8(fs::read(field(&text, "log_path: "))?)?;
    assert_eq!(log.len(), 32 * 1024);
    assert!(log.ends_with(tail));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_wait_limit_uses_the_requested_deadline_and_returns_when_the_job_exits()
-> Result<()> {
    let f = Fixture::new()?;
    let refused = f
        .call(SESSION, "run", json!({"command": "exit 0", "wait_s": 46}))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "INVALID_ARGUMENT");
    let started = Instant::now();
    let text = f.run(&wait_for_file("go", 6), 1).await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(field(&text, "status: "), "running", "{text}");
    let id = field(&text, "job_id: ").to_string();
    let polled = Instant::now();
    assert_eq!(field(&f.job(&id, 1, false).await, "status: "), "running");
    assert!(polled.elapsed() >= Duration::from_secs(1));
    let waiting = Instant::now();
    let (ended, ()) = tokio::join!(f.job(&id, 30, false), async {
        sleep(Duration::from_millis(500)).await;
        fs::write(f.work().join("go"), "").expect("write go");
    });
    assert!(waiting.elapsed() < Duration::from_secs(15));
    assert_eq!(field(&ended, "status: "), "exited", "{ended}");
    assert_eq!(field(&ended, "exit_code: "), "6", "{ended}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_sessions_isolate_lists_reads_and_kills() -> Result<()> {
    let f = Fixture::new()?;
    let command = wait_for_file("go", 0);
    let mine = f.run(&command, 0).await;
    let theirs = f
        .call("s-other", "run", json!({"command": command, "wait_s": 0}))
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let mine = field(&mine, "job_id: ");
    let theirs = field(&theirs, "job_id: ");
    let list = f
        .call(SESSION, "job", json!({}))
        .await
        .map_err(|error| anyhow!("{error}"))?;
    assert!(list.contains(mine) && !list.contains(theirs), "{list}");
    let read = f
        .call(SESSION, "job", json!({"id": theirs}))
        .await
        .unwrap_err();
    assert_eq!(read.code, "JOB_NOT_FOUND");
    let kill = f
        .call(SESSION, "job", json!({"id": theirs, "kill": true}))
        .await
        .unwrap_err();
    assert_eq!(kill.code, "JOB_NOT_FOUND");
    assert_eq!(
        f.jobs().kill(SESSION, theirs).await.unwrap_err().code,
        "JOB_NOT_FOUND"
    );
    fs::write(f.work().join("go"), "")?;
    assert_eq!(field(&f.job(mine, 30, false).await, "status: "), "exited");
    let theirs = f
        .call("s-other", "job", json!({"id": theirs, "wait_s": 30}))
        .await
        .map_err(|error| anyhow!("{error}"))?;
    assert_eq!(field(&theirs, "status: "), "exited");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_restart_marks_running_jobs_lost_removes_unpublished_ones_and_keeps_numbers()
-> Result<()> {
    let f = Fixture::new()?;
    let running = f.run(&wait_for_file("go", 0), 0).await;
    let running = field(&running, "job_id: ").to_string();
    let (namespace, serial) = running.rsplit_once('-').expect("job id serial");
    let unpublished = f.jobs_dir().join(format!("{namespace}-{:016x}", 999));
    fs::create_dir(&unpublished)?;
    fs::write(unpublished.join("output.log"), "partial")?;
    let staging = f.jobs_dir().join(".new-staging");
    fs::write(&staging, "{")?;

    let restarted = f.second()?;
    assert!(!unpublished.exists());
    assert!(!staging.exists());
    let lost = f
        .call_on(&restarted, SESSION, "job", json!({"id": running}))
        .await
        .map_err(|error| anyhow!("{error}"))?;
    assert_eq!(field(&lost, "status: "), "lost", "{lost}");
    assert!(!lost.contains("exit_code: "), "{lost}");
    let fresh = f
        .call_on(
            &restarted,
            SESSION,
            "run",
            json!({"command": "exit 0", "wait_s": 30}),
        )
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let fresh = field(&fresh, "job_id: ");
    let (fresh_namespace, fresh_serial) = fresh.rsplit_once('-').expect("job id serial");
    assert_eq!(fresh_namespace, namespace);
    assert!(u64::from_str_radix(fresh_serial, 16)? > u64::from_str_radix(serial, 16)?);
    restarted
        .jobs()
        .shutdown()
        .await
        .map_err(|error| anyhow!("{error}"))?;
    assert_eq!(field(&f.job(&running, 0, true).await, "status: "), "killed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_open_reports_a_damaged_job_and_keeps_it() -> Result<()> {
    let f = Fixture::new()?;
    let text = f.run("exit 0", 30).await;
    let dir = f.job_dir(field(&text, "job_id: "));
    f.jobs()
        .shutdown()
        .await
        .map_err(|error| anyhow!("{error}"))?;
    fs::write(dir.join("meta.json"), "{")?;
    let error = match f.second() {
        Ok(_) => bail!("a damaged meta.json must stop the job host from opening"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.starts_with("JOB_ERROR: "), "{error}");
    assert!(error.contains("meta.json"), "{error}");
    assert!(dir.join("meta.json").is_file());
    assert!(dir.join("output.log").is_file());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_sweep_keeps_an_end_until_the_desk_confirms_it() -> Result<()> {
    let f = Fixture::new()?;
    let foreground = f.run("exit 0", 30).await;
    let foreground = field(&foreground, "job_id: ").to_string();
    let background = f.run(&wait_for_file("go", 5), 0).await;
    let background = field(&background, "job_id: ").to_string();
    fs::write(f.work().join("go"), "")?;
    assert_eq!(
        field(&f.job(&background, 30, false).await, "status: "),
        "exited"
    );

    f.jobs()
        .sweep(now_ms())
        .map_err(|error| anyhow!("{error}"))?;
    assert!(f.job_dir(&foreground).is_dir());
    assert!(f.job_dir(&background).join("output.log").is_file());

    let expired = now_ms() + JOB_RETENTION_MS + 60_000;
    f.jobs()
        .sweep(expired)
        .map_err(|error| anyhow!("{error}"))?;
    assert!(!f.job_dir(&foreground).exists());
    let read = f
        .call(SESSION, "job", json!({"id": foreground}))
        .await
        .unwrap_err();
    assert_eq!(read.code, "JOB_NOT_FOUND");
    assert!(f.job_dir(&background).is_dir());
    assert!(!f.job_dir(&background).join("output.log").exists());
    let kept = f.job(&background, 0, false).await;
    assert!(
        kept.contains("Output log removed 7 days after the job ended.\n"),
        "{kept}"
    );

    let mut desk = Desk::attach(f.jobs()).await?;
    assert!(
        matches!(desk.expect().await?, Report::Started(started) if started.job_id == background)
    );
    let Report::Ended(ended) = desk.expect().await? else {
        bail!("expected the job end");
    };
    assert_eq!((ended.state, ended.exit_code), (JobState::Exited, Some(5)));
    until_meta(&f.job_dir(&background), "desk_state", json!("exited")).await?;
    f.jobs()
        .sweep(expired)
        .map_err(|error| anyhow!("{error}"))?;
    assert!(!f.job_dir(&background).exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_restart_finishes_removing_an_expired_log() -> Result<()> {
    let mut f = Fixture::new()?;
    let text = f
        .run(script("printf kept", "[Console]::Write('kept')"), 30)
        .await;
    let id = field(&text, "job_id: ").to_string();
    f.jobs()
        .shutdown()
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let dir = f.job_dir(&id);
    let mut saved = meta(&dir)?;
    saved["log_removed"] = json!(true);
    saved["cursor"] = json!(0);
    fs::write(dir.join("meta.json"), serde_json::to_vec(&saved)?)?;
    f.reopen()?;
    assert!(!dir.join("output.log").exists());
    let shown = f.job(&id, 0, false).await;
    assert!(
        shown.contains("Output log removed 7 days after the job ended.\n"),
        "{shown}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_kill_ends_the_shell_child_and_grandchild() -> Result<()> {
    let f = Fixture::new()?;
    #[cfg(windows)]
    let command = format!(
        "{}\n[IO.File]::WriteAllText((Join-Path $PWD 'shell.pid'), [string]$PID); Start-Sleep -Seconds 30",
        start_child(
            &format!(
                "{}\nStart-Sleep -Seconds 30",
                start_child("Start-Sleep -Seconds 30", "grandchild", false)
            ),
            "child",
            false
        ),
    );
    #[cfg(unix)]
    let command = "echo $$ > shell.pid; bash -c 'sleep 30 & echo $! > grandchild.pid; wait' & echo $! > child.pid; wait".to_string();
    let text = f.run(&command, 0).await;
    let id = field(&text, "job_id: ");
    let pids = [
        pid(&f.work(), "shell").await?,
        pid(&f.work(), "child").await?,
        pid(&f.work(), "grandchild").await?,
    ];
    assert!(pids.iter().all(|pid| process_alive(*pid)), "{pids:?}");
    let killed = f.job(id, 0, true).await;
    assert_eq!(field(&killed, "status: "), "killed", "{killed}");
    assert!(!killed.contains("exit_code: "), "{killed}");
    let alive: Vec<u32> = pids.into_iter().filter(|pid| process_alive(*pid)).collect();
    assert!(alive.is_empty(), "{alive:?}");
    Ok(())
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_closes_job_object_handles_after_two_hundred_small_jobs() -> Result<()> {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    fn count() -> u32 {
        let mut count = 0;
        assert_ne!(
            unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) },
            0
        );
        count
    }
    let f = Fixture::new()?;
    f.run("exit 0", 30).await;
    let before = count();
    for _ in 0..200 {
        let text = f.run("exit 0", 30).await;
        assert_eq!(field(&text, "status: "), "exited", "{text}");
    }
    let after = count();
    assert!(
        after <= before + 16,
        "handles before: {before}; after: {after}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_run_becomes_a_background_job_and_reports_it_to_the_desk() -> Result<()> {
    let f = Fixture::new()?;
    let mut desk = Desk::attach(f.jobs()).await?;
    let foreground = f.run("exit 0", 30).await;
    assert_eq!(field(&foreground, "status: "), "exited");
    let command = script(
        "printf early; while [ ! -f go ]; do sleep .01; done; printf late; exit 2",
        "[Console]::Write('early'); while (!(Test-Path go)) { Start-Sleep -Milliseconds 10 }; [Console]::Write('late'); exit 2",
    );
    let first = f.run(command, 0).await;
    assert_eq!(field(&first, "status: "), "running", "{first}");
    let id = field(&first, "job_id: ").to_string();
    let early = timeout(WAIT, async {
        loop {
            let text = f.job(&id, 1, false).await;
            if !body(&text).is_empty() {
                return text;
            }
        }
    })
    .await?;
    assert_eq!(field(&early, "status: "), "running", "{early}");
    assert_eq!(body(&early), "early");

    let mut started = None;
    let mut output = String::new();
    while output.len() < "early".len() {
        match desk.expect().await? {
            Report::Started(report) if report.job_id == id => started = Some(report),
            Report::Output(report) if report.job_id == id => {
                assert_eq!(report.offset, output.len() as u64);
                output.push_str(&decoded(&report));
            }
            other => bail!("unexpected report {other:?}"),
        }
    }
    let started = started.context("the start is reported first")?;
    assert_eq!(started.session_id, SESSION);
    assert_eq!(started.call_id, id);
    assert_eq!(started.state, JobState::Running);
    assert_eq!(
        started.command,
        &command[..command.floor_char_boundary(120)]
    );
    assert_eq!(output, "early");

    fs::write(f.work().join("go"), "")?;
    let ended = f.job(&id, 30, false).await;
    assert_eq!(field(&ended, "status: "), "exited", "{ended}");
    assert_eq!(field(&ended, "exit_code: "), "2", "{ended}");
    assert_eq!(body(&ended), "late");
    loop {
        match desk.expect().await? {
            Report::Output(report) if report.job_id == id => {
                assert_eq!(report.offset, output.len() as u64);
                output.push_str(&decoded(&report));
            }
            Report::Ended(report) if report.job_id == id => {
                assert_eq!(
                    (report.state, report.exit_code),
                    (JobState::Exited, Some(2))
                );
                assert_eq!(report.session_id, SESSION);
                break;
            }
            other => bail!("unexpected report {other:?}"),
        }
    }
    assert_eq!(output, "earlylate");
    until_meta(&f.job_dir(&id), "desk_state", json!("exited")).await?;
    assert_eq!(meta(&f.job_dir(&id))?["desk_bytes"], json!(9));
    assert!(desk.next(Duration::from_secs(1)).await?.is_none());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_reports_resume_after_the_desk_reconnects() -> Result<()> {
    let f = Fixture::new()?;
    let mut desk = Desk::attach(f.jobs()).await?;
    let command = script(
        "printf a; while [ ! -f go ]; do sleep .01; done; printf b; exit 0",
        "[Console]::Write('a'); while (!(Test-Path go)) { Start-Sleep -Milliseconds 10 }; [Console]::Write('b'); exit 0",
    );
    let text = f.run(command, 0).await;
    let id = field(&text, "job_id: ").to_string();
    assert!(matches!(desk.expect().await?, Report::Started(report) if report.job_id == id));
    let Report::Output(first) = desk.expect().await? else {
        bail!("expected the first output");
    };
    assert_eq!((first.offset, decoded(&first).as_str()), (0, "a"));
    until_meta(&f.job_dir(&id), "desk_bytes", json!(1)).await?;
    f.jobs().detach();
    drop(desk);

    fs::write(f.work().join("go"), "")?;
    assert_eq!(field(&f.job(&id, 30, false).await, "status: "), "exited");
    let mut desk = Desk::attach(f.jobs()).await?;
    let Report::Output(second) = desk.expect().await? else {
        bail!("expected the output written while detached");
    };
    assert_eq!((second.offset, decoded(&second).as_str()), (1, "b"));
    let Report::Ended(ended) = desk.expect().await? else {
        bail!("expected the job end");
    };
    assert_eq!((ended.state, ended.exit_code), (JobState::Exited, Some(0)));
    until_meta(&f.job_dir(&id), "desk_state", json!("exited")).await?;
    Ok(())
}

fn block_meta_writes(dir: &Path, blocked: bool) -> Result<()> {
    #[cfg(windows)]
    {
        let path = dir.join("meta.json");
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_readonly(blocked);
        fs::set_permissions(&path, permissions)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if blocked { 0o555 } else { 0o755 };
        fs::set_permissions(dir, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_an_end_that_was_not_written_is_not_reported() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut desk = Desk::attach(f.jobs()).await?;
    let text = f.run(&wait_for_file("go", 0), 0).await;
    let id = field(&text, "job_id: ").to_string();
    assert!(matches!(desk.expect().await?, Report::Started(report) if report.job_id == id));
    until_meta(&f.job_dir(&id), "desk_state", json!("running")).await?;

    block_meta_writes(&f.job_dir(&id), true)?;
    fs::write(f.work().join("go"), "")?;
    let failed = timeout(WAIT, async {
        loop {
            match f.call(SESSION, "job", json!({"id": id, "wait_s": 1})).await {
                Err(error) => return error,
                Ok(text) => assert_eq!(field(&text, "status: "), "running", "{text}"),
            }
        }
    })
    .await?;
    block_meta_writes(&f.job_dir(&id), false)?;
    assert_eq!(failed.code, "JOB_ERROR", "{failed}");
    assert!(desk.next(Duration::from_secs(1)).await?.is_none());
    assert_eq!(meta(&f.job_dir(&id))?["status"], json!("running"));

    f.jobs().detach();
    f.reopen()?;
    let mut desk = Desk::attach(f.jobs()).await?;
    let Report::Ended(ended) = desk.expect().await? else {
        bail!("expected the job end after the restart");
    };
    assert_eq!(
        (ended.job_id.as_str(), ended.state, ended.exit_code),
        (id.as_str(), JobState::Lost, None)
    );
    assert_eq!(field(&f.job(&id, 0, false).await, "status: "), "lost");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_shutdown_ends_background_jobs_as_lost() -> Result<()> {
    let f = Fixture::new()?;
    let text = f.run(&wait_for_file("go", 0), 0).await;
    let id = field(&text, "job_id: ").to_string();
    let listed = f.jobs().list(SESSION, 16384);
    assert!(listed.contains(&id), "{listed}");
    f.jobs()
        .shutdown()
        .await
        .map_err(|error| anyhow!("{error}"))?;
    let ended = f.job(&id, 0, false).await;
    assert_eq!(field(&ended, "status: "), "lost", "{ended}");
    assert!(!ended.contains("exit_code: "), "{ended}");
    let refused = f
        .call(SESSION, "run", json!({"command": "exit 0"}))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "JOB_ERROR");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_shutdown_reports_a_failed_termination() -> Result<()> {
    let f = Fixture::with(Arc::new(FaultTree::failing(0, 1)), JOB_LOG_LIMIT)?;
    let text = f.run(&wait_for_file("go", 0), 0).await;
    let id = field(&text, "job_id: ").to_string();
    let error = f.jobs().shutdown().await.unwrap_err();
    assert_eq!(error.code, "JOB_ERROR");
    assert!(error.message.contains("cannot terminate"), "{error}");
    f.jobs()
        .kill(SESSION, &id)
        .await
        .map_err(|error| anyhow!("{error}"))?;
    assert_eq!(field(&f.job(&id, 0, false).await, "status: "), "killed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_run_removes_the_job_when_the_shell_cannot_start() -> Result<()> {
    let tree = FaultTree {
        spawn_fails: true,
        ..FaultTree::default()
    };
    let f = Fixture::with(Arc::new(tree), JOB_LOG_LIMIT)?;
    let error = f
        .call(SESSION, "run", json!({"command": "exit 0"}))
        .await
        .unwrap_err();
    assert_eq!(error.code, "JOB_ERROR");
    assert!(error.message.contains("refuses to start"), "{error}");
    let entries: Vec<String> = fs::read_dir(f.jobs_dir())?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<_>>()?;
    assert_eq!(entries, ["serial.json"]);
    assert_eq!(
        f.jobs().list(SESSION, 16384),
        "(No jobs from this session.)"
    );
    Ok(())
}
