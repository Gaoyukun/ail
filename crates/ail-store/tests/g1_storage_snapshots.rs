mod support;

use std::path::{Path, PathBuf};

use ail_testkit::{capture, contract_text, temp_dir};
use rusqlite::{Connection, OpenFlags};

use support::{active_shard_path, open_store};

type SchemaRow = [String; 4];

fn normalize(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn schema_of(conn: &Connection) -> (i64, Vec<SchemaRow>) {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version");
    let mut stmt = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name")
        .expect("prepare schema query");
    let rows = stmt
        .query_map([], |row| {
            let sql: Option<String> = row.get(3)?;
            Ok([
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                normalize(sql.as_deref().unwrap_or("")),
            ])
        })
        .expect("query schema")
        .collect::<Result<Vec<_>, _>>()
        .expect("read schema rows");
    (version, rows)
}

fn snapshot(contract: &str) -> (i64, Vec<SchemaRow>) {
    let conn = Connection::open_in_memory().expect("open in-memory database");
    conn.execute_batch(&contract_text(contract))
        .unwrap_or_else(|e| panic!("execute {contract}: {e}"));
    schema_of(&conn)
}

fn databases(data: &Path) -> Vec<(PathBuf, &'static str)> {
    vec![
        (data.join("cfg.db"), "storage/cfg.sql"),
        (data.join("desk.db"), "storage/desk.sql"),
        (
            active_shard_path(data, "transcripts"),
            "storage/transcripts.sql",
        ),
        (
            active_shard_path(data, "telemetry"),
            "storage/telemetry.sql",
        ),
    ]
}

fn assert_matches_snapshots(data: &Path) {
    for (path, contract) in databases(data) {
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
        let (version, rows) = schema_of(&conn);
        let (want_version, want_rows) = snapshot(contract);
        assert_eq!(
            version,
            want_version,
            "{} user_version vs {contract}",
            path.display()
        );
        let missing: Vec<_> = want_rows.iter().filter(|row| !rows.contains(row)).collect();
        let extra: Vec<_> = rows.iter().filter(|row| !want_rows.contains(row)).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{} differs from {contract}\nmissing: {missing:#?}\nextra: {extra:#?}",
            path.display()
        );
        assert_eq!(
            rows,
            want_rows,
            "{} object order vs {contract}",
            path.display()
        );
    }
}

#[test]
fn g1_migrated_databases_equal_storage_snapshots() {
    let root = temp_dir();
    let data = root.path().join("data");
    drop(open_store(&data, "dev-g1-fresh"));
    assert_matches_snapshots(&data);
}

#[test]
fn g1_reopening_keeps_the_snapshots_without_migrating() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-g1-reopen";
    drop(open_store(&data, instance));
    let first = logs.named(instance, "store.migrated").len();
    assert_eq!(first, 4, "the first open migrates all four databases");
    drop(open_store(&data, instance));
    assert_eq!(
        logs.named(instance, "store.migrated").len(),
        first,
        "reopening migrates nothing"
    );
    assert_matches_snapshots(&data);
}
