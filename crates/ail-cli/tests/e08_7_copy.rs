mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ail_daemon::DaemonConfig;
use ail_proto::fam::tool::{Chunk, CopyWrite};
use ail_proto::{DialTarget, Dialer, FRAME_MAX_BYTES, Frame, FrameSink, FrameStream, Msg, ProtoError, Transport, encode};
use ail_testkit::{process_alive, temp_dir};
use ail_tools::{COPY_CHUNK_BYTES, COPY_STAGING_PREFIX};
use futures_util::future::{self, BoxFuture};
use futures_util::StreamExt;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use support::world::{World, result_text};
use support::{WAIT, wait_client};

const PERMISSIONS: &[&str] = &["workspace_read", "workspace_write"];
const MIB: usize = 1 << 20;

fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn sha(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    format!("{:x}", Sha256::digest(&bytes))
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().expect("a file has a parent")).expect("create the parent directory");
    fs::write(path, bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

fn tree(root: &Path) -> BTreeMap<String, Option<String>> {
    fn walk(root: &Path, dir: &Path, found: &mut BTreeMap<String, Option<String>>) {
        for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
            let path = entry.expect("a directory entry").path();
            let name = path.strip_prefix(root).expect("under the root").to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                found.insert(name, None);
                walk(root, &path, found);
            } else {
                found.insert(name, Some(sha(&path)));
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(root, root, &mut found);
    found
}

fn staged(dir: &Path) -> Vec<String> {
    tree(dir)
        .into_keys()
        .filter(|name| name.rsplit('/').next().is_some_and(|file| file.starts_with(COPY_STAGING_PREFIX)))
        .collect()
}

async fn nothing_staged(dir: &Path) {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = staged(dir);
        if left.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "staged files stay in {}: {left:?}", dir.display());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn session_cwd(world: &World, session: &str) -> PathBuf {
    let (status, detail) = world.get(&format!("/api/sessions/{session}")).await;
    assert_eq!(status, 200, "{detail}");
    PathBuf::from(detail["cwd"].as_str().unwrap_or_else(|| panic!("session {session} has no cwd: {detail}")))
}

async fn done(world: &World, session: &str, tool: &str, args: Value) -> String {
    let result = world.call(session, tool, args.clone()).await;
    assert_eq!(result["isError"], json!(false), "{tool} {args}: {result}");
    result_text(&result).to_string()
}

async fn refused(world: &World, session: &str, tool: &str, args: Value, code: &str) -> String {
    let result = world.call(session, tool, args.clone()).await;
    assert_eq!(result["isError"], json!(true), "{tool} {args}: {result}");
    let text = result_text(&result).to_string();
    assert!(text.starts_with(&format!("{code}: ")), "{tool} {args}: {text}");
    text
}

fn copy(from_host: &str, from_path: &str, to_host: &str, to_path: &str) -> Value {
    json!({ "from_host": from_host, "from_path": from_path, "to_host": to_host, "to_path": to_path })
}

#[derive(Clone, Copy)]
enum Fault {
    Tamper,
    CutAt(usize),
    Delay(Duration),
}

struct FaultyTarget {
    inner: Arc<dyn Dialer>,
    fault: Fault,
    seen: Arc<AtomicUsize>,
}

impl Dialer for FaultyTarget {
    fn dial<'a>(&'a self, target: &'a DialTarget) -> BoxFuture<'a, Result<Box<dyn Transport>, ProtoError>> {
        Box::pin(async move {
            let inner = self.inner.dial(target).await?;
            Ok(Box::new(Faulted {
                inner,
                fault: self.fault,
                seen: self.seen.clone(),
            }) as Box<dyn Transport>)
        })
    }
}

struct Faulted {
    inner: Box<dyn Transport>,
    fault: Fault,
    seen: Arc<AtomicUsize>,
}

fn copy_write(frame: &Frame) -> Option<Value> {
    let Frame::Text(text) = frame else { return None };
    let value: Value = serde_json::from_str(text).ok()?;
    (value["fam"] == json!("tool") && value["t"] == json!("copy_write")).then_some(value)
}

fn tamper(frame: Frame, seen: &AtomicUsize) -> Frame {
    let Some(mut value) = copy_write(&frame) else { return frame };
    let Some(data) = value["b"]["data"].as_str().filter(|data| !data.is_empty()).map(str::to_string) else {
        return frame;
    };
    if seen.fetch_add(1, Ordering::SeqCst) != 0 {
        return frame;
    }
    let swapped = if data.starts_with('A') { "B" } else { "A" };
    value["b"]["data"] = json!(format!("{swapped}{}", &data[1..]));
    Frame::Text(value.to_string())
}

impl Transport for Faulted {
    fn split(self: Box<Self>) -> (FrameSink, FrameStream) {
        let Faulted { inner, fault, seen } = *self;
        let (sink, stream) = inner.split();
        let stream: FrameStream = match fault {
            Fault::Tamper => Box::pin(stream.map(move |item| item.map(|frame| tamper(frame, &seen)))),
            Fault::CutAt(at) => Box::pin(stream.take_while(move |item| {
                let cut = matches!(item, Ok(frame) if copy_write(frame).is_some())
                    && seen.fetch_add(1, Ordering::SeqCst) + 1 == at;
                future::ready(!cut)
            })),
            Fault::Delay(pause) => Box::pin(stream.then(move |item| async move {
                if matches!(&item, Ok(frame) if copy_write(frame).is_some()) {
                    tokio::time::sleep(pause).await;
                }
                item
            })),
        };
        (sink, stream)
    }
}

async fn faulty_world(root: &Path, instance: &str, fault: Fault) -> World {
    let seen = Arc::new(AtomicUsize::new(0));
    World::open_with(root, instance, &["m1", "m2"], move |config: &mut DaemonConfig| {
        if config.state_dir.ends_with("state-m2") {
            config.dialer = Arc::new(FaultyTarget {
                inner: config.dialer.clone(),
                fault,
                seen: seen.clone(),
            });
        }
    })
    .await
}

#[test]
fn e08_7_copy_a_full_chunk_frame_stays_under_the_frame_limit() {
    let data = String::from_utf8(vec![b'A'; COPY_CHUNK_BYTES.div_ceil(3) * 4]).expect("ASCII");
    let path = format!("C:/{}", "p".repeat(4096));
    let write = CopyWrite {
        transfer_id: format!("cp_{}", "f".repeat(32)),
        path,
        offset: u64::MAX,
        data: data.clone(),
        eof: true,
        sha256: Some("f".repeat(64)),
    };
    let chunk = Chunk {
        transfer_id: write.transfer_id.clone(),
        offset: u64::MAX,
        data,
        eof: true,
        sha256: Some("f".repeat(64)),
    };
    for msg in [Msg::new("tool", "copy_write", write), Msg::new("tool", "chunk", chunk)] {
        let Frame::Text(text) = encode(u64::MAX, Some(u64::MAX), &msg.expect("a copy message")).expect("encode") else {
            panic!("copy frames are text");
        };
        assert!(text.len() < FRAME_MAX_BYTES, "{} bytes against the {FRAME_MAX_BYTES}-byte frame limit", text.len());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_copy_files_and_a_directory_with_empty_ones_match_end_to_end() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-copy", &["m1", "m2"]).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    let m2 = world.home("m2").to_path_buf();

    put(&cwd.join("crlf.txt"), b"one\r\ntwo\r\n\r\nthree");
    put(&cwd.join("big.bin"), &noise(2 * MIB + MIB / 2 + 17, 7));
    put(&cwd.join("tree/a.txt"), b"a\r\n");
    put(&cwd.join("tree/zero.txt"), b"");
    put(&cwd.join("tree/sub/b.bin"), &noise(MIB + 3, 11));
    fs::create_dir_all(cwd.join("tree/empty")).expect("an empty directory");
    fs::create_dir_all(cwd.join("tree/sub/deeper")).expect("a nested empty directory");

    let text = done(&world, &session, "copy", copy("m1", "crlf.txt", "m2", "in/crlf.txt")).await;
    assert!(text.starts_with("Copied m1:") && text.contains("1 files, 0 directories, 17 bytes"), "{text}");
    assert_eq!(fs::read(m2.join("in/crlf.txt")).expect("the copy"), b"one\r\ntwo\r\n\r\nthree");

    let text = done(&world, &session, "copy", copy("m1", "big.bin", "m2", "in/")).await;
    assert!(text.contains(&format!("{} bytes", 2 * MIB + MIB / 2 + 17)), "{text}");
    assert_eq!(sha(&m2.join("in/big.bin")), sha(&cwd.join("big.bin")));

    let text = done(&world, &session, "copy", copy("m1", "tree", "m2", "tree-copy")).await;
    assert!(text.contains("3 files, 4 directories"), "{text}");
    let copied = tree(&m2.join("tree-copy"));
    assert_eq!(copied, tree(&cwd.join("tree")));
    assert_eq!(copied.get("empty"), Some(&None), "{copied:?}");
    assert_eq!(copied.get("sub/deeper"), Some(&None), "{copied:?}");

    put(&cwd.join("crlf.txt"), b"replaced\r\n");
    done(&world, &session, "copy", copy("m1", "crlf.txt", "m2", "in/crlf.txt")).await;
    assert_eq!(fs::read(m2.join("in/crlf.txt")).expect("the replaced copy"), b"replaced\r\n");

    done(&world, &session, "copy", copy("m2", "in", "m1", "back/")).await;
    assert_eq!(fs::read(cwd.join("back/in/crlf.txt")).expect("the copy back"), b"replaced\r\n");
    assert_eq!(sha(&cwd.join("back/in/big.bin")), sha(&cwd.join("big.bin")));

    assert_eq!(staged(&m2), Vec::<String>::new());
    assert_eq!(staged(&cwd), Vec::<String>::new());
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_copy_refuses_a_host_outside_the_set_and_an_offline_source() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-copy-refused", &["m1", "m2"]).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    put(&cwd.join("a.txt"), b"a");
    put(&world.home("m2").join("b.txt"), b"b");

    refused(&world, &session, "copy", copy("m1", "a.txt", "m9", "a.txt"), "AUTHZ_DENIED").await;
    refused(&world, &session, "copy", copy("m9", "a.txt", "m2", "a.txt"), "AUTHZ_DENIED").await;
    assert!(!world.home("m2").join("a.txt").exists());

    world.sever("m2").await;
    refused(&world, &session, "copy", copy("m2", "b.txt", "m1", "b.txt"), "CLIENT_OFFLINE").await;
    assert!(!cwd.join("b.txt").exists());
    world.restore("m2").await;
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_copy_a_tampered_chunk_fails_the_hash_and_leaves_nothing() {
    let root = temp_dir();
    let world = faulty_world(root.path(), "dev-e08-7-copy-tamper", Fault::Tamper).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    put(&cwd.join("big.bin"), &noise(MIB + MIB / 2, 3));

    let text = refused(&world, &session, "copy", copy("m1", "big.bin", "m2", "t/big.bin"), "COPY_HASH_MISMATCH").await;
    assert!(text.contains("stopped after 0 files and"), "{text}");
    let m2 = world.home("m2");
    assert!(!m2.join("t/big.bin").exists());
    nothing_staged(m2).await;
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_copy_target_dropping_mid_transfer_fails_then_a_retry_succeeds() {
    let root = temp_dir();
    let world = faulty_world(root.path(), "dev-e08-7-copy-cut", Fault::CutAt(2)).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    put(&cwd.join("big.bin"), &noise(2 * MIB + MIB / 2, 5));

    let text = refused(&world, &session, "copy", copy("m1", "big.bin", "m2", "cut/big.bin"), "LINK_CLOSED").await;
    assert!(text.contains(&format!("stopped after 0 files and {MIB} bytes")), "{text}");
    let m2 = world.home("m2").to_path_buf();
    nothing_staged(&m2).await;
    assert!(!m2.join("cut/big.bin").exists());

    wait_client(&world.desk, "m2", true).await;
    done(&world, &session, "copy", copy("m1", "big.bin", "m2", "cut/big.bin")).await;
    assert_eq!(sha(&m2.join("cut/big.bin")), sha(&cwd.join("big.bin")));
    assert_eq!(staged(&m2), Vec::<String>::new());
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_copy_stops_at_wait_s_and_leaves_nothing() {
    let root = temp_dir();
    let world = faulty_world(root.path(), "dev-e08-7-copy-wait", Fault::Delay(Duration::from_millis(600))).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    let size = 4 * MIB + 9;
    put(&cwd.join("big.bin"), &noise(size, 13));

    let asked = Instant::now();
    let mut args = copy("m1", "big.bin", "m2", "slow/big.bin");
    args["wait_s"] = json!(1);
    let text = refused(&world, &session, "copy", args, "TOOL_TIMEOUT").await;
    assert!(asked.elapsed() >= Duration::from_secs(1));
    let sent: usize = text
        .split_once("stopped after 0 files and ")
        .and_then(|(_, rest)| rest.split_once(" bytes"))
        .and_then(|(bytes, _)| bytes.parse().ok())
        .unwrap_or_else(|| panic!("no bytes sent in {text}"));
    assert!(sent % MIB == 0 && sent < size, "{sent} bytes: {text}");
    let m2 = world.home("m2");
    nothing_staged(m2).await;
    assert!(!m2.join("slow/big.bin").exists());
    world.close().await;
}

fn script<'a>(bash: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { bash }
}

fn field<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(key))
        .unwrap_or_else(|| panic!("missing {key:?} in {text}"))
}

fn body(text: &str) -> &str {
    text.split_once("\n\n").unwrap_or_else(|| panic!("no result body in {text}")).1
}

fn job_row(world: &World, id: &str) -> Option<(String, String, String)> {
    world
        .desk_db()
        .query_row(
            "SELECT client, session_id, state FROM background_jobs WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .expect("read background_jobs")
}

async fn wait_state(world: &World, id: &str, state: &str) -> (String, String, String) {
    let deadline = Instant::now() + WAIT;
    loop {
        let row = job_row(world, id);
        if let Some(found) = row.as_ref().filter(|row| row.2 == state) {
            return found.clone();
        }
        assert!(Instant::now() < deadline, "job {id} is not {state} on the Desk: {row:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_remote_run_runs_in_the_other_machines_dir_backgrounds_there_and_reports_offline() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-remote-run", &["m1", "m2"]).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let sub = world.home("m2").join("sub");
    fs::create_dir_all(&sub).expect("a directory on m2");

    let here = done(
        &world,
        &session,
        "run",
        json!({ "command": script("printf %s \"$PWD\"", "[Console]::Write((Get-Location).Path)"), "cwd": "sub", "host": "m2", "wait_s": 30 }),
    )
    .await;
    assert_eq!(field(&here, "status: "), "exited", "{here}");
    let ran_in = fs::canonicalize(body(&here).trim()).unwrap_or_else(|e| panic!("{here}: {e}"));
    assert_eq!(ran_in, fs::canonicalize(&sub).expect("canonical sub"));

    let command = script(
        "echo $$ > shell.pid; printf early; while [ ! -f speak ]; do sleep .01; done; printf middle; while [ ! -f go ]; do sleep .01; done",
        "[IO.File]::WriteAllText((Join-Path $PWD 'shell.pid'), [string]$PID); [Console]::Write('early'); while (!(Test-Path speak)) { Start-Sleep -Milliseconds 10 }; [Console]::Write('middle'); while (!(Test-Path go)) { Start-Sleep -Milliseconds 10 }",
    );
    let started = done(&world, &session, "run", json!({ "command": command, "cwd": "sub", "host": "m2", "wait_s": 1 })).await;
    assert_eq!(field(&started, "status: "), "running", "{started}");
    let id = field(&started, "job_id: ").to_string();
    assert!(world.root.join("state-m2").join("jobs").join(&id).is_dir(), "job {id} runs on m2");
    assert!(!world.root.join("state-m1").join("jobs").join(&id).exists(), "job {id} is not on m1");
    let (client, owner, _) = wait_state(&world, &id, "running").await;
    assert_eq!((client.as_str(), owner.as_str()), ("m2", session.as_str()));

    let pid_file = sub.join("shell.pid");
    let deadline = Instant::now() + WAIT;
    let pid: u32 = loop {
        if let Some(pid) = fs::read_to_string(&pid_file).ok().and_then(|text| text.trim().parse().ok()) {
            break pid;
        }
        assert!(Instant::now() < deadline, "no pid in {}", pid_file.display());
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(process_alive(pid), "the job's shell {pid} runs on m2");

    fs::write(sub.join("speak"), "").expect("write speak");
    let mut seen = String::new();
    let deadline = Instant::now() + WAIT;
    while !seen.contains("middle") {
        let tail = done(&world, &session, "job", json!({ "id": id, "host": "m2" })).await;
        assert_eq!(field(&tail, "status: "), "running", "{tail}");
        seen.push_str(body(&tail));
        assert!(Instant::now() < deadline, "job {id} shows no output: {seen:?}");
    }

    let killed = done(&world, &session, "job", json!({ "id": id, "host": "m2", "kill": true })).await;
    assert_eq!(field(&killed, "status: "), "killed", "{killed}");
    assert!(!process_alive(pid), "the job's shell {pid} survived the kill");
    wait_state(&world, &id, "killed").await;

    world.sever("m2").await;
    refused(&world, &session, "run", json!({ "command": "exit 0", "host": "m2" }), "CLIENT_OFFLINE").await;
    world.restore("m2").await;
    world.close().await;
}
