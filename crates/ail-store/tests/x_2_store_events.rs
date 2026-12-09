mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::thread;
use std::time::Duration;

use ail_store::{
    HotDb, LogBatch, LogKind, PointEventRow, Store, StoreConfig, StoreError, TelemetryBatch,
};
use ail_testkit::{assert_event_contract, capture, temp_dir, write_marker};
use rusqlite::Connection;
use serde_json::{Value, json};

use support::{
    active_shard_path, open_store, open_with, remove_database, rows_batch, seed_journal, slow_sql,
};

const WAIT: Duration = Duration::from_secs(10);

fn text<'a>(record: &'a serde_json::Map<String, Value>, field: &str) -> &'a str {
    record
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("field {field} is not text in {record:?}"))
}

fn point() -> LogBatch {
    LogBatch::Telemetry(TelemetryBatch {
        spans: Vec::new(),
        points: vec![PointEventRow {
            at_ms: 1,
            kind: "engine_fault".to_string(),
            goal_id: None,
            workflow_id: None,
            session_id: None,
            detail: None,
        }],
    })
}

#[test]
fn x_2_store_open_logs_db_opened_and_migrated() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-store-open";
    drop(open_store(&root.path().join("data"), instance));

    let opened: BTreeMap<String, _> = logs
        .named(instance, "store.db_opened")
        .into_iter()
        .map(|record| (text(&record, "db").to_string(), record))
        .collect();
    assert_eq!(
        opened.keys().map(String::as_str).collect::<Vec<_>>(),
        ["cfg", "desk", "telemetry", "transcripts"]
    );
    for (db, record) in &opened {
        assert_event_contract(record, "store.db_opened");
        assert_eq!(text(record, "journal_mode"), "wal", "{db}");
        let synchronous = if db == "cfg" || db == "desk" {
            "FULL"
        } else {
            "NORMAL"
        };
        assert_eq!(text(record, "synchronous"), synchronous, "{db}");
        assert_eq!(record["user_version"], json!(0), "{db} was new");
    }

    let migrated = logs.named(instance, "store.migrated");
    assert_eq!(migrated.len(), 4);
    for record in &migrated {
        assert_event_contract(record, "store.migrated");
        let latest = if text(record, "db") == "desk" { 6 } else { 1 };
        assert_eq!(
            (record["from"].clone(), record["to"].clone()),
            (json!(0), json!(latest))
        );
        assert_eq!(
            text(record, "backup_path"),
            "none",
            "empty databases are not backed up"
        );
    }
}

#[test]
fn x_2_store_migrated_logs_the_backup_of_an_existing_database() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-x2-store-backup";
    drop(open_store(&data, instance));
    let desk = data.join("desk.db");
    remove_database(&desk);
    Connection::open(&desk)
        .expect("create a pre-schema desk.db")
        .execute_batch(
            "CREATE TABLE legacy_note (body TEXT); INSERT INTO legacy_note VALUES ('kept');",
        )
        .expect("seed legacy table");

    drop(open_store(&data, instance));
    let record = logs
        .named(instance, "store.migrated")
        .into_iter()
        .find(|record| text(record, "db") == "desk" && text(record, "backup_path") != "none")
        .expect("desk.db migration names its backup");
    assert_event_contract(&record, "store.migrated");
    let backup = Path::new(text(&record, "backup_path"));
    assert!(
        backup.starts_with(data.join("backups")),
        "{}",
        backup.display()
    );
    let note: String = Connection::open(backup)
        .expect("open backup")
        .query_row("SELECT body FROM legacy_note", [], |row| row.get(0))
        .expect("backup holds the old rows");
    assert_eq!(note, "kept");
}

#[test]
fn x_2_dir_lock_conflict_for_each_code() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-x2-dir";

    let held = open_store(&data, instance);
    let locked = Store::open(StoreConfig::new(&data, instance))
        .err()
        .expect("a held data directory is refused");
    assert_eq!(locked.code(), "DATA_DIR_LOCKED", "{locked}");
    drop(held);

    let other = "dev-x2-dir-other";
    let mismatch = Store::open(StoreConfig::new(&data, other))
        .err()
        .expect("another instance name is refused");
    assert_eq!(mismatch.code(), "INSTANCE_MISMATCH", "{mismatch}");

    let foreign_dir = root.path().join("foreign");
    std::fs::create_dir_all(&foreign_dir).expect("create foreign dir");
    std::fs::write(foreign_dir.join("notes.txt"), "not ours").expect("write stray file");
    let foreign = Store::open(StoreConfig::new(&foreign_dir, instance))
        .err()
        .expect("a non-empty unmarked directory is refused");
    assert_eq!(foreign.code(), "DATA_DIR_FOREIGN", "{foreign}");

    let daemon_dir = root.path().join("daemon-state");
    write_marker(
        &daemon_dir,
        &json!({"kind": "daemon", "instance": instance}),
    );
    std::fs::rename(
        daemon_dir.join("ail-data.json"),
        daemon_dir.join("ail-state.json"),
    )
    .expect("turn the marker into a daemon marker");
    let daemon = Store::open(StoreConfig::new(&daemon_dir, instance))
        .err()
        .expect("a daemon state directory is refused");
    assert_eq!(daemon.code(), "DATA_DIR_FOREIGN", "{daemon}");

    let codes = |instance: &str| -> Vec<String> {
        logs.named(instance, "dir.lock_conflict")
            .iter()
            .map(|record| {
                assert_event_contract(record, "dir.lock_conflict");
                text(record, "code").to_string()
            })
            .collect()
    };
    assert_eq!(
        codes(instance),
        ["DATA_DIR_LOCKED", "DATA_DIR_FOREIGN", "DATA_DIR_FOREIGN"]
    );
    assert_eq!(codes(other), ["INSTANCE_MISMATCH"]);
    assert!(
        !foreign_dir.join("ail-data.json").exists(),
        "a foreign directory is left untouched"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_store_read_timeout_is_logged() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-x2-read-timeout";
    let mut config = StoreConfig::new(&data, instance);
    config.read_timeout = Duration::from_millis(200);
    let store = open_with(config);
    seed_journal(&data, 2);

    let err = store
        .read(HotDb::Desk, |conn| -> Result<i64, StoreError> {
            Ok(conn.query_row(slow_sql(), [], |row| row.get(0))?)
        })
        .await
        .expect_err("the slow read times out");
    assert_eq!(err.code(), "READ_TIMEOUT", "{err}");
    let record = logs.wait_for(instance, "store.read_timeout", WAIT);
    assert_event_contract(&record, "store.read_timeout");
    assert_eq!(text(&record, "db"), "desk");
    assert_eq!(record["timeout_ms"], json!(200));
    assert!(
        text(&record, "sql_digest").starts_with("WITH RECURSIVE c(x)"),
        "{record:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_blocking_overload_is_logged_for_write_and_read_pools() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-overload";
    let mut config = StoreConfig::new(root.path().join("data"), instance);
    config.overload_after = Duration::from_millis(50);
    config.read_pool_size = 1;
    config.read_timeout = Duration::from_secs(5);
    let store = open_with(config);

    let busy_writer = store.clone();
    let slow_write = tokio::spawn(async move {
        busy_writer
            .write(HotDb::Desk, |_| -> Result<(), StoreError> {
                thread::sleep(Duration::from_millis(400));
                Ok(())
            })
            .await
    });
    let busy_reader = store.clone();
    let slow_read = tokio::spawn(async move {
        busy_reader
            .read(HotDb::Desk, |_| -> Result<(), StoreError> {
                thread::sleep(Duration::from_millis(400));
                Ok(())
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (queued_write, queued_read) = tokio::join!(
        store.write(HotDb::Desk, |_| -> Result<(), StoreError> { Ok(()) }),
        store.read(HotDb::Desk, |_| -> Result<(), StoreError> { Ok(()) }),
    );
    queued_write.expect("queued write");
    queued_read.expect("queued read");
    slow_write.await.expect("join").expect("slow write");
    slow_read.await.expect("join").expect("slow read");

    let overloads: BTreeMap<String, _> = logs
        .named(instance, "blocking.overload")
        .into_iter()
        .map(|record| (text(&record, "pool").to_string(), record))
        .collect();
    for pool in ["desk.write", "desk.read"] {
        let record = overloads
            .get(pool)
            .unwrap_or_else(|| panic!("no blocking.overload for {pool}: {overloads:?}"));
        assert_event_contract(record, "blocking.overload");
        assert!(
            record["queued"].as_u64().is_some_and(|n| n >= 1),
            "{record:?}"
        );
        assert!(
            record["oldest_ms"].as_u64().is_some_and(|ms| ms >= 50),
            "{record:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_rotation_logs_started_checkpoint_and_sealed() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-x2-rotation";
    let store = open_store(&data, instance);
    store
        .append(LogKind::Telemetry, rows_batch(LogKind::Telemetry, "s_1", 1..=3))
        .await
        .expect("append spans");
    let report = store.rotate(LogKind::Telemetry).await.expect("rotate");

    let started = logs.named(instance, "store.rotation_started");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_event_contract(&started[0], "store.rotation_started");
    assert_eq!(text(&started[0], "log_kind"), "telemetry");
    assert_eq!(started[0]["seq"], json!(1));
    assert_eq!(text(&started[0], "trigger"), "manual");

    let checkpoint = logs
        .named(instance, "store.checkpoint")
        .into_iter()
        .find(|record| text(record, "db") == "telemetry")
        .expect("the sealed shard was checkpointed");
    assert_event_contract(&checkpoint, "store.checkpoint");
    assert_eq!(text(&checkpoint, "mode"), "TRUNCATE");
    assert_eq!(checkpoint["busy"], json!(0));
    assert_eq!(
        checkpoint["checkpointed"], checkpoint["log"],
        "the whole WAL was written back: {checkpoint:?}"
    );

    let sealed = logs.named(instance, "store.rotation_sealed");
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert_event_contract(&sealed[0], "store.rotation_sealed");
    assert_eq!(text(&sealed[0], "log_kind"), "telemetry");
    assert_eq!(sealed[0]["seq"], json!(1));
    assert_eq!(
        text(&sealed[0], "archive_path"),
        report.archive_path.display().to_string()
    );
    assert_eq!(sealed[0]["rows"], json!(report.rows));
    assert_eq!(sealed[0]["bytes"], json!(report.bytes));
    assert_eq!(sealed[0]["sessions_flushed"], json!(0), "no session is registered in desk.db");
    assert!(sealed[0]["elapsed_ms"].is_u64(), "{:?}", sealed[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_sealing_resumed_is_logged_when_the_store_reopens() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-x2-resumed";
    let store = open_store(&data, instance);
    store
        .append(LogKind::Telemetry, rows_batch(LogKind::Telemetry, "s_1", 1..=3))
        .await
        .expect("append spans");
    let shard = active_shard_path(&data, "telemetry");

    let holder = Connection::open(&shard).expect("open the shard outside the store");
    holder
        .busy_timeout(Duration::ZERO)
        .expect("drop the busy wait");
    holder.execute_batch("BEGIN").expect("start a read");
    holder
        .query_row("SELECT count(*) FROM spans", [], |row| row.get::<_, i64>(0))
        .expect("read inside the held transaction");
    let blocked = store
        .rotate(LogKind::Telemetry)
        .await
        .expect_err("sealing fails while the shard is held");
    assert_eq!(blocked.code(), "IO", "{blocked}");
    drop(store);
    holder.close().expect("release the shard");

    let store = open_store(&data, instance);
    let record = logs.wait_for(instance, "store.sealing_resumed", WAIT);
    assert_event_contract(&record, "store.sealing_resumed");
    assert_eq!(text(&record, "log_kind"), "telemetry");
    assert_eq!(record["seq"], json!(1));
    assert_eq!(text(&record, "branch"), "rerun_step4");
    assert_eq!(
        logs.named(instance, "store.rotation_sealed").len(),
        1,
        "the resumed seal is reported as sealed too"
    );
    drop(store);
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn x_2_file_locked_names_the_holding_process() {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    const SHARE_READ_WRITE: u32 = 0x1 | 0x2;

    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-x2-file-locked";
    let store = open_store(&data, instance);
    store
        .append(LogKind::Telemetry, rows_batch(LogKind::Telemetry, "s_1", 1..=3))
        .await
        .expect("append spans");
    let shard = active_shard_path(&data, "telemetry");

    let holder = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_WRITE)
        .open(&shard)
        .expect("hold the shard file without sharing deletes");
    let blocked = store
        .rotate(LogKind::Telemetry)
        .await
        .expect_err("the shard cannot move into the archive while it is held");
    assert_eq!(blocked.code(), "IO", "{blocked}");

    let record = logs.wait_for(instance, "store.file_locked", WAIT);
    assert_event_contract(&record, "store.file_locked");
    assert_eq!(text(&record, "path"), shard.display().to_string());
    assert_eq!(record["os_error"], json!(32));
    let holders = text(&record, "holders");
    assert!(
        holders.contains(&std::process::id().to_string()),
        "the holding process is named: {holders}"
    );

    drop(holder);
    let report = store
        .rotate(LogKind::Telemetry)
        .await
        .expect("the rotation finishes once the handle is gone");
    assert_eq!(report.resumed_seq, Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_telemetry_degraded_when_an_append_fails() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-x2-degraded";
    let store = open_store(&data, instance);
    assert!(!store.telemetry_degraded());

    let blocker = Connection::open(active_shard_path(&data, "telemetry")).expect("open shard");
    blocker
        .execute_batch("BEGIN EXCLUSIVE;")
        .expect("hold the shard write lock");
    let err = store
        .append(LogKind::Telemetry, point())
        .await
        .expect_err("the append cannot take the write lock");
    assert_eq!(err.code(), "IO", "{err}");
    assert!(
        store.telemetry_degraded(),
        "the store reports degraded telemetry"
    );
    let record = logs.wait_for(instance, "telemetry.degraded", WAIT);
    assert_event_contract(&record, "telemetry.degraded");
    assert_eq!(text(&record, "state"), "degraded");
    assert!(text(&record, "cause").contains("IO"), "{record:?}");

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release the lock");
    store
        .append(LogKind::Telemetry, point())
        .await
        .expect("appends work again once the lock is gone");
    assert_eq!(
        logs.named(instance, "telemetry.degraded").len(),
        1,
        "logged once per switch"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_store_slow_sql_is_logged_for_reads_and_writes_without_parameter_values() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-slow-sql";
    let mut config = StoreConfig::new(root.path().join("data"), instance);
    config.slow_sql = Duration::from_millis(100);
    let store = open_with(config);
    let query = "SELECT count(*) FROM journal WHERE summary = ?1";
    let pause = Duration::from_millis(250);

    store
        .read(HotDb::Desk, move |conn| -> Result<i64, StoreError> {
            Ok(conn.query_row(query, ["fast-read-secret"], |row| row.get(0))?)
        })
        .await
        .expect("fast read");
    store
        .write(HotDb::Desk, |_| -> Result<(), StoreError> { Ok(()) })
        .await
        .expect("fast write");
    store
        .read(HotDb::Desk, move |conn| -> Result<i64, StoreError> {
            let count = conn.query_row(query, ["slow-read-secret"], |row| row.get(0))?;
            thread::sleep(pause);
            Ok(count)
        })
        .await
        .expect("slow read");
    store
        .write(HotDb::Desk, move |tx| -> Result<(), StoreError> {
            tx.execute(
                "INSERT INTO journal (at, kind, summary) VALUES (1, 'test.slow', ?1)",
                ["slow-write-secret"],
            )?;
            thread::sleep(pause);
            Ok(())
        })
        .await
        .expect("slow write");

    let slow = logs.named(instance, "store.slow_sql");
    assert_eq!(slow.len(), 2, "only the two slow operations: {slow:?}");
    for record in &slow {
        assert_event_contract(record, "store.slow_sql");
        assert_eq!(text(record, "db"), "desk");
        assert!(
            record["elapsed_ms"].as_u64().is_some_and(|ms| ms >= 250),
            "{record:?}"
        );
        assert!(
            !text(record, "sql_digest").contains("secret"),
            "the digest carries no parameter value: {record:?}"
        );
    }
    assert_eq!(text(&slow[0], "sql_digest"), query);
    assert!(
        text(&slow[1], "sql_digest").contains("x_2_store_slow_sql"),
        "the write names the operation that ran it: {:?}",
        slow[1]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_store_wal_large_is_logged_when_a_commit_leaves_the_wal_past_its_limit() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-wal-large";
    let store = open_store(&root.path().join("data"), instance);

    store
        .write(HotDb::Cfg, |tx| -> Result<(), StoreError> {
            tx.execute(
                "INSERT INTO desk_state (namespace, key, value, version, updated_at) VALUES ('test', 'small', '1', 1, 0)",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("small write");
    assert!(
        logs.named(instance, "store.wal_large").is_empty(),
        "a small commit stays under the limit"
    );

    store
        .write(HotDb::Cfg, |tx| -> Result<(), StoreError> {
            tx.execute(
                "INSERT INTO desk_state (namespace, key, value, version, updated_at) VALUES ('test', 'large', json_quote(hex(zeroblob(?1))), 1, 0)",
                [9 * 1024 * 1024],
            )?;
            Ok(())
        })
        .await
        .expect("large write");
    let large = logs.named(instance, "store.wal_large");
    assert_eq!(large.len(), 1, "{large:?}");
    assert_event_contract(&large[0], "store.wal_large");
    assert_eq!(text(&large[0], "db"), "cfg");
    assert!(
        large[0]["wal_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 16 * 1024 * 1024),
        "past the 16 MiB journal_size_limit of cfg.db: {:?}",
        large[0]
    );
}
