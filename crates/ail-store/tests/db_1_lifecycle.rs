mod support;

use std::fs;

use ail_store::{HotDb, LogBatch, LogKind, PointEventRow, StoreConfig, StoreError, TelemetryBatch};
use ail_testkit::temp_dir;
use rusqlite::Connection;

use support::{active_shard_path, open_store, remove_database};

type CfgRows = Vec<(String, String)>;

const CFG_DUMP: &str = "
    SELECT 'harness_bindings', scope || '|' || key || '|' || harness || '|' || coalesce(model, '') || '|' || coalesce(client_name, '') FROM harness_bindings
    UNION ALL SELECT 'resource_capacity', resource || '|' || client_name || '|' || capacity FROM resource_capacity
    UNION ALL SELECT 'plugin_envelopes', project || '|' || permissions FROM plugin_envelopes
    UNION ALL SELECT 'desk_state', namespace || '|' || key || '|' || value || '|' || version FROM desk_state
    ORDER BY 1, 2";

#[tokio::test(flavor = "multi_thread")]
async fn db_1_cfg_survives_clearing_the_runtime_databases() {
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-db1-cfg-lifecycle";
    let store = open_store(&data, instance);
    store
        .write(HotDb::Cfg, |tx| -> Result<(), StoreError> {
            tx.execute_batch(
                "INSERT INTO harness_bindings VALUES ('role', 'implement', 'claude', 'opus', 'high', 'client-not-joined-yet', 1);
                 INSERT INTO harness_bindings VALUES ('tier', 'default', 'codex', 'gpt', NULL, NULL, 1);
                 INSERT INTO resource_capacity VALUES ('core:harness:claude', 'pc', 2, 1);
                 INSERT INTO plugin_envelopes VALUES ('mail', '[\"run\"]', 1);
                 INSERT INTO desk_state VALUES ('ui', 'layout', '{\"columns\":3}', 1, 1);",
            )?;
            Ok(())
        })
        .await
        .expect("write cfg.db records");
    let written: CfgRows = store
        .read(HotDb::Cfg, |conn| -> Result<CfgRows, StoreError> {
            let mut stmt = conn.prepare(CFG_DUMP)?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
        .expect("read cfg.db right after the write");
    assert_eq!(
        written.len(),
        5,
        "the write is visible to the next read: {written:?}"
    );

    store
        .write(HotDb::Desk, |tx| -> Result<(), StoreError> {
            tx.execute(
                "INSERT INTO journal (at, kind, summary) VALUES (1, 'test.runtime', 'runtime row')",
                [],
            )?;
            Ok(())
        })
        .await
        .expect("write desk.db");
    store
        .append(
            LogKind::Telemetry,
            LogBatch::Telemetry(TelemetryBatch {
                spans: Vec::new(),
                points: vec![PointEventRow {
                    at_ms: 1,
                    kind: "restart".to_string(),
                    goal_id: None,
                    workflow_id: None,
                    session_id: None,
                    detail: None,
                }],
            }),
        )
        .await
        .expect("append telemetry");
    let runtime = [
        data.join("desk.db"),
        active_shard_path(&data, "transcripts"),
        active_shard_path(&data, "telemetry"),
    ];
    drop(store);

    for path in &runtime {
        remove_database(path);
    }
    let reopened = open_store(&data, instance);
    drop(reopened);

    let cfg = Connection::open(data.join("cfg.db")).expect("open cfg.db");
    let mut stmt = cfg.prepare(CFG_DUMP).expect("prepare cfg dump");
    let kept: CfgRows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("dump cfg.db")
        .collect::<Result<_, _>>()
        .expect("read cfg.db rows");
    assert_eq!(
        kept, written,
        "cfg.db records survive clearing desk.db and the log shards"
    );

    let desk = Connection::open(data.join("desk.db")).expect("open recreated desk.db");
    let journal: i64 = desk
        .query_row("SELECT count(*) FROM journal", [], |row| row.get(0))
        .expect("count journal");
    assert_eq!(journal, 0, "desk.db was recreated empty");
    let shards: i64 = desk
        .query_row(
            "SELECT count(*) FROM shards WHERE state = 'active'",
            [],
            |row| row.get(0),
        )
        .expect("count shards");
    assert_eq!(shards, 2, "fresh active shards are registered again");
    assert!(
        !data.join(".git").exists(),
        "cfg.db changes never involve git: {:?}",
        fs::read_dir(&data)
            .expect("list data dir")
            .map(|e| e.expect("entry").file_name())
            .collect::<Vec<_>>()
    );
}

#[test]
fn db_1_schema_too_new_refuses_to_open() {
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-db1-too-new";
    drop(open_store(&data, instance));
    Connection::open(data.join("cfg.db"))
        .expect("open cfg.db")
        .execute_batch("PRAGMA user_version = 99;")
        .expect("bump user_version");

    let err = ail_store::Store::open(StoreConfig::new(&data, instance))
        .err()
        .expect("a newer cfg.db is refused");
    assert_eq!(err.code(), "SCHEMA_TOO_NEW", "{err}");
    assert!(
        matches!(
            err,
            StoreError::SchemaTooNew {
                db: "cfg",
                found: 99,
                supported: 1
            }
        ),
        "{err:?}"
    );
}

#[test]
fn db_1_failed_migration_rolls_back_and_names_the_backup() {
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-db1-migration-failed";
    drop(open_store(&data, instance));
    let desk_path = data.join("desk.db");
    remove_database(&desk_path);
    Connection::open(&desk_path)
        .expect("create a conflicting desk.db")
        .execute_batch("CREATE TABLE journal (legacy TEXT);")
        .expect("create conflicting table");

    let err = ail_store::Store::open(StoreConfig::new(&data, instance))
        .err()
        .expect("the conflicting desk.db cannot be migrated");
    assert_eq!(err.code(), "MIGRATION_FAILED", "{err}");
    let StoreError::MigrationFailed {
        db: "desk",
        from: 0,
        to: 4,
        backup_path: Some(backup),
        ..
    } = &err
    else {
        panic!("unexpected error {err:?}");
    };
    assert!(
        backup.starts_with(data.join("backups")),
        "{}",
        backup.display()
    );
    let saved = Connection::open(backup).expect("open backup");
    let legacy: i64 = saved
        .query_row(
            "SELECT count(*) FROM pragma_table_info('journal') WHERE name = 'legacy'",
            [],
            |row| row.get(0),
        )
        .expect("inspect backup");
    assert_eq!(legacy, 1, "the backup holds the pre-migration schema");

    let desk = Connection::open(&desk_path).expect("open desk.db");
    let version: i64 = desk
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, 0, "the failed migration rolled back");
    let tables: i64 = desk
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table'",
            [],
            |row| row.get(0),
        )
        .expect("count tables");
    assert_eq!(tables, 1, "no table of the new schema was left behind");
}
