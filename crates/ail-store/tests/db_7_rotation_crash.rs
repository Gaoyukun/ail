mod support;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ail_store::{LogBatch, LogKind, ShardScope, Store, StoreConfig, StoreError};
use ail_testkit::{contract_yaml, event_record, run_with_timeout, temp_dir};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use serde_yaml::Value;
use sha2::{Digest, Sha256};
use tracing::{Event, Subscriber};
use tracing_subscriber::Registry;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

use support::{
    archive_files, assert_archived_file, expected_text, open_shard_file, rotation_case,
    rotation_case_ids, rows_batch, shard_contents, shard_rows,
};

const CHILD_ENV: &str = "AIL_DB7_CRASH_CHILD";
const MARK: &str = "AIL-DB7";
const INSTANCE: &str = "dev-db7-crash";
const CHILD_WAIT: Duration = Duration::from_secs(120);
const SESSIONS: [&str; 2] = ["s_a", "s_b"];
const BATCHES: i64 = 3;
const BATCH_ROWS: i64 = 4;
const AFTER_SESSION: &str = "s_after";
const AFTER_ROWS: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Mode {
    Crash,
    Recover,
}

#[derive(Serialize, Deserialize)]
struct ChildArgs {
    mode: Mode,
    dir: PathBuf,
    kind: String,
    freeze: Option<String>,
}

enum Setup {
    None,
    RemoveSealing,
    CopySealingIntoArchive,
}

struct Plan {
    kills: &'static [(Mode, &'static str)],
    setup: Setup,
}

fn plan(id: &str) -> Plan {
    let kills: &'static [(Mode, &'static str)] = match id {
        "after-step1" => &[(Mode::Crash, "next_created")],
        "after-step2" | "both-paths-missing" | "both-paths-present" => {
            &[(Mode::Crash, "switched")]
        }
        "step4-after-checkpoint" => &[(Mode::Crash, "checkpointed")],
        "step4-after-delete-mode" => &[(Mode::Crash, "delete_mode")],
        "step4-after-close" => &[(Mode::Crash, "closed")],
        "step4-after-rename" => &[(Mode::Crash, "renamed")],
        "step4-after-readonly" => &[(Mode::Crash, "readonly")],
        "double-crash" => &[(Mode::Crash, "switched"), (Mode::Recover, "renamed")],
        other => panic!("rotation.yaml case {other} has no kill plan in this test"),
    };
    let setup = match id {
        "both-paths-missing" => Setup::RemoveSealing,
        "both-paths-present" => Setup::CopySealingIntoArchive,
        _ => Setup::None,
    };
    Plan { kills, setup }
}

const COVERED: [&str; 10] = [
    "after-step1",
    "after-step2",
    "step4-after-checkpoint",
    "step4-after-delete-mode",
    "step4-after-close",
    "step4-after-rename",
    "step4-after-readonly",
    "double-crash",
    "both-paths-missing",
    "both-paths-present",
];

fn kind_named(name: &str) -> LogKind {
    match name {
        "transcripts" => LogKind::Transcripts,
        "telemetry" => LogKind::Telemetry,
        other => panic!("unknown log kind {other}"),
    }
}

fn baseline(kind: LogKind) -> Vec<LogBatch> {
    let mut batches = Vec::new();
    for batch in 0..BATCHES {
        for session in SESSIONS {
            let first = batch * BATCH_ROWS + 1;
            batches.push(rows_batch(kind, session, first..=first + BATCH_ROWS - 1));
        }
    }
    batches
}

fn expected_rows() -> Vec<(String, i64)> {
    let mut rows: Vec<(String, i64)> = SESSIONS
        .iter()
        .flat_map(|session| (1..=BATCHES * BATCH_ROWS).map(|seq| (session.to_string(), seq)))
        .collect();
    rows.extend((1..=AFTER_ROWS).map(|seq| (AFTER_SESSION.to_string(), seq)));
    rows.sort();
    rows
}

fn count_sql(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Transcripts => "SELECT count(*) FROM chat_blocks WHERE session_id = ?1",
        LogKind::Telemetry => "SELECT count(*) FROM spans WHERE session_id = ?1",
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{MARK} {line}").expect("write to stdout");
    out.flush().expect("flush stdout");
}

fn marked(line: &str) -> Option<&str> {
    line.find(MARK).map(|at| line[at + MARK.len()..].trim())
}

struct ChildLayer {
    freeze: Option<String>,
}

impl<S: Subscriber> Layer<S> for ChildLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let record = event_record(event);
        if record.get("event").and_then(Json::as_str) == Some("store.rotation_step") {
            let step = record.get("step").and_then(Json::as_str);
            if let (Some(step), Some(freeze)) = (step, self.freeze.as_deref())
                && step == freeze
            {
                say(&format!("FROZEN {step}"));
                loop {
                    thread::park();
                }
            }
            return;
        }
        let level = record.get("level").and_then(Json::as_str);
        if matches!(level, Some("info" | "warn" | "error")) {
            say(&format!("EVENT {}", Json::Object(record)));
        }
    }
}

#[test]
fn db_7_crash_child() {
    let Ok(raw) = std::env::var(CHILD_ENV) else {
        return;
    };
    let args: ChildArgs = serde_json::from_str(&raw).expect("child arguments");
    let layer = ChildLayer {
        freeze: args.freeze.clone(),
    };
    tracing::subscriber::set_global_default(Registry::default().with(layer))
        .expect("install the child subscriber");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build the child runtime");
    runtime.block_on(async move {
        match args.mode {
            Mode::Crash => crash(&args).await,
            Mode::Recover => recover(&args).await,
        }
    });
}

async fn crash(args: &ChildArgs) {
    let kind = kind_named(&args.kind);
    let store = Store::open(StoreConfig::new(&args.dir, INSTANCE))
        .expect("open the store before the crash");
    for batch in baseline(kind) {
        store
            .append(kind, batch)
            .await
            .expect("append a baseline batch");
    }
    say("BASELINE");
    let outcome = store.rotate(kind).await;
    say(&format!("UNFROZEN {outcome:?}"));
}

async fn recover(args: &ChildArgs) {
    let kind = kind_named(&args.kind);
    let store = match Store::open(StoreConfig::new(&args.dir, INSTANCE)) {
        Ok(store) => store,
        Err(err) => {
            say(&format!("OPEN-FAILED {}", err.code()));
            return;
        }
    };
    store
        .append(kind, rows_batch(kind, AFTER_SESSION, 1..=AFTER_ROWS))
        .await
        .expect("append to the new active shard");
    let read = store
        .read_log(
            kind,
            ShardScope::Session(AFTER_SESSION.to_string()),
            move |shards| -> Result<i64, StoreError> {
                let mut total = 0;
                for shard in shards {
                    total += shard
                        .conn
                        .query_row(count_sql(kind), [AFTER_SESSION], |row| row.get::<_, i64>(0))?;
                }
                Ok(total)
            },
        )
        .await
        .expect("read the new batch back");
    assert_eq!(read, AFTER_ROWS, "the batch appended after recovery reads back");
    say("RECOVERED");
}

fn child_command(args: &ChildArgs) -> Command {
    let exe = std::env::current_exe().expect("locate the test binary");
    let mut command = Command::new(exe);
    command
        .args(["db_7_crash_child", "--exact", "--nocapture", "--test-threads=1", "-q"])
        .env(CHILD_ENV, serde_json::to_string(args).expect("encode child arguments"));
    command
}

fn kill_at(dir: &Path, kind: LogKind, mode: Mode, step: &str, ctx: &str) {
    let args = ChildArgs {
        mode,
        dir: dir.to_path_buf(),
        kind: kind.name().to_string(),
        freeze: Some(step.to_string()),
    };
    let mut child = child_command(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{ctx}: spawn the child: {e}"));
    let stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (lines, received) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let errors = thread::spawn(move || {
        let mut text = String::new();
        stderr.read_to_string(&mut text).map(|_| text)
    });
    let frozen = format!("FROZEN {step}");
    let deadline = Instant::now() + CHILD_WAIT;
    let mut seen = Vec::new();
    loop {
        match received.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                let hit = marked(&line) == Some(frozen.as_str());
                seen.push(line);
                if hit {
                    break;
                }
            }
            Err(err) => {
                child.kill().expect("kill the child that did not freeze");
                child.wait().expect("reap the child that did not freeze");
                reader.join().expect("stdout reader");
                let stderr = errors.join().expect("stderr reader");
                panic!(
                    "{ctx}: the {mode:?} child never froze at {step} ({err}); stdout: {seen:#?}; stderr: {stderr:?}"
                );
            }
        }
    }
    child.kill().expect("kill the frozen child");
    child.wait().expect("reap the killed child");
    reader.join().expect("stdout reader");
    errors
        .join()
        .expect("stderr reader")
        .expect("read child stderr");
}

fn prepare(dir: &Path, kind: LogKind, setup: &Setup) {
    let file = format!("{}-000001.db", kind.name());
    let active = dir.join(&file);
    match setup {
        Setup::None => {}
        Setup::RemoveSealing => {
            for suffix in ["", "-wal", "-shm"] {
                let path = PathBuf::from(format!("{}{suffix}", active.display()));
                if path.exists() {
                    fs::remove_file(&path)
                        .unwrap_or_else(|e| panic!("remove {}: {e}", path.display()));
                }
            }
        }
        Setup::CopySealingIntoArchive => {
            let target = dir.join("archive").join(&file);
            fs::copy(&active, &target).unwrap_or_else(|e| {
                panic!("copy {} to {}: {e}", active.display(), target.display())
            });
        }
    }
}

fn run_case(id: &str) {
    let doc = contract_yaml("storage/rotation.yaml");
    let iterations = doc["iterations"]
        .as_u64()
        .expect("rotation.yaml iterations") as usize;
    let always = doc["always"].as_sequence().expect("rotation.yaml always");
    assert_eq!(
        always.len(),
        4,
        "this test checks the four always assertions of rotation.yaml: {always:?}"
    );
    let case = rotation_case("cases", id);
    let plan = plan(id);
    for iteration in 0..iterations {
        let kind = if iteration % 2 == 0 {
            LogKind::Transcripts
        } else {
            LogKind::Telemetry
        };
        let ctx = format!("case {id} iteration {iteration} ({})", kind.name());
        run_iteration(&case["expect"], &plan, kind, &ctx);
    }
}

fn run_iteration(expect: &Value, plan: &Plan, kind: LogKind, ctx: &str) {
    let root = temp_dir();
    let dir = root.path().join("data");
    for (mode, step) in plan.kills {
        kill_at(&dir, kind, *mode, step, ctx);
    }
    prepare(&dir, kind, &plan.setup);
    let args = ChildArgs {
        mode: Mode::Recover,
        dir: dir.clone(),
        kind: kind.name().to_string(),
        freeze: None,
    };
    let finished = run_with_timeout(&mut child_command(&args), CHILD_WAIT);
    let lines: Vec<&str> = finished.stdout.lines().filter_map(marked).collect();
    let dump = || format!("stdout: {}\nstderr: {}", finished.stdout, finished.stderr);
    match expect["startup"].as_str() {
        Some("ok") => {
            assert!(
                lines.contains(&"RECOVERED"),
                "{ctx}: the recovery process appends and reads back\n{}",
                dump()
            );
            verify(&dir, kind, expect, &lines, ctx);
        }
        Some("fail") => {
            let code = expect["code"].as_str().expect("failing case names its code");
            let wanted = format!("OPEN-FAILED {code}");
            assert!(
                lines.contains(&wanted.as_str()),
                "{ctx}: startup fails with {code}\n{}",
                dump()
            );
        }
        other => panic!("{ctx}: unknown startup expectation {other:?}"),
    }
}

fn events(lines: &[&str], name: &str) -> Vec<Json> {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix("EVENT "))
        .map(|json| serde_json::from_str::<Json>(json).expect("event JSON"))
        .filter(|event| event["event"].as_str() == Some(name))
        .collect()
}

fn verify(dir: &Path, kind: LogKind, expect: &Value, lines: &[&str], ctx: &str) {
    let shards = shard_rows(dir);
    for log in ["transcripts", "telemetry"] {
        let active = shards
            .iter()
            .filter(|row| row.log == log && row.state == "active")
            .count();
        assert_eq!(active, 1, "{ctx}: exactly one active {log} shard: {shards:?}");
    }
    let mine: Vec<_> = shards.iter().filter(|row| row.log == kind.name()).collect();
    assert!(
        mine.iter().all(|row| row.state != "sealing"),
        "{ctx}: nothing is left sealing: {mine:?}"
    );
    let sealed = mine.iter().filter(|row| row.state == "sealed").count();
    if let Some(added) = expect["sealed_added"].as_u64() {
        assert_eq!(sealed as u64, added, "{ctx}: sealed shards: {mine:?}");
    }
    if let Some(active) = expect["active_seq"].as_str() {
        assert_eq!(active, "old", "{ctx}: only active_seq: old is understood");
        let seq = mine
            .iter()
            .find(|row| row.state == "active")
            .map(|row| row.seq);
        assert_eq!(seq, Some(1), "{ctx}: the pre-rotation shard stays active");
    }
    if expect["orphan_removed"].as_bool() == Some(true) {
        for suffix in ["", "-wal", "-shm"] {
            let orphan = dir.join(format!("{}-000002.db{suffix}", kind.name()));
            assert!(!orphan.exists(), "{ctx}: {} was removed", orphan.display());
        }
    }
    if let Some(branch) = expect["resumed_branch"].as_str() {
        let resumed: Vec<Json> = events(lines, "store.sealing_resumed")
            .into_iter()
            .filter(|event| event["log_kind"].as_str() == Some(kind.name()))
            .collect();
        assert_eq!(resumed.len(), 1, "{ctx}: one resumed seal: {resumed:?}");
        assert_eq!(resumed[0]["branch"].as_str(), Some(branch), "{ctx}");
    }

    let archived = archive_files(dir, kind.name());
    assert_eq!(archived.len(), sealed, "{ctx}: archive holds the sealed shards");
    for path in &archived {
        assert_archived_file(path);
    }

    let mut seen: BTreeMap<(String, i64), usize> = BTreeMap::new();
    for shard in &mine {
        let conn = open_shard_file(&dir.join(&shard.path));
        for row in shard_contents(&conn, kind) {
            assert_eq!(
                row.text,
                expected_text(kind, &row.session, row.seq),
                "{ctx}: content of {}/{}",
                row.session,
                row.seq
            );
            if kind == LogKind::Transcripts {
                assert_eq!(row.codec, "raw", "{ctx}: small blocks are stored raw");
                let digest: String = Sha256::digest(row.text.as_bytes())
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                assert_eq!(digest, row.hash, "{ctx}: content hash of {}", row.session);
            }
            *seen.entry((row.session, row.seq)).or_default() += 1;
        }
    }
    let duplicated: Vec<_> = seen.iter().filter(|(_, count)| **count != 1).collect();
    assert!(duplicated.is_empty(), "{ctx}: rows seen more than once: {duplicated:?}");
    let found: Vec<(String, i64)> = seen.into_keys().collect();
    assert_eq!(found, expected_rows(), "{ctx}: every committed row is present once");
}

#[test]
fn db_7_contract_rotation_cases_are_all_covered() {
    let mut ids = rotation_case_ids("cases");
    ids.sort();
    let mut covered: Vec<String> = COVERED.iter().map(|id| id.to_string()).collect();
    covered.sort();
    assert_eq!(ids, covered, "every crash case in rotation.yaml has a test below");
}

#[test]
fn db_7_crash_after_step1() {
    run_case("after-step1");
}

#[test]
fn db_7_crash_after_step2() {
    run_case("after-step2");
}

#[test]
fn db_7_crash_step4_after_checkpoint() {
    run_case("step4-after-checkpoint");
}

#[test]
fn db_7_crash_step4_after_delete_mode() {
    run_case("step4-after-delete-mode");
}

#[test]
fn db_7_crash_step4_after_close() {
    run_case("step4-after-close");
}

#[test]
fn db_7_crash_step4_after_rename() {
    run_case("step4-after-rename");
}

#[test]
fn db_7_crash_step4_after_readonly() {
    run_case("step4-after-readonly");
}

#[test]
fn db_7_crash_double_crash() {
    run_case("double-crash");
}

#[test]
fn db_7_crash_both_paths_missing() {
    run_case("both-paths-missing");
}

#[test]
fn db_7_crash_both_paths_present() {
    run_case("both-paths-present");
}
