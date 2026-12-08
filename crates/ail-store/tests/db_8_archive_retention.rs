mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ail_engine::Clock;
use ail_store::{
    ChatBlockRow, ExpiryReport, LogBatch, LogKind, ShardScope, SpanRow, Store, StoreConfig,
    StoreError, TelemetryBatch, TranscriptBatch,
};
use ail_testkit::{LogCapture, ManualClock, assert_event_contract, capture, temp_dir};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use support::{active_shard_path, archive_files, block, open_shard_file, open_store, open_with, span};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const RETENTION_DAYS: u64 = 10;
const KINDS: [LogKind; 2] = [LogKind::Transcripts, LogKind::Telemetry];
const GOAL: &str = "g_1";
const EVERYTHING: ShardScope = ShardScope::Window {
    from_ms: 0,
    to_ms: i64::MAX,
};

type ManifestRow = (i64, String, Option<i64>, Option<i64>, Option<i64>, Option<i64>);

fn wall_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after the epoch");
    i64::try_from(since.as_millis()).expect("milliseconds fit in i64")
}

fn retained(data: &Path, instance: &str, cold_shard_limit: usize) -> Store {
    open_with(StoreConfig {
        archive_retention: Some(Duration::from_secs(RETENTION_DAYS * 24 * 60 * 60)),
        cold_shard_limit,
        ..StoreConfig::new(data, instance)
    })
}

fn rows(kind: LogKind, session: &str, at: i64) -> LogBatch {
    match kind {
        LogKind::Transcripts => LogBatch::Transcripts(TranscriptBatch {
            chat_blocks: (1..=3)
                .map(|seq| ChatBlockRow {
                    at: at + seq,
                    ..block(session, seq, "t_1")
                })
                .collect(),
            ..TranscriptBatch::default()
        }),
        LogKind::Telemetry => LogBatch::Telemetry(TelemetryBatch {
            spans: (1..=3)
                .map(|seq| SpanRow {
                    started_at_ms: at + seq,
                    ended_at_ms: at + seq + 5,
                    ..span(session, seq, Some(GOAL))
                })
                .collect(),
            points: Vec::new(),
        }),
    }
}

async fn append(store: &Store, kind: LogKind, session: &str, at: i64) {
    store
        .append(kind, rows(kind, session, at))
        .await
        .unwrap_or_else(|e| panic!("append {session} to {}: {e}", kind.name()));
}

async fn rotate(store: &Store, kind: LogKind) {
    store
        .rotate(kind)
        .await
        .unwrap_or_else(|e| panic!("rotate {}: {e}", kind.name()));
}

async fn seal_old_empty_and_new(store: &Store, kind: LogKind, t0: i64) {
    append(store, kind, "s_old", t0 - 30 * DAY_MS).await;
    rotate(store, kind).await;
    rotate(store, kind).await;
    append(store, kind, "s_new", t0 - DAY_MS).await;
    rotate(store, kind).await;
}

fn hold(path: &Path, kind: LogKind) -> Connection {
    let holder = Connection::open(path).expect("open the active shard outside the store");
    holder
        .busy_timeout(Duration::ZERO)
        .expect("drop the busy wait");
    holder.execute_batch("BEGIN").expect("start a read");
    let table = match kind {
        LogKind::Transcripts => "chat_blocks",
        LogKind::Telemetry => "spans",
    };
    let held: i64 = holder
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))
        .expect("read inside the held transaction");
    assert_eq!(held, 3, "the holder sees the appended rows");
    holder
}

fn desk(data: &Path) -> Connection {
    Connection::open_with_flags(data.join("desk.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open desk.db read-only")
}

fn manifest(data: &Path, kind: LogKind) -> Vec<ManifestRow> {
    let db = desk(data);
    let mut stmt = db
        .prepare(
            "SELECT seq, state, sealed_at, row_count, byte_count, expired_at FROM shards
              WHERE log = ?1 ORDER BY seq",
        )
        .expect("prepare the manifest listing");
    stmt.query_map([kind.name()], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))
    })
    .expect("list the manifest")
    .collect::<Result<_, _>>()
    .expect("read the manifest")
}

fn states(data: &Path, kind: LogKind) -> Vec<(i64, String)> {
    manifest(data, kind)
        .into_iter()
        .map(|(seq, state, ..)| (seq, state))
        .collect()
}

fn archive_path(data: &Path, kind: LogKind, seq: i64) -> PathBuf {
    let path: String = desk(data)
        .query_row(
            "SELECT path FROM shards WHERE log = ?1 AND seq = ?2",
            rusqlite::params![kind.name(), seq],
            |row| row.get(0),
        )
        .expect("the shard is listed");
    data.join(path)
}

fn index_of(data: &Path, kind: LogKind, seq: i64, table: &str, column: &str) -> Vec<String> {
    let db = desk(data);
    let mut stmt = db
        .prepare(&format!(
            "SELECT m.{column} FROM {table} m JOIN shards s ON s.id = m.shard_id
              WHERE s.log = ?1 AND s.seq = ?2 ORDER BY 1"
        ))
        .expect("prepare the index listing");
    stmt.query_map(rusqlite::params![kind.name(), seq], |row| row.get(0))
        .expect("list the index")
        .collect::<Result<_, _>>()
        .expect("read the index")
}

fn seed_turn(data: &Path) {
    let db = Connection::open(data.join("desk.db")).expect("open desk.db");
    db.busy_timeout(Duration::from_secs(5))
        .expect("set busy timeout");
    db.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("seed the turn without its session row");
    db.execute(
        "INSERT INTO turns (id, session_id, seq, context_epoch, trigger, is_postmortem, started_at, ended_at, outcome, transcript_shard)
         VALUES ('t_1', 's_old', 1, 0, 'instruction', 0, 0, 1, 'completed',
                 (SELECT id FROM shards WHERE log = 'transcripts' AND seq = 1))",
        [],
    )
    .expect("insert a turn that points at transcripts shard 1");
}

fn turn_shard(data: &Path) -> (i64, String) {
    desk(data)
        .query_row(
            "SELECT s.seq, s.state FROM turns t JOIN shards s ON s.id = t.transcript_shard WHERE t.id = 't_1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the turn still points at a listed shard")
}

async fn read(
    store: &Store,
    kind: LogKind,
    scope: ShardScope,
) -> Result<(Vec<i64>, BTreeSet<String>), StoreError> {
    let sql = match kind {
        LogKind::Transcripts => "SELECT DISTINCT session_id FROM chat_blocks",
        LogKind::Telemetry => "SELECT DISTINCT session_id FROM spans",
    };
    store
        .read_log(kind, scope, move |shards| -> Result<_, StoreError> {
            let mut sessions = BTreeSet::new();
            for shard in shards {
                let mut stmt = shard.conn.prepare(sql)?;
                for session in stmt.query_map([], |row| row.get::<_, String>(0))? {
                    sessions.insert(session?);
                }
            }
            Ok((shards.iter().map(|shard| shard.seq).collect(), sessions))
        })
        .await
}

async fn mounted(store: &Store, kind: LogKind, scope: ShardScope) -> (Vec<i64>, BTreeSet<String>) {
    let what = format!("{scope:?}");
    read(store, kind, scope)
        .await
        .unwrap_or_else(|e| panic!("read {} {what}: {e}", kind.name()))
}

fn sessions(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn report(kind: LogKind, marked: &[i64], deleted: &[i64], failed: &[i64]) -> ExpiryReport {
    ExpiryReport {
        log_kind: kind,
        marked: marked.to_vec(),
        deleted: deleted.to_vec(),
        failed: failed.to_vec(),
    }
}

async fn expire(store: &Store, kind: LogKind, now: i64) -> ExpiryReport {
    store
        .expire_due(kind, now)
        .await
        .unwrap_or_else(|e| panic!("expire {}: {e}", kind.name()))
}

fn expired_events(logs: &LogCapture, instance: &str) -> Vec<(String, u64)> {
    logs.named(instance, "store.archive_expired")
        .iter()
        .map(|record| {
            assert_event_contract(record, "store.archive_expired");
            (
                record["path"].as_str().expect("path is text").to_string(),
                record["bytes"].as_u64().expect("bytes is a count"),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn db_8_expire_due_without_archive_retention_keeps_every_shard() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-db8-keep";
    let t0 = wall_ms();
    let store = open_store(&data, instance);
    for kind in KINDS {
        seal_old_empty_and_new(&store, kind, t0).await;
    }
    let before: Vec<_> = KINDS
        .iter()
        .map(|kind| (manifest(&data, *kind), archive_files(&data, kind.name())))
        .collect();
    assert!(
        before.iter().all(|(_, files)| files.len() == 3),
        "three sealed shards per log: {before:?}"
    );

    let clock = ManualClock::new(t0 + 1_000 * DAY_MS);
    for kind in KINDS {
        assert_eq!(expire(&store, kind, clock.now_ms()).await, report(kind, &[], &[], &[]));
    }

    let after: Vec<_> = KINDS
        .iter()
        .map(|kind| (manifest(&data, *kind), archive_files(&data, kind.name())))
        .collect();
    assert_eq!(after, before, "without a retention the manifest and the files stay as they are");
    assert!(expired_events(&logs, instance).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn db_8_expire_due_marks_then_deletes_only_due_sealed_shards() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-db8-expire";
    let t0 = wall_ms();
    let store = retained(&data, instance, 1);
    let mut holders = Vec::new();
    for kind in KINDS {
        seal_old_empty_and_new(&store, kind, t0).await;
        append(&store, kind, "s_sealing", t0 - 30 * DAY_MS).await;
        holders.push(hold(&active_shard_path(&data, kind.name()), kind));
        let blocked = store.rotate(kind).await;
        assert_eq!(
            blocked.expect_err("the held shard stays in sealing").code(),
            "IO"
        );
        append(&store, kind, "s_hot", t0 - 30 * DAY_MS).await;
        assert_eq!(
            states(&data, kind),
            [
                (1, "sealed".to_string()),
                (2, "sealed".to_string()),
                (3, "sealed".to_string()),
                (4, "sealing".to_string()),
                (5, "active".to_string()),
            ],
            "{}",
            kind.name()
        );
        let err = read(&store, kind, EVERYTHING)
            .await
            .expect_err("two cold shards match the window before expiry");
        assert_eq!(err.code(), "SHARD_LIMIT_EXCEEDED", "{err}");
    }
    seed_turn(&data);
    let before: Vec<Vec<ManifestRow>> = KINDS.iter().map(|kind| manifest(&data, *kind)).collect();

    let clock = ManualClock::new(t0 + 60 * 60 * 1000);
    let t1 = clock.now_ms();
    for kind in KINDS {
        assert_eq!(expire(&store, kind, t1).await, report(kind, &[1], &[1], &[]));
    }

    let mut wanted_events = Vec::new();
    for (kind, before) in KINDS.iter().copied().zip(before) {
        let after = manifest(&data, kind);
        let (seq, _, sealed_at, row_count, byte_count, _) = before[0].clone();
        assert_eq!(
            after[0],
            (seq, "expired".to_string(), sealed_at, row_count, byte_count, Some(t1)),
            "{}: shard 1 keeps its seal statistics and gains expired_at",
            kind.name()
        );
        assert_eq!(after[1..], before[1..], "{}: the other shards are untouched", kind.name());
        assert!(!archive_path(&data, kind, 1).exists(), "{}: shard 1 is deleted", kind.name());
        for seq in [2, 3] {
            assert!(archive_path(&data, kind, seq).exists(), "{} shard {seq} stays", kind.name());
        }
        for seq in [4, 5] {
            assert!(
                data.join(format!("{}-{seq:06}.db", kind.name())).exists(),
                "{} hot shard {seq} stays",
                kind.name()
            );
        }
        wanted_events.push((
            archive_path(&data, kind, 1).display().to_string(),
            u64::try_from(byte_count.expect("a sealed shard has its size")).expect("a size"),
        ));
        assert_eq!(index_of(&data, kind, 1, "shard_sessions", "session_id"), ["s_old"]);
    }
    assert_eq!(expired_events(&logs, instance), wanted_events);
    assert_eq!(
        index_of(&data, LogKind::Telemetry, 1, "shard_goals", "goal_id"),
        [GOAL]
    );
    assert_eq!(turn_shard(&data), (1, "expired".to_string()));

    for kind in KINDS {
        assert_eq!(
            mounted(&store, kind, ShardScope::Session("s_old".into())).await,
            (vec![4, 5], sessions(&["s_hot", "s_sealing"])),
            "{}: the expired shard is not mounted for its session",
            kind.name()
        );
        assert_eq!(
            mounted(&store, kind, ShardScope::Session("s_new".into())).await,
            (vec![3, 4, 5], sessions(&["s_hot", "s_new", "s_sealing"])),
            "{}",
            kind.name()
        );
        assert_eq!(
            mounted(&store, kind, EVERYTHING).await,
            (vec![3, 4, 5], sessions(&["s_hot", "s_new", "s_sealing"])),
            "{}: the expired shard no longer counts against the cold limit of 1",
            kind.name()
        );
    }
    assert_eq!(
        mounted(&store, LogKind::Telemetry, ShardScope::Goal(GOAL.into())).await,
        (vec![3, 4, 5], sessions(&["s_hot", "s_new", "s_sealing"])),
        "the goal index skips the expired shard"
    );

    clock.advance(11 * DAY_MS);
    let t2 = clock.now_ms();
    for kind in KINDS {
        assert_eq!(
            expire(&store, kind, t2).await,
            report(kind, &[2, 3], &[2, 3], &[]),
            "{}: the empty shard falls due by sealed_at, the newer one by last_at",
            kind.name()
        );
        let expired_at: Vec<Option<i64>> = manifest(&data, kind)
            .into_iter()
            .map(|(.., expired_at)| expired_at)
            .collect();
        assert_eq!(expired_at, [Some(t1), Some(t2), Some(t2), None, None]);
        assert_eq!(
            mounted(&store, kind, ShardScope::Session("s_new".into())).await,
            (vec![4, 5], sessions(&["s_hot", "s_sealing"])),
            "{}",
            kind.name()
        );
    }
    drop(holders);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_8_expire_due_retries_a_shard_whose_file_was_still_open() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-db8-open";
    let kind = LogKind::Telemetry;
    let t0 = wall_ms();
    let store = retained(&data, instance, 8);
    append(&store, kind, "s_old", t0 - 30 * DAY_MS).await;
    rotate(&store, kind).await;
    let file = archive_path(&data, kind, 1);
    let reader = open_shard_file(&file);
    let held: i64 = reader
        .query_row("SELECT count(*) FROM spans", [], |row| row.get(0))
        .expect("read the archived shard");
    assert_eq!(held, 3);

    let clock = ManualClock::new(t0);
    let first = expire(&store, kind, clock.now_ms()).await;
    assert_eq!(states(&data, kind)[0], (1, "expired".to_string()));
    if cfg!(windows) {
        assert_eq!(first, report(kind, &[1], &[], &[1]));
        assert!(file.exists(), "the open file is still there");
        let failed = logs.named(instance, "store.archive_expire_failed");
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0]["level"], "error");
        assert_eq!(failed[0]["path"], Value::from(file.display().to_string()));
        let error = failed[0]["error"].as_str().expect("error is text");
        assert!(error.contains("(os error "), "the OS error is named: {error}");
        assert!(expired_events(&logs, instance).is_empty());

        drop(reader);
        clock.advance(DAY_MS);
        assert_eq!(
            expire(&store, kind, clock.now_ms()).await,
            report(kind, &[], &[1], &[]),
            "the next call deletes the file of the shard expired before"
        );
    } else {
        assert_eq!(first, report(kind, &[1], &[1], &[]));
        assert!(logs.named(instance, "store.archive_expire_failed").is_empty());
        drop(reader);
    }
    assert!(!file.exists(), "{} is deleted", file.display());
    assert_eq!(expired_events(&logs, instance).len(), 1);
    assert_eq!(states(&data, kind)[0], (1, "expired".to_string()));
}
