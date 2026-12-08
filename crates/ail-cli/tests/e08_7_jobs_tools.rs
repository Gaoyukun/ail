mod support;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ail_proto::fam::tool::JobKill;
use ail_proto::{DialTarget, Dialer, Frame, FrameSink, FrameStream, Msg, ProtoError, Transport, encode};
use ail_testkit::{capture, process_alive, temp_dir};
use futures_util::future::BoxFuture;
use futures_util::{Sink, StreamExt, stream};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use support::WAIT;
use support::world::{World, result_text};

const CLIENT: &str = "m1";
const PERMISSIONS: &[&str] = &["workspace_read", "workspace_write"];

fn field<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(key))
        .unwrap_or_else(|| panic!("missing {key:?} in {text}"))
}

fn body(text: &str) -> &str {
    text.split_once("\n\n").unwrap_or_else(|| panic!("no result body in {text}")).1
}

fn script<'a>(bash: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { bash }
}

fn between(first: &str, file: &str, then: &str, code: i32) -> String {
    if cfg!(windows) {
        format!(
            "[Console]::Write('{first}'); while (!(Test-Path {file})) {{ Start-Sleep -Milliseconds 10 }}; [Console]::Write('{then}'); exit {code}"
        )
    } else {
        format!("printf '{first}'; while [ ! -f {file} ]; do sleep .01; done; printf '{then}'; exit {code}")
    }
}

async fn session_cwd(world: &World, session: &str) -> PathBuf {
    let (status, detail) = world.get(&format!("/api/sessions/{session}")).await;
    assert_eq!(status, 200, "{detail}");
    PathBuf::from(detail["cwd"].as_str().unwrap_or_else(|| panic!("session {session} has no cwd: {detail}")))
}

async fn tool(world: &World, session: &str, name: &str, args: Value) -> String {
    let result = world.call(session, name, args.clone()).await;
    assert_eq!(result["isError"], json!(false), "{name} {args}: {result}");
    result_text(&result).to_string()
}

async fn run(world: &World, session: &str, command: &str, wait_s: u64) -> String {
    tool(world, session, "run", json!({ "command": command, "wait_s": wait_s })).await
}

#[derive(Debug)]
struct Row {
    session_id: Option<String>,
    state: String,
    exit_code: Option<i64>,
    log_path: String,
    log_bytes: i64,
}

fn row(world: &World, id: &str) -> Option<Row> {
    world
        .desk_db()
        .query_row(
            "SELECT session_id, state, exit_code, log_path, log_bytes FROM background_jobs WHERE id = ?1",
            [id],
            |row| {
                Ok(Row {
                    session_id: row.get(0)?,
                    state: row.get(1)?,
                    exit_code: row.get(2)?,
                    log_path: row.get(3)?,
                    log_bytes: row.get(4)?,
                })
            },
        )
        .optional()
        .expect("read background_jobs")
}

async fn wait_row(world: &World, id: &str, what: &str, done: impl Fn(&Row) -> bool) -> Row {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(found) = row(world, id) {
            if done(&found) {
                return found;
            }
            assert!(Instant::now() < deadline, "job {id}: {what}: {found:?}");
        } else {
            assert!(Instant::now() < deadline, "job {id}: {what}: no row");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn job_dir(world: &World, id: &str) -> PathBuf {
    world.root.join(format!("state-{CLIENT}")).join("jobs").join(id)
}

fn assert_logs_match(world: &World, id: &str, row: &Row) {
    assert_eq!(row.log_path, format!("job-logs/{id}.log"));
    let executed = fs::read(job_dir(world, id).join("output.log")).expect("read the execution log");
    let recorded = fs::read(world.root.join("desk").join(&row.log_path)).expect("read the Desk job log");
    assert_eq!(row.log_bytes, executed.len() as i64);
    assert_eq!(recorded, executed);
}

async fn pid(dir: &Path, name: &str) -> u32 {
    let path = dir.join(format!("{name}.pid"));
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok(text) = fs::read_to_string(&path)
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "no pid in {}", path.display());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_run_and_job_answer_in_time_background_list_tail_wait_and_reach_the_desk() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-jobs-run", &[CLIENT]).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;

    let done = run(&world, &session, script("printf sync; exit 4", "[Console]::Write('sync'); exit 4"), 30).await;
    assert_eq!(field(&done, "status: "), "exited", "{done}");
    assert_eq!(field(&done, "exit_code: "), "4", "{done}");
    assert_eq!(body(&done), "sync");

    let stdin = run(
        &world,
        &session,
        script(
            "if read -r line; then printf 'got:%s' \"$line\"; else printf stdin-closed; fi",
            "$line = [Console]::In.ReadLine(); if ($null -eq $line) { [Console]::Write('stdin-closed') } else { [Console]::Write('got:' + $line) }",
        ),
        30,
    )
    .await;
    assert_eq!(body(&stdin), "stdin-closed", "{stdin}");

    let asked = Instant::now();
    let command = script(
        "while [ ! -f speak ]; do sleep .01; done; printf early; while [ ! -f go ]; do sleep .01; done; printf late; exit 6",
        "while (!(Test-Path speak)) { Start-Sleep -Milliseconds 10 }; [Console]::Write('early'); while (!(Test-Path go)) { Start-Sleep -Milliseconds 10 }; [Console]::Write('late'); exit 6",
    );
    let started = run(&world, &session, command, 1).await;
    assert!(asked.elapsed() >= Duration::from_secs(1));
    assert_eq!(field(&started, "status: "), "running", "{started}");
    assert_eq!(body(&started), "", "{started}");
    let id = field(&started, "job_id: ").to_string();
    let listed = tool(&world, &session, "job", json!({})).await;
    assert!(listed.lines().any(|line| line.starts_with(&id) && line.contains("| running |")), "{listed}");
    let polled = tool(&world, &session, "job", json!({ "id": id, "wait_s": 1 })).await;
    assert_eq!(field(&polled, "status: "), "running", "{polled}");
    assert_eq!(body(&polled), "", "{polled}");
    wait_row(&world, &id, "the start reaches the Desk", |row| row.state == "running").await;

    fs::write(cwd.join("speak"), "").expect("write speak");
    let log = job_dir(&world, &id).join("output.log");
    let deadline = Instant::now() + WAIT;
    while fs::read_to_string(&log).expect("read the execution log") != "early" {
        assert!(Instant::now() < deadline, "the job did not write its first output");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let tail = tool(&world, &session, "job", json!({ "id": id })).await;
    assert_eq!(field(&tail, "status: "), "running", "{tail}");
    assert_eq!(body(&tail), "early", "{tail}");

    fs::write(cwd.join("go"), "").expect("write go");
    let ended = tool(&world, &session, "job", json!({ "id": id, "wait_s": 30 })).await;
    assert_eq!(field(&ended, "status: "), "exited", "{ended}");
    assert_eq!(field(&ended, "exit_code: "), "6", "{ended}");
    assert_eq!(body(&ended), "late", "{ended}");
    let recorded = wait_row(&world, &id, "the end reaches the Desk", |row| row.state == "exited").await;
    assert_eq!(recorded.exit_code, Some(6));
    assert_eq!(recorded.session_id.as_deref(), Some(session.as_str()));
    assert_logs_match(&world, &id, &recorded);
    assert_eq!(fs::read_to_string(job_dir(&world, &id).join("output.log")).expect("log"), "earlylate");
    assert!(row(&world, field(&done, "job_id: ")).is_none(), "a job that ends within wait_s is not reported");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_kill_through_the_shim_empties_the_process_tree() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-jobs-kill", &[CLIENT]).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    fs::write(
        cwd.join("child.ps1"),
        "$g = Start-Process -FilePath ping.exe -ArgumentList '-n 60 127.0.0.1' -NoNewWindow -PassThru\n[IO.File]::WriteAllText((Join-Path $PWD 'grandchild.pid'), [string]$g.Id)\nStart-Sleep -Seconds 60\n",
    )
    .expect("write child.ps1");
    let command = script(
        "echo $$ > shell.pid; bash -c 'sleep 60 & echo $! > grandchild.pid; wait' & echo $! > child.pid; wait",
        "[IO.File]::WriteAllText((Join-Path $PWD 'shell.pid'), [string]$PID); $c = Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File child.ps1' -NoNewWindow -PassThru; [IO.File]::WriteAllText((Join-Path $PWD 'child.pid'), [string]$c.Id); Start-Sleep -Seconds 60",
    );
    let started = run(&world, &session, command, 0).await;
    let id = field(&started, "job_id: ").to_string();
    let pids = [pid(&cwd, "shell").await, pid(&cwd, "child").await, pid(&cwd, "grandchild").await];
    assert!(pids.iter().all(|pid| process_alive(*pid)), "{pids:?}");

    let killed = tool(&world, &session, "job", json!({ "id": id, "kill": true })).await;
    assert_eq!(field(&killed, "status: "), "killed", "{killed}");
    let alive: Vec<u32> = pids.into_iter().filter(|pid| process_alive(*pid)).collect();
    assert!(alive.is_empty(), "{alive:?}");
    let recorded = wait_row(&world, &id, "the kill reaches the Desk", |row| row.state == "killed").await;
    assert_eq!(recorded.exit_code, None);
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_large_output_returns_the_tail_and_view_reads_the_log_path() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-jobs-tail", &[CLIENT]).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let command = script(
        "echo HEAD; for i in $(seq 1 3000); do echo \"line $i of the long job output\"; done; printf TAIL",
        "[Console]::WriteLine('HEAD'); foreach ($i in 1..3000) { [Console]::WriteLine(\"line $i of the long job output\") }; [Console]::Write('TAIL')",
    );
    let text = run(&world, &session, command, 30).await;
    assert_eq!(field(&text, "status: "), "exited", "{text}");
    assert!(text.len() <= 16384, "{} bytes", text.len());
    let tail = body(&text)
        .strip_prefix("[… earlier output omitted. See log_path for the full log.]\n")
        .unwrap_or_else(|| panic!("no tail notice: {text}"));
    assert!(tail.ends_with("TAIL") && !tail.contains("HEAD"), "{tail}");

    let log_path = field(&text, "log_path: ").to_string();
    let viewed = tool(&world, &session, "view", json!({ "path": log_path, "limit": 2 })).await;
    assert!(viewed.contains("HEAD") && viewed.contains("line 1 of the long job output"), "{viewed}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_desk_rows_and_job_logs_catch_up_after_a_reconnect() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-jobs-resend", &[CLIENT]).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;

    let started = run(&world, &session, &between("before", "go", "after", 3), 0).await;
    let id = field(&started, "job_id: ").to_string();
    wait_row(&world, &id, "the first output reaches the Desk", |row| row.log_bytes == 6).await;

    world.sever(CLIENT).await;
    fs::write(cwd.join("go"), "").expect("write go");
    let deadline = Instant::now() + WAIT;
    loop {
        let meta: Value = serde_json::from_slice(&fs::read(job_dir(&world, &id).join("meta.json")).expect("read meta.json"))
            .expect("meta.json is JSON");
        if meta["status"] == json!("exited") {
            break;
        }
        assert!(Instant::now() < deadline, "the job did not end while the Daemon was offline: {meta}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let offline = row(&world, &id).expect("the row stays while the Daemon is offline");
    assert_eq!((offline.state.as_str(), offline.log_bytes), ("running", 6));

    world.restore(CLIENT).await;
    let recorded = wait_row(&world, &id, "the end is reported after the reconnect", |row| row.state == "exited").await;
    assert_eq!(recorded.exit_code, Some(3));
    assert_logs_match(&world, &id, &recorded);
    assert_eq!(fs::read_to_string(world.root.join("desk").join(&recorded.log_path)).expect("desk log"), "beforeafter");
    world.close().await;
}

#[derive(Default)]
struct Tap {
    inject: Mutex<Option<mpsc::UnboundedSender<Frame>>>,
    replies: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    next: AtomicU64,
}

impl Tap {
    async fn request(&self, msg: Msg) -> Value {
        let id = (1 << 40) + self.next.fetch_add(1, Ordering::SeqCst);
        let (reply, answered) = oneshot::channel();
        self.replies.lock().expect("tap replies mutex").insert(id, reply);
        let frame = encode(id, None, &msg).expect("encode the injected request");
        self.inject
            .lock()
            .expect("tap inject mutex")
            .as_ref()
            .expect("the daemon is connected")
            .send(frame)
            .expect("inject into the daemon link");
        tokio::time::timeout(WAIT, answered)
            .await
            .expect("the daemon answers within the wait")
            .expect("the tap keeps the reply")
    }
}

struct TapDialer {
    inner: Arc<dyn Dialer>,
    tap: Arc<Tap>,
}

impl Dialer for TapDialer {
    fn dial<'a>(&'a self, target: &'a DialTarget) -> BoxFuture<'a, Result<Box<dyn Transport>, ProtoError>> {
        Box::pin(async move {
            let inner = self.inner.dial(target).await?;
            Ok(Box::new(Tapped { inner, tap: self.tap.clone() }) as Box<dyn Transport>)
        })
    }
}

struct Tapped {
    inner: Box<dyn Transport>,
    tap: Arc<Tap>,
}

impl Transport for Tapped {
    fn split(self: Box<Self>) -> (FrameSink, FrameStream) {
        let (sink, inner) = self.inner.split();
        let (inject, injected) = mpsc::unbounded_channel();
        *self.tap.inject.lock().expect("tap inject mutex") = Some(inject);
        let merged = stream::unfold((inner, injected), |(mut inner, mut injected)| async move {
            let item = tokio::select! {
                item = inner.next() => item,
                Some(frame) = injected.recv() => Some(Ok(frame)),
            };
            item.map(|item| (item, (inner, injected)))
        });
        (Box::pin(Divert { inner: sink, tap: self.tap }), Box::pin(merged))
    }
}

struct Divert {
    inner: FrameSink,
    tap: Arc<Tap>,
}

impl Sink<Frame> for Divert {
    type Error = ProtoError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ProtoError>> {
        self.get_mut().inner.as_mut().poll_ready(cx)
    }

    fn start_send(self: Pin<&mut Self>, frame: Frame) -> Result<(), ProtoError> {
        let this = self.get_mut();
        if let Frame::Text(text) = &frame
            && let Ok(value) = serde_json::from_str::<Value>(text)
            && let Some(re) = value["re"].as_u64()
            && let Some(reply) = this.tap.replies.lock().expect("tap replies mutex").remove(&re)
        {
            reply.send(value).expect("the test waits for the reply");
            return Ok(());
        }
        this.inner.as_mut().start_send(frame)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ProtoError>> {
        self.get_mut().inner.as_mut().poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ProtoError>> {
        self.get_mut().inner.as_mut().poll_close(cx)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_jobs_desk_kill_request_ends_the_job_and_an_unknown_job_is_reported_lost() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-7-jobs-desk-kill";
    let tap = Arc::new(Tap::default());
    let world = World::open_with(root.path(), instance, &[CLIENT], |config| {
        config.dialer = Arc::new(TapDialer {
            inner: config.dialer.clone(),
            tap: tap.clone(),
        });
    })
    .await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    let command = script(
        "echo $$ > shell.pid; sleep 60",
        "[IO.File]::WriteAllText((Join-Path $PWD 'shell.pid'), [string]$PID); Start-Sleep -Seconds 60",
    );
    let started = run(&world, &session, command, 0).await;
    let id = field(&started, "job_id: ").to_string();
    let shell = pid(&cwd, "shell").await;
    wait_row(&world, &id, "the start reaches the Desk", |row| row.state == "running").await;

    let kill = |effect: &str, job: &str| {
        Msg::new(
            "tool",
            "job_kill",
            JobKill {
                effect_id: effect.to_string(),
                job_id: job.to_string(),
                session_id: session.clone(),
            },
        )
        .expect("a job_kill message")
    };
    let reply = tap.request(kill("e08-7-kill-known", &id)).await;
    assert_eq!(reply["t"], json!("ok"), "{reply}");
    let recorded = wait_row(&world, &id, "the Desk records the kill", |row| row.state == "killed").await;
    assert_eq!(recorded.exit_code, None);
    assert!(!process_alive(shell), "shell {shell} survived the kill");

    let unknown = "j-unknown-0000000000000001";
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after the epoch").as_millis() as i64;
    world
        .desk_db()
        .execute(
            "INSERT INTO background_jobs (id, session_id, client, call_id, command, state, log_path, created_at, started_at) VALUES (?1, ?2, ?3, ?1, 'sleep 60', 'running', ?4, ?5, ?5)",
            rusqlite::params![unknown, session, CLIENT, format!("job-logs/{unknown}.log"), now],
        )
        .expect("a Desk row for a job the Daemon does not know");
    let reply = tap.request(kill("e08-7-kill-unknown", unknown)).await;
    assert_eq!(reply["t"], json!("ok"), "{reply}");
    let recorded = wait_row(&world, unknown, "the Desk records the unknown job as lost", |row| row.state == "lost").await;
    assert_eq!(recorded.exit_code, None);
    logs.wait_for(instance, "job.lost", WAIT);
    let lost = logs.named(instance, "job.lost");
    assert!(lost.iter().any(|event| event["job_id"] == json!(unknown)), "{lost:?}");
    world.close().await;
}
