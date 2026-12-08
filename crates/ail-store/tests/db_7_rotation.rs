mod support;

use std::collections::BTreeMap;
use std::fs;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ail_store::{
    HotDb, LogBatch, LogKind, RotationTrigger, ShardScope, Store, StoreConfig, StoreError,
    TelemetryBatch, TranscriptBatch,
};
use ail_testkit::temp_dir;
use rusqlite::{Connection, ErrorCode};
use serde_yaml::Value;
use sha2::{Digest, Sha256};

use support::{
    Row, active_shard_path, archive_files, expected_text, open_shard_file, open_store, open_with,
    page_shards, point, rotation_case, rotation_case_ids, rows_batch, shard_contents, shard_rows,
    span,
};

const ROUND_ROWS: i64 = 20;
const BATCH_ROWS: i64 = 5;
const PAGE: i64 = 7;
const SLOW_BLOCKS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 500000000)
     SELECT count(*) FROM c, chat_blocks";
const INSERT_SPAN: &str = "INSERT INTO spans (session_id, seq, kind, precision, started_at_ms,
         duration_ms, ended_at_ms, outcome, is_postmortem)
      VALUES ('s_cold', 9999, 'tool_call', 'exact', 0, 0, 0, 'ok', 0)";

const COVERED: [&str; 5] = [
    "rotate-under-readers",
    "external-holder-blocks-seal",
    "slow-read-interrupted",
    "cold-shard-limit",
    "cold-shard-readonly",
];

fn concurrency_case(id: &str) -> Value {
    rotation_case("concurrency", id)
}

#[test]
fn db_7_contract_concurrency_cases_are_all_covered() {
    let mut ids = rotation_case_ids("concurrency");
    ids.sort();
    let mut covered: Vec<String> = COVERED.iter().map(|id| id.to_string()).collect();
    covered.sort();
    assert_eq!(
        ids, covered,
        "every concurrency case in rotation.yaml has a test below"
    );
}

#[derive(Default, Debug)]
struct Tally {
    busy: u64,
    access_denied: u64,
    sharing_violation: u64,
    missing: u64,
    duplicate: u64,
    reads: u64,
    rows: u64,
    notes: Vec<String>,
}

impl Tally {
    fn merge(&mut self, other: Tally) {
        self.busy += other.busy;
        self.access_denied += other.access_denied;
        self.sharing_violation += other.sharing_violation;
        self.missing += other.missing;
        self.duplicate += other.duplicate;
        self.reads += other.reads;
        self.rows += other.rows;
        self.notes.extend(other.notes);
    }

    fn record(&mut self, err: &StoreError) {
        let text = err.to_string();
        if text.contains("database is locked") || text.contains("database is busy") {
            self.busy += 1;
        } else if text.contains("os error 5") {
            self.access_denied += 1;
        } else if text.contains("os error 32") {
            self.sharing_violation += 1;
        } else {
            self.notes.push(text);
        }
    }

    fn check(&mut self, kind: LogKind, session: &str, rows: &[Row]) {
        self.reads += 1;
        self.rows += u64::try_from(rows.len()).expect("a row count");
        let mut previous = 0;
        for row in rows {
            if row.seq == previous {
                self.duplicate += 1;
                self.notes
                    .push(format!("{session} seq {} came back twice", row.seq));
            } else if row.seq != previous + 1 {
                self.missing += u64::try_from(row.seq - previous - 1).expect("a forward gap");
                self.notes.push(format!(
                    "{session} jumped from seq {previous} to {}",
                    row.seq
                ));
            }
            previous = row.seq;
            let want = expected_text(kind, session, row.seq);
            if row.text != want {
                self.notes
                    .push(format!("{session} seq {} reads {:?}", row.seq, row.text));
            }
        }
    }
}

async fn read_session(
    store: &Store,
    kind: LogKind,
    session: &str,
) -> Result<Vec<Row>, StoreError> {
    let mut rows: Vec<Row> = Vec::new();
    loop {
        let after = rows.last().map_or(0, |row| row.seq);
        let wanted = session.to_string();
        let page = store
            .read_log(kind, ShardScope::Session(wanted.clone()), move |shards| {
                page_shards(shards, kind, &wanted, after, PAGE)
            })
            .await?;
        let full = i64::try_from(page.len()).expect("page size") == PAGE;
        rows.extend(page);
        if !full {
            return Ok(rows);
        }
    }
}

async fn chase(store: Store, kind: LogKind, cursor: Arc<AtomicI64>, done: Arc<AtomicBool>) -> Tally {
    let mut tally = Tally::default();
    while !done.load(Ordering::SeqCst) {
        let round = cursor.load(Ordering::SeqCst);
        if round < 0 {
            tokio::task::yield_now().await;
            continue;
        }
        let session = format!("s_{round}");
        match read_session(&store, kind, &session).await {
            Ok(rows) => tally.check(kind, &session, &rows),
            Err(err) => tally.record(&err),
        }
    }
    tally
}

async fn write_rounds(
    store: Store,
    kind: LogKind,
    rounds: i64,
    cursor: Arc<AtomicI64>,
    done: Arc<AtomicBool>,
) {
    for round in 0..rounds {
        let session = format!("s_{round}");
        cursor.store(round, Ordering::SeqCst);
        for first in [1, 1 + BATCH_ROWS] {
            append(&store, kind, &session, first).await;
        }
        store
            .rotate(kind)
            .await
            .unwrap_or_else(|e| panic!("rotate {} in round {round}: {e}", kind.name()));
        for first in [1 + 2 * BATCH_ROWS, 1 + 3 * BATCH_ROWS] {
            append(&store, kind, &session, first).await;
        }
    }
    done.store(true, Ordering::SeqCst);
}

async fn append(store: &Store, kind: LogKind, session: &str, first: i64) {
    store
        .append(kind, rows_batch(kind, session, first..=first + BATCH_ROWS - 1))
        .await
        .unwrap_or_else(|e| panic!("append {session} rows from {first}: {e}"));
}

fn verify_every_row(dir: &Path, kind: LogKind, rounds: i64, tally: &mut Tally) {
    let mut seen: BTreeMap<(String, i64), usize> = BTreeMap::new();
    for shard in shard_rows(dir).iter().filter(|row| row.log == kind.name()) {
        let conn = open_shard_file(&dir.join(&shard.path));
        for row in shard_contents(&conn, kind) {
            assert_eq!(
                row.text,
                expected_text(kind, &row.session, row.seq),
                "content of {}/{} in {}",
                row.session,
                row.seq,
                shard.path
            );
            *seen.entry((row.session, row.seq)).or_default() += 1;
        }
    }
    for round in 0..rounds {
        let session = format!("s_{round}");
        for seq in 1..=ROUND_ROWS {
            match seen.remove(&(session.clone(), seq)) {
                None => tally.missing += 1,
                Some(1) => {}
                Some(count) => tally.duplicate += u64::try_from(count - 1).expect("a repeat count"),
            }
        }
    }
    assert!(seen.is_empty(), "the shards hold no stray rows: {seen:?}");
}

fn expect_zero(expect: &Value, key: &str, found: u64, notes: &[String]) {
    let wanted = expect[key].as_u64().unwrap_or_else(|| panic!("{key} in rotation.yaml"));
    assert_eq!(found, wanted, "{key} over the whole run; notes: {notes:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn db_7_rotate_under_readers() {
    let case = concurrency_case("rotate-under-readers");
    let setup = case["setup"].as_str().expect("the setup text");
    assert!(
        setup.contains("transcripts 6") && setup.contains("telemetry 4"),
        "the reader counts come from the contract: {setup}"
    );
    let readers = [(LogKind::Transcripts, 6), (LogKind::Telemetry, 4)];
    let root = temp_dir();
    let data = root.path().join("data");
    let mut config = StoreConfig::new(&data, "dev-db7-readers");
    config.read_timeout = Duration::from_secs(15);
    let store = open_with(config);

    let mut chasers = Vec::new();
    let mut writers = Vec::new();
    let mut plan = Vec::new();
    for (kind, count) in readers {
        let rounds = i64::try_from(
            case["rotations"][kind.name()]
                .as_u64()
                .unwrap_or_else(|| panic!("rotations for {} in rotation.yaml", kind.name())),
        )
        .expect("a rotation count");
        let cursor = Arc::new(AtomicI64::new(-1));
        let done = Arc::new(AtomicBool::new(false));
        for _ in 0..count {
            chasers.push(tokio::spawn(chase(
                store.clone(),
                kind,
                cursor.clone(),
                done.clone(),
            )));
        }
        writers.push(tokio::spawn(write_rounds(
            store.clone(),
            kind,
            rounds,
            cursor,
            done,
        )));
        plan.push((kind, rounds));
    }
    for writer in writers {
        writer.await.expect("the writer task");
    }
    let mut tally = Tally::default();
    for chaser in chasers {
        tally.merge(chaser.await.expect("a reader task"));
    }
    drop(store);
    for (kind, rounds) in &plan {
        verify_every_row(&data, *kind, *rounds, &mut tally);
    }

    let rotations: i64 = plan.iter().map(|(_, rounds)| rounds).sum();
    assert!(
        tally.reads >= u64::try_from(rotations).expect("a rotation count")
            && tally.rows >= u64::try_from(rotations * ROUND_ROWS).expect("a row count"),
        "the readers kept up with the {rotations} rotations: {} reads over {} rows",
        tally.reads,
        tally.rows
    );
    let expect = &case["expect"];
    expect_zero(expect, "busy_errors", tally.busy, &tally.notes);
    expect_zero(expect, "access_denied", tally.access_denied, &tally.notes);
    expect_zero(
        expect,
        "sharing_violation",
        tally.sharing_violation,
        &tally.notes,
    );
    expect_zero(expect, "missing_rows", tally.missing, &tally.notes);
    expect_zero(expect, "duplicate_rows", tally.duplicate, &tally.notes);
    assert!(tally.notes.is_empty(), "the readers saw: {:#?}", tally.notes);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_external_holder_blocks_seal() {
    let case = concurrency_case("external-holder-blocks-seal");
    let expect = &case["expect"];
    let root = temp_dir();
    let data = root.path().join("data");
    let store = open_store(&data, "dev-db7-holder");
    append(&store, LogKind::Transcripts, "s_1", 1).await;
    let active = active_shard_path(&data, "transcripts");

    let holder = Connection::open(&active).expect("open the shard outside the store");
    holder
        .busy_timeout(Duration::ZERO)
        .expect("drop the busy wait");
    holder.execute_batch("BEGIN").expect("start a read");
    let held: i64 = holder
        .query_row("SELECT count(*) FROM chat_blocks", [], |row| row.get(0))
        .expect("read inside the held transaction");
    assert_eq!(held, BATCH_ROWS, "the holder sees the appended rows");

    let blocked = store.rotate(LogKind::Transcripts).await;
    assert_eq!(
        expect["rotation_error"].as_bool(),
        Some(true),
        "the contract expects the rotation to fail"
    );
    let err = blocked.expect_err("sealing fails while another process holds the shard");
    assert_eq!(err.code(), "IO", "{err}");
    assert_eq!(
        expect["file_moved"].as_bool(),
        Some(false),
        "the contract expects the file to stay put"
    );
    assert!(active.exists(), "{} stayed put", active.display());
    assert!(
        archive_files(&data, "transcripts").is_empty(),
        "nothing reached the archive"
    );

    let rows = read_session(&store, LogKind::Transcripts, "s_1")
        .await
        .expect("read the blocked shard");
    assert_eq!(
        i64::try_from(rows.len()).expect("row count"),
        BATCH_ROWS,
        "the rows are intact: {rows:?}"
    );

    holder.close().expect("release the shard");
    let report = store
        .rotate(LogKind::Transcripts)
        .await
        .expect("the next rotation after the release");
    assert_eq!(report.resumed_seq, Some(1), "the pending seal finished");
    assert_eq!(report.sealed_seq, 2, "and the current shard sealed too");
    assert_eq!(
        expect["next_rotation_after_release"].as_str(),
        Some("ok"),
        "the contract expects the next rotation to succeed"
    );
    let rows = read_session(&store, LogKind::Transcripts, "s_1")
        .await
        .expect("read the archived shard");
    assert_eq!(
        i64::try_from(rows.len()).expect("row count"),
        BATCH_ROWS,
        "the rows survived the seal: {rows:?}"
    );
}

fn checkpoint_truncate(path: &Path) -> Option<(i64, i64, i64)> {
    let conn = Connection::open(path).expect("open the shard for a checkpoint");
    conn.busy_timeout(Duration::ZERO)
        .expect("drop the busy wait");
    let result = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    });
    match result {
        Ok((0, log, checkpointed)) => Some((0, log, checkpointed)),
        Ok(_) => None,
        Err(rusqlite::Error::SqliteFailure(err, _)) if err.code == ErrorCode::DatabaseBusy => None,
        Err(err) => panic!("checkpoint {}: {err}", path.display()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_slow_read_interrupted() {
    let case = concurrency_case("slow-read-interrupted");
    let expect = &case["expect"];
    let timeout = Duration::from_millis(300);
    let root = temp_dir();
    let data = root.path().join("data");
    let mut config = StoreConfig::new(&data, "dev-db7-slow");
    config.read_timeout = timeout;
    config.read_pool_size = 1;
    let store = open_with(config);
    append(&store, LogKind::Transcripts, "s_1", 1).await;
    let active = active_shard_path(&data, "transcripts");

    let reader = {
        let store = store.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let err = store
                .read_log(
                    LogKind::Transcripts,
                    ShardScope::Session("s_1".to_string()),
                    |shards| -> Result<i64, StoreError> {
                        Ok(shards[0].conn.query_row(SLOW_BLOCKS, [], |row| row.get(0))?)
                    },
                )
                .await
                .expect_err("the slow read is interrupted");
            (err, started.elapsed())
        })
    };

    let disturber = {
        let store = store.clone();
        let active = active.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            append(&store, LogKind::Transcripts, "s_1", 1 + BATCH_ROWS).await;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let active = active.clone();
                if let Some(result) =
                    tokio::task::spawn_blocking(move || checkpoint_truncate(&active))
                        .await
                        .expect("the checkpoint task")
                {
                    return result;
                }
                assert!(
                    Instant::now() < deadline,
                    "the interrupted read released the shard"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
    };

    let (err, elapsed) = reader.await.expect("the slow read task");
    assert_eq!(
        err.code(),
        expect["read_error"].as_str().expect("read_error"),
        "{err}"
    );
    let slack = expect["interrupted_within_ms_over_timeout"]
        .as_u64()
        .expect("interrupted_within_ms_over_timeout");
    assert!(
        elapsed <= timeout + Duration::from_millis(slack),
        "the read gave up after {elapsed:?}, within {timeout:?} plus {slack} ms"
    );
    let (busy, log, checkpointed) = disturber.await.expect("the checkpoint task");
    assert_eq!(
        i64::try_from(expect["checkpoint_busy"].as_u64().expect("checkpoint_busy"))
            .expect("checkpoint_busy"),
        busy,
        "the checkpoint was not blocked"
    );
    assert_eq!(log, checkpointed, "the whole WAL was checkpointed");

    assert_eq!(
        expect["connection_reusable"].as_bool(),
        Some(true),
        "the contract expects the connection to be reusable"
    );
    let rows = read_session(&store, LogKind::Transcripts, "s_1")
        .await
        .expect("the pooled connection serves the next read");
    assert_eq!(
        i64::try_from(rows.len()).expect("row count"),
        2 * BATCH_ROWS,
        "both batches read back"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_cold_shard_limit() {
    let case = concurrency_case("cold-shard-limit");
    let expect = &case["expect"];
    let matched_count = usize::try_from(expect["matched_count"].as_u64().expect("matched_count"))
        .expect("matched_count");
    let root = temp_dir();
    let data = root.path().join("data");
    let store = open_store(&data, "dev-db7-cold-limit");
    for round in 0..matched_count {
        append(
            &store,
            LogKind::Telemetry,
            "s_x",
            1 + i64::try_from(round).expect("round") * BATCH_ROWS,
        )
        .await;
        store.rotate(LogKind::Telemetry).await.expect("rotate");
    }
    let archive = data.join("archive");
    let hidden = data.join("archive-moved-away");
    fs::rename(&archive, &hidden).unwrap_or_else(|e| panic!("move the archive aside: {e}"));

    let opened = Arc::new(AtomicBool::new(false));
    let flag = opened.clone();
    let err = store
        .read_log(
            LogKind::Telemetry,
            ShardScope::Session("s_x".to_string()),
            move |_| -> Result<(), StoreError> {
                flag.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await
        .expect_err("too many cold shards for one query");
    assert_eq!(
        err.code(),
        expect["error"].as_str().expect("error"),
        "{err}"
    );
    let StoreError::ShardLimitExceeded { limit, matched, .. } = &err else {
        panic!("{err} names the matched shards");
    };
    assert_eq!(matched.len(), matched_count, "{err}");
    assert_eq!(*limit, StoreConfig::new(&data, "x").cold_shard_limit, "{err}");
    assert_eq!(
        expect["shards_opened"].as_u64(),
        Some(0),
        "the contract expects no shard to be opened"
    );
    assert!(
        !opened.load(Ordering::SeqCst),
        "the query never reached the shards"
    );
    fs::rename(&hidden, &archive).unwrap_or_else(|e| panic!("put the archive back: {e}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_cold_shard_is_read_only_while_another_log_archives() {
    let case = concurrency_case("cold-shard-readonly");
    let expect = &case["expect"];
    let root = temp_dir();
    let data = root.path().join("data");
    let mut config = StoreConfig::new(&data, "dev-db7-cold-readonly");
    config.read_timeout = Duration::from_secs(60);
    let store = open_with(config);
    append(&store, LogKind::Telemetry, "s_cold", 1).await;
    store.rotate(LogKind::Telemetry).await.expect("rotate");
    append(&store, LogKind::Transcripts, "s_1", 1).await;

    let (reached, inside) = mpsc::channel::<()>();
    let (release, resume) = mpsc::channel::<()>();
    let archiving = {
        let store = store.clone();
        tokio::spawn(async move {
            tokio::task::spawn_blocking(move || inside.recv())
                .await
                .expect("the handshake task")
                .expect("the cold read reached the shard");
            let report = store.rotate(LogKind::Transcripts).await;
            release.send(()).expect("let the cold read finish");
            report
        })
    };

    let code = store
        .read_log(
            LogKind::Telemetry,
            ShardScope::Session("s_cold".to_string()),
            move |shards| -> Result<i32, StoreError> {
                let cold = shards
                    .iter()
                    .find(|shard| shard.seq == 1)
                    .expect("the sealed shard is open");
                reached.send(()).expect("announce the cold read");
                resume.recv().expect("wait for the other log to archive");
                let mut insert = cold.conn.prepare(INSERT_SPAN)?;
                let err = insert
                    .execute([])
                    .expect_err("a cold shard rejects every write");
                let rusqlite::Error::SqliteFailure(failure, _) = err else {
                    panic!("{err} is not a SQLite failure");
                };
                Ok(failure.extended_code & 0xff)
            },
        )
        .await
        .expect("read the cold shard");
    assert_eq!(
        i64::from(code),
        i64::try_from(
            expect["write_error_sqlite_code"]
                .as_u64()
                .expect("write_error_sqlite_code")
        )
        .expect("write_error_sqlite_code"),
        "the cold shard answers with SQLITE_READONLY"
    );
    let report = archiving
        .await
        .expect("the archiving task")
        .expect("archiving one log while a cold shard of the other is open");
    assert_eq!(report.sealed_seq, 1, "the transcripts shard sealed");
    assert_eq!(
        expect["archive_concurrently"].as_str(),
        Some("ok"),
        "the contract expects concurrent archiving to succeed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_high_water_marks_flush_on_rotation_and_reconcile_on_open() {
    let root = temp_dir();
    let data = root.path().join("data");
    let store = open_store(&data, "dev-db7-hwm");
    store
        .write(HotDb::Desk, |tx| -> Result<(), StoreError> {
            tx.execute_batch(
                "INSERT INTO clients VALUES ('pc', 'fp-pc', 1, 'online', 'windows', 'x86_64', '0.1.0', '{}', 0, 0);
                 INSERT INTO sessions (id, owner, role, permissions, harness, model, client,
                     machine_set, interactive, cwd, status, schedulable, process_alive, created_at)
                   VALUES ('s_1', 'user', 'assistant', '[]', 'claude', 'opus', 'pc', '[]', 1,
                     '/u', 'ready', 0, 1, 0);",
            )?;
            Ok(())
        })
        .await
        .expect("register a session");

    append(&store, LogKind::Transcripts, "s_1", 1).await;
    append(&store, LogKind::Telemetry, "s_1", 1).await;
    for kind in [LogKind::Transcripts, LogKind::Telemetry] {
        let report = store.rotate(kind).await.expect("rotate");
        assert_eq!(
            report.sessions_flushed, 1,
            "{} flushed one session", kind.name()
        );
    }
    assert_eq!(high_water(&store).await, (BATCH_ROWS, BATCH_ROWS));

    append(&store, LogKind::Transcripts, "s_1", 1 + BATCH_ROWS).await;
    store
        .write(HotDb::Desk, |tx| -> Result<(), StoreError> {
            tx.execute_batch("UPDATE sessions SET block_seq_hwm = 3 WHERE id = 's_1'")?;
            Ok(())
        })
        .await
        .expect("push the recorded mark back");
    drop(store);

    let store = open_store(&data, "dev-db7-hwm");
    assert_eq!(
        high_water(&store).await,
        (2 * BATCH_ROWS, BATCH_ROWS),
        "the mark is the larger of the record and the active shard"
    );
}

async fn high_water(store: &Store) -> (i64, i64) {
    store
        .read(HotDb::Desk, |conn| -> Result<(i64, i64), StoreError> {
            Ok(conn.query_row(
                "SELECT block_seq_hwm, span_seq_hwm FROM sessions WHERE id = 's_1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .await
        .expect("read the high-water marks")
}

fn bulky(session: &str, seq: i64, bytes: usize) -> LogBatch {
    let mut data = Vec::with_capacity(bytes);
    let mut digest = Sha256::digest(seq.to_le_bytes());
    while data.len() < bytes {
        data.extend_from_slice(&digest);
        digest = Sha256::digest(digest);
    }
    let mut block = support::block(session, seq, "t_1");
    block.content = data;
    LogBatch::Transcripts(TranscriptBatch {
        chat_blocks: vec![block],
        ..TranscriptBatch::default()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_rotate_due_follows_the_size_and_age_thresholds() {
    let defaults = StoreConfig::new("d", "dev");
    assert_eq!(defaults.rotate_bytes, 512 * 1024 * 1024);
    assert_eq!(defaults.rotate_age, Duration::from_secs(30 * 24 * 60 * 60));
    assert_eq!(defaults.cold_shard_limit, 8);

    let root = temp_dir();
    let data = root.path().join("data");
    let mut config = StoreConfig::new(&data, "dev-db7-size");
    config.rotate_bytes = 512 * 1024;
    let store = open_with(config);
    assert!(
        store
            .rotate_due(LogKind::Transcripts)
            .await
            .expect("check the size threshold")
            .is_none(),
        "a fresh shard is under the size threshold"
    );
    for seq in 1..=48 {
        store
            .append(LogKind::Transcripts, bulky("s_1", seq, 16 * 1024))
            .await
            .expect("append a bulky block");
    }
    let report = store
        .rotate_due(LogKind::Transcripts)
        .await
        .expect("check the size threshold")
        .expect("the shard passed the size threshold");
    assert_eq!(report.trigger, RotationTrigger::Size);
    assert_eq!(report.sealed_seq, 1);
    assert!(
        store
            .rotate_due(LogKind::Transcripts)
            .await
            .expect("check the size threshold")
            .is_none(),
        "the new shard starts under the threshold again"
    );

    let aged = temp_dir();
    let data = aged.path().join("data");
    let mut config = StoreConfig::new(&data, "dev-db7-age");
    config.rotate_age = Duration::from_secs(7 * 24 * 60 * 60);
    let store = open_with(config);
    let day_ms = 24 * 60 * 60 * 1000;
    store
        .append(
            LogKind::Telemetry,
            LogBatch::Telemetry(TelemetryBatch {
                spans: Vec::new(),
                points: vec![point(0, None)],
            }),
        )
        .await
        .expect("append the first point");
    assert!(
        store
            .rotate_due(LogKind::Telemetry)
            .await
            .expect("check the age threshold")
            .is_none(),
        "a single point spans no time"
    );
    store
        .append(
            LogKind::Telemetry,
            LogBatch::Telemetry(TelemetryBatch {
                spans: Vec::new(),
                points: vec![point(8 * day_ms, None)],
            }),
        )
        .await
        .expect("append a much later point");
    let report = store
        .rotate_due(LogKind::Telemetry)
        .await
        .expect("check the age threshold")
        .expect("the shard passed the age threshold");
    assert_eq!(report.trigger, RotationTrigger::Age);
    assert_eq!(report.sealed_seq, 1);
}

fn spans(session: &str, goal: &str, seqs: RangeInclusive<i64>) -> LogBatch {
    LogBatch::Telemetry(TelemetryBatch {
        spans: seqs.map(|seq| span(session, seq, Some(goal))).collect(),
        points: Vec::new(),
    })
}

async fn matching_shards(store: &Store, kind: LogKind, scope: ShardScope) -> Vec<i64> {
    store
        .read_log(kind, scope, |shards| -> Result<Vec<i64>, StoreError> {
            Ok(shards.iter().map(|shard| shard.seq).collect())
        })
        .await
        .expect("list the shards a scope opens")
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_read_log_prunes_cold_shards_by_session_goal_and_window() {
    let root = temp_dir();
    let data = root.path().join("data");
    let store = open_store(&data, "dev-db7-prune");
    store
        .append(LogKind::Telemetry, spans("s_1", "g_1", 1..=5))
        .await
        .expect("append the first shard");
    store.rotate(LogKind::Telemetry).await.expect("rotate");
    store
        .append(LogKind::Telemetry, spans("s_2", "g_2", 11..=15))
        .await
        .expect("append the second shard");
    store.rotate(LogKind::Telemetry).await.expect("rotate");
    store
        .append(LogKind::Telemetry, spans("s_3", "g_3", 21..=25))
        .await
        .expect("append the active shard");

    assert_eq!(
        matching_shards(&store, LogKind::Telemetry, ShardScope::Session("s_1".into())).await,
        vec![1, 3],
        "a session opens its own cold shard and the active one"
    );
    assert_eq!(
        matching_shards(&store, LogKind::Telemetry, ShardScope::Goal("g_2".into())).await,
        vec![2, 3],
        "a goal opens its own cold shard and the active one"
    );
    assert_eq!(
        matching_shards(
            &store,
            LogKind::Telemetry,
            ShardScope::Window {
                from_ms: 10_000,
                to_ms: 16_000,
            },
        )
        .await,
        vec![2, 3],
        "a window opens the cold shards it overlaps"
    );
    let err = store
        .read_log(
            LogKind::Transcripts,
            ShardScope::Goal("g_1".into()),
            |_| -> Result<(), StoreError> { Ok(()) },
        )
        .await
        .expect_err("transcripts are not indexed by goal");
    assert_eq!(err.code(), "INVALID_ARGUMENT", "{err}");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn db_7_windows_data_directories_are_not_content_indexed() {
    use std::os::windows::fs::MetadataExt;

    const NOT_CONTENT_INDEXED: u32 = 0x2000;

    let root = temp_dir();
    let data = root.path().join("data");
    let store = open_store(&data, "dev-db7-attrs");
    append(&store, LogKind::Transcripts, "s_1", 1).await;
    store.rotate(LogKind::Transcripts).await.expect("rotate");
    for dir in [data.clone(), data.join("archive")] {
        let attributes = fs::metadata(&dir)
            .unwrap_or_else(|e| panic!("stat {}: {e}", dir.display()))
            .file_attributes();
        assert_eq!(
            attributes & NOT_CONTENT_INDEXED,
            NOT_CONTENT_INDEXED,
            "{} is excluded from content indexing",
            dir.display()
        );
    }
}
