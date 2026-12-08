mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use ail_desk::{DeskConfig, DeskHandle};
use ail_engine::zones::telemetry::{JOIN_CODE_USED_TTL_MS, TTL_BATCH};
use ail_store::{LogBatch, LogKind, PointEventRow, Store, StoreConfig, TelemetryBatch};
use ail_testkit::{
    DEFAULT_DESK_TOML, LogCapture, ManualClock, assert_event_contract, capture, temp_dir,
    write_desk_toml,
};
use rusqlite::{Connection, params};
use serde_json::json;

use support::{config, data_dir, start};

const WAIT: Duration = Duration::from_secs(20);
const MINUTE_MS: i64 = 60 * 1000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
const SOME_DAY_MS: i64 = 20_000 * DAY_MS;
const IN_LOW_PEAK: i64 = SOME_DAY_MS + 19 * HOUR_MS + 30 * MINUTE_MS;
const BEFORE_LOW_PEAK: i64 = SOME_DAY_MS + 18 * HOUR_MS;

fn prepare(root: &Path, instance: &str) -> (PathBuf, Connection) {
    let data = data_dir(root);
    drop(Store::open(StoreConfig::new(&data, instance)).expect("create the databases"));
    fs::create_dir_all(data.join("job-logs")).expect("create job-logs/");
    let db = Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("seed jobs without their client and session rows");
    (data, db)
}

fn seed_key(db: &Connection, key: &str, expires_at: i64) {
    db.execute(
        "INSERT INTO idempotency_keys (scope, key, op, request_hash, response, created_at, expires_at) \
         VALUES ('test', ?1, 'op', 'hash', '{}', ?2, ?3)",
        params![key, expires_at - DAY_MS, expires_at],
    )
    .expect("insert an idempotency key");
}

fn seed_code(db: &Connection, code: &str, created_at: i64, expires_at: i64, used_at: i64) {
    db.execute(
        "INSERT INTO join_codes (code_hash, client_name, created_at, expires_at, used_at) VALUES (?1, 'c1', ?2, ?3, ?4)",
        params![code, created_at, expires_at, used_at],
    )
    .expect("insert a join code");
}

fn seed_journal(db: &Connection, rows: i64) {
    for at in 0..rows {
        db.execute(
            "INSERT INTO journal (at, kind, summary) VALUES (?1, 'test.seed', 'kept forever')",
            [at],
        )
        .expect("insert a journal row");
    }
}

fn seed_job(db: &Connection, data: &Path, id: &str, ended_at: Option<i64>, log_path: &str, output: Option<&str>) {
    let (state, exit_code) = match ended_at {
        Some(_) => ("exited", Some(0)),
        None => ("running", None),
    };
    db.execute(
        "INSERT INTO background_jobs (id, client, call_id, command, state, exit_code, log_path, log_bytes, created_at, started_at, ended_at) \
         VALUES (?1, 'c1', 'call', 'echo', ?2, ?3, ?4, 0, 0, 0, ?5)",
        params![id, state, exit_code, log_path, ended_at],
    )
    .expect("insert a background job");
    if let Some(output) = output {
        let file = data.join(log_path);
        fs::create_dir_all(file.parent().expect("a log file has a directory")).expect("create the log directory");
        fs::write(&file, output).expect("write the job log");
    }
}

fn strings(db: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = db.prepare(sql).expect("prepare");
    let rows = stmt.query_map([], |row| row.get(0)).expect("query");
    rows.collect::<Result<_, _>>().expect("rows")
}

fn count(db: &Connection, table: &str) -> i64 {
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))
        .expect("count rows")
}

async fn start_at(root: &Path, instance: &str, now_ms: i64) -> DeskHandle {
    let mut config = config(root, instance, DEFAULT_DESK_TOML);
    config.clock = Arc::new(ManualClock::new(now_ms));
    start(config).await
}

fn wait_count(logs: &LogCapture, instance: &str, event: &str, count: usize) {
    let deadline = Instant::now() + WAIT;
    while logs.named(instance, event).len() < count {
        assert!(
            Instant::now() < deadline,
            "{count} {event} events not seen within {WAIT:?}: {:?}",
            logs.events(instance)
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn ttl_batches(logs: &LogCapture, instance: &str) -> BTreeMap<String, Vec<u64>> {
    let mut batches: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for record in logs.named(instance, "store.ttl_cleanup") {
        assert_event_contract(&record, "store.ttl_cleanup");
        let table = record["table"].as_str().expect("table is text").to_string();
        batches
            .entry(table)
            .or_default()
            .push(record["rows"].as_u64().expect("rows is a count"));
    }
    batches
}

#[tokio::test(flavor = "multi_thread")]
async fn db_8_desk_cleans_expired_rows_and_job_logs_in_small_batches_at_low_peak() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-db8-sweep";
    let now = IN_LOW_PEAK;
    let (data, db) = prepare(root.path(), instance);
    for index in 0..1_100 {
        seed_key(&db, &format!("expired-{index}"), now - index);
    }
    for key in ["live-1", "live-2"] {
        seed_key(&db, key, now + 1);
    }
    seed_code(&db, "expired", now - 2 * HOUR_MS, now - 110 * MINUTE_MS, now - 115 * MINUTE_MS);
    seed_code(&db, "used-overdue", now - 3 * DAY_MS, now + DAY_MS, now - JOIN_CODE_USED_TTL_MS);
    seed_code(&db, "fresh", now - 5 * MINUTE_MS, now + 5 * MINUTE_MS, now - MINUTE_MS);
    seed_journal(&db, 3);
    let old_output = "old job output\n";
    seed_job(&db, &data, "j_old", Some(now - 31 * DAY_MS), "job-logs/j_old.log", Some(old_output));
    seed_job(&db, &data, "j_due", Some(now - 30 * DAY_MS), "job-logs/j_due.log", Some("due\n"));
    seed_job(&db, &data, "j_recent", Some(now - 29 * DAY_MS), "job-logs/j_recent.log", Some("recent\n"));
    seed_job(&db, &data, "j_running", None, "job-logs/j_running.log", Some("running\n"));
    seed_job(&db, &data, "j_gone", Some(now - 60 * DAY_MS), "job-logs/j_gone.log", None);
    seed_job(&db, &data, "j_stray", Some(now - 60 * DAY_MS), "reports/stray.html", Some("not a job log"));
    drop(db);

    let handle = start_at(root.path(), instance, now).await;
    wait_count(&logs, instance, "store.archive_expired", 2);
    handle.shutdown().await.expect("shut down the desk");

    let batch = TTL_BATCH as u64;
    assert_eq!(
        ttl_batches(&logs, instance),
        BTreeMap::from([
            ("idempotency_keys".to_string(), vec![batch, batch, 1_100 - 2 * batch]),
            ("join_codes".to_string(), vec![2]),
        ]),
        "expired keys go in batches of {TTL_BATCH}; expired and used-overdue codes go"
    );
    let expired: Vec<(String, u64)> = logs
        .named(instance, "store.archive_expired")
        .iter()
        .map(|record| {
            assert_event_contract(record, "store.archive_expired");
            (
                record["path"].as_str().expect("path is text").to_string(),
                record["bytes"].as_u64().expect("bytes is a count"),
            )
        })
        .collect();
    assert_eq!(
        expired,
        [
            (data.join("job-logs/j_old.log").display().to_string(), old_output.len() as u64),
            (data.join("job-logs/j_due.log").display().to_string(), 4),
        ]
    );
    let stray = logs.named(instance, "desk.job_log_delete_failed");
    assert_eq!(stray.len(), 1, "{stray:?}");
    assert_eq!(stray[0]["path"], json!(data.join("reports/stray.html").display().to_string()));

    let db = Connection::open(data.join("desk.db")).expect("reopen desk.db");
    assert_eq!(
        strings(&db, "SELECT key FROM idempotency_keys ORDER BY key"),
        ["live-1", "live-2"]
    );
    assert_eq!(strings(&db, "SELECT code_hash FROM join_codes"), ["fresh"]);
    assert_eq!(count(&db, "journal"), 3, "the journal is never cleaned");
    assert_eq!(count(&db, "background_jobs"), 6, "job rows are left as they are");
    for (file, kept) in [
        ("job-logs/j_old.log", false),
        ("job-logs/j_due.log", false),
        ("job-logs/j_recent.log", true),
        ("job-logs/j_running.log", true),
        ("reports/stray.html", true),
    ] {
        assert_eq!(data.join(file).exists(), kept, "{file}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_8_desk_leaves_rows_and_job_logs_alone_before_the_low_peak() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-db8-before";
    let now = BEFORE_LOW_PEAK;
    let (data, db) = prepare(root.path(), instance);
    seed_key(&db, "expired", now - DAY_MS);
    seed_code(&db, "expired", now - 2 * HOUR_MS, now - HOUR_MS, now - 90 * MINUTE_MS);
    seed_job(&db, &data, "j_old", Some(now - 60 * DAY_MS), "job-logs/j_old.log", Some("old\n"));
    drop(db);
    let store = Store::open(StoreConfig::new(&data, instance)).expect("open the store");
    for at in [0, 31 * DAY_MS] {
        let point = PointEventRow {
            at_ms: at,
            kind: "restart".to_string(),
            goal_id: None,
            workflow_id: None,
            session_id: None,
            detail: None,
        };
        store
            .append(
                LogKind::Telemetry,
                LogBatch::Telemetry(TelemetryBatch {
                    spans: Vec::new(),
                    points: vec![point],
                }),
            )
            .await
            .expect("make the telemetry shard due for rotation");
    }
    drop(store);

    let handle = start_at(root.path(), instance, now).await;
    logs.wait_for(instance, "store.rotation_sealed", WAIT);
    handle.shutdown().await.expect("shut down the desk after its first housekeeping pass");

    assert!(logs.named(instance, "store.ttl_cleanup").is_empty());
    assert!(logs.named(instance, "store.archive_expired").is_empty());
    let db = Connection::open(data.join("desk.db")).expect("reopen desk.db");
    assert_eq!(count(&db, "idempotency_keys"), 1);
    assert_eq!(count(&db, "join_codes"), 1);
    assert!(data.join("job-logs/j_old.log").exists());
}

fn retention_toml(table: &str) -> String {
    format!("{DEFAULT_DESK_TOML}[retention]\n{table}")
}

#[test]
fn db_8_desk_toml_retention_days_set_the_archive_and_job_log_retention() {
    let root = temp_dir();
    let data = data_dir(root.path());
    let instance = "dev-db8-toml";
    let day = Duration::from_secs(24 * 60 * 60);
    for (text, archive, job_logs) in [
        (DEFAULT_DESK_TOML.to_string(), None, 30),
        (retention_toml(""), None, 30),
        (retention_toml("archive_days = 90\njob_log_days = 7\n"), Some(90), 7),
        (retention_toml("archive_days = 1\n"), Some(1), 30),
        (retention_toml("job_log_days = 14\n"), None, 14),
    ] {
        write_desk_toml(&data, &text);
        let loaded = DeskConfig::load(&data, instance).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(
            loaded.store_config().archive_retention,
            archive.map(|days| days * day),
            "{text}"
        );
        assert_eq!(loaded.job_log_retention, job_logs * day, "{text}");
    }
    for table in [
        "archive_days = 0\n",
        "archive_days = -1\n",
        "archive_days = 1.5\n",
        "archive_days = \"7\"\n",
        "job_log_days = 0\n",
        "job_log_days = -30\n",
        "job_log_days = 2.5\n",
        "job_log_days = true\n",
        "log_days = 7\n",
    ] {
        let text = retention_toml(table);
        write_desk_toml(&data, &text);
        let err = DeskConfig::load(&data, instance).expect_err(&text);
        assert_eq!(err.code(), "CONFIG_SCHEMA", "{text}: {err}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_8_desk_sweeps_job_logs_and_archived_shards_by_the_retention_days() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-db8-days";
    let now = IN_LOW_PEAK;
    let (data, db) = prepare(root.path(), instance);
    seed_job(&db, &data, "j_8d", Some(now - 8 * DAY_MS), "job-logs/j_8d.log", Some("eight days\n"));
    seed_job(&db, &data, "j_6d", Some(now - 6 * DAY_MS), "job-logs/j_6d.log", Some("six days\n"));
    drop(db);
    let store = Store::open(StoreConfig::new(&data, instance)).expect("open the store");
    for days in [11, 9] {
        let point = PointEventRow {
            at_ms: now - days * DAY_MS,
            kind: "restart".to_string(),
            goal_id: None,
            workflow_id: None,
            session_id: None,
            detail: None,
        };
        store
            .append(
                LogKind::Telemetry,
                LogBatch::Telemetry(TelemetryBatch {
                    spans: Vec::new(),
                    points: vec![point],
                }),
            )
            .await
            .expect("append a point");
        store.rotate(LogKind::Telemetry).await.expect("seal the shard");
    }
    drop(store);

    let mut config = config(
        root.path(),
        instance,
        &retention_toml("archive_days = 10\njob_log_days = 7\n"),
    );
    config.clock = Arc::new(ManualClock::new(now));
    let handle = start(config).await;
    wait_count(&logs, instance, "store.archive_expired", 2);
    handle.shutdown().await.expect("shut down the desk");

    let shard = data.join("archive/telemetry-000001.db");
    let expired: Vec<String> = logs
        .named(instance, "store.archive_expired")
        .iter()
        .map(|record| {
            assert_event_contract(record, "store.archive_expired");
            record["path"].as_str().expect("path is text").to_string()
        })
        .collect();
    assert_eq!(
        expired,
        [
            data.join("job-logs/j_8d.log").display().to_string(),
            shard.display().to_string(),
        ]
    );
    assert!(!data.join("job-logs/j_8d.log").exists(), "a log that ended 8 days ago goes");
    assert!(data.join("job-logs/j_6d.log").exists(), "a log that ended 6 days ago stays");
    assert!(!shard.exists(), "the shard whose last row is 11 days old goes");
    assert!(data.join("archive/telemetry-000002.db").exists(), "the 9-day-old shard stays");
    let db = Connection::open(data.join("desk.db")).expect("reopen desk.db");
    let mut stmt = db
        .prepare("SELECT seq, state, expired_at FROM shards WHERE log = 'telemetry' ORDER BY seq")
        .expect("prepare the manifest listing");
    let manifest: Vec<(i64, String, Option<i64>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("list the manifest")
        .collect::<Result<_, _>>()
        .expect("read the manifest");
    assert_eq!(
        manifest,
        [
            (1, "expired".to_string(), Some(now)),
            (2, "sealed".to_string(), None),
            (3, "active".to_string(), None),
        ],
        "expired_at comes from the desk clock"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_store_ttl_cleanup_names_the_table_and_rows() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-ttl-cleanup";
    let now = IN_LOW_PEAK;
    let (_, db) = prepare(root.path(), instance);
    seed_key(&db, "expired-1", now - HOUR_MS);
    seed_key(&db, "expired-2", now - HOUR_MS);
    seed_code(&db, "expired", now - 2 * HOUR_MS, now - HOUR_MS, now - 90 * MINUTE_MS);
    drop(db);

    let handle = start_at(root.path(), instance, now).await;
    logs.wait_for(instance, "store.ttl_cleanup", WAIT);
    handle.shutdown().await.expect("shut down the desk");

    assert_eq!(
        ttl_batches(&logs, instance),
        BTreeMap::from([
            ("idempotency_keys".to_string(), vec![2]),
            ("join_codes".to_string(), vec![1]),
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_store_archive_expired_names_the_file_and_its_size() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-archive-expired";
    let now = IN_LOW_PEAK;
    let (data, db) = prepare(root.path(), instance);
    seed_job(&db, &data, "j_old", Some(now - 31 * DAY_MS), "job-logs/j_old.log", Some("twelve bytes"));
    drop(db);

    let handle = start_at(root.path(), instance, now).await;
    let record = logs.wait_for(instance, "store.archive_expired", WAIT);
    handle.shutdown().await.expect("shut down the desk");

    assert_event_contract(&record, "store.archive_expired");
    assert_eq!(record["path"], json!(data.join("job-logs/j_old.log").display().to_string()));
    assert_eq!(record["bytes"], json!(12));
    assert!(!data.join("job-logs/j_old.log").exists());
}
