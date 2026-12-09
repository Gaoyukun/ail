mod support;

use ail_testkit::{capture, contract_text, temp_dir};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;

use support::{open_store, remove_database};

const DESK_V1: &str = include_str!("../src/migrations/desk/0001.sql");

fn workflows_sql(conn: &Connection) -> String {
    let sql: String = conn
        .query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'workflows'", [], |row| row.get(0))
        .expect("read the workflows table");
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn e07_10_desk_migrations_upgrade_a_version_1_database_without_loss() {
    let logs = capture();
    let root = temp_dir();
    let data = root.path().join("data");
    let instance = "dev-e07-10-upgrade";
    drop(open_store(&data, instance));
    let desk = data.join("desk.db");
    remove_database(&desk);
    let old = Connection::open(&desk).expect("create a version 1 desk.db");
    old.execute_batch(DESK_V1).expect("lay out the version 1 schema");
    old.pragma_update(None, "user_version", 1).expect("mark it version 1");
    old.execute_batch(
        "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
         VALUES ('c1', 'fp-c1', 1, 'online', 'linux', 'x86_64', '0.1.0-rc', '[]', 0, 0); \
         INSERT INTO projects (name, kind, meta, client, remote, default_branch, archived, registered_at) \
         VALUES ('app', 'repo', NULL, 'c1', NULL, 'main', 0, 0); \
         INSERT INTO goals (id, kind, title, state, playbook_template, playbook_inputs, created_at) \
         VALUES ('g_old', 'Playbook', 'old goal', 'running', 'tools/check', '{}', 0); \
         INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, budget_exempt, \
         title, request, state, created_at) \
         VALUES ('w_old', 'g_old', 'app', 'worker', 'execute', 'run', 'tools/check-flow', 'none', 0, 'old run', '{}', 'pending', 7);",
    )
    .expect("seed a version 1 workflow");
    drop(old);

    drop(open_store(&data, instance));
    let migrated = logs
        .named(instance, "store.migrated")
        .into_iter()
        .find(|record| record["db"] == json!("desk") && record["from"] == json!(1))
        .expect("desk.db migrates from version 1");
    assert_eq!(migrated["to"], json!(6), "{migrated:?}");
    assert_ne!(migrated["backup_path"], json!("none"), "a non-empty desk.db is backed up first: {migrated:?}");

    let conn = Connection::open_with_flags(&desk, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open the upgraded desk.db");
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0)).expect("read user_version");
    assert_eq!(version, 6);
    let row: (String, String, String, i64, i64) = conn
        .query_row(
            "SELECT title, state, request, created_at, verified FROM workflows WHERE id = 'w_old'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .expect("the old workflow is still there");
    assert_eq!(row, ("old run".to_string(), "pending".to_string(), "{}".to_string(), 7, 1));

    let contract = Connection::open_in_memory().expect("an in-memory database");
    contract
        .execute_batch(&contract_text("storage/desk.sql"))
        .expect("run storage/desk.sql");
    assert_eq!(workflows_sql(&conn), workflows_sql(&contract), "the upgraded table equals the contract");
}
