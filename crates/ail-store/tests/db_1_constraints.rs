mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use ail_store::{ConstraintKind, HotDb, Store, StoreError};
use ail_testkit::{contract_yaml, temp_dir};
use rusqlite::Connection;
use serde_yaml::Value;

use support::{active_shard_path, open_store};

#[derive(Debug)]
enum Probe {
    Setup(String),
    Ran(Result<(), StoreError>),
    Store(StoreError),
}

impl From<StoreError> for Probe {
    fn from(err: StoreError) -> Self {
        Probe::Store(err)
    }
}

async fn run_on_store(
    store: &Store,
    db: HotDb,
    setup: Vec<String>,
    when: String,
) -> Result<(), StoreError> {
    let probed = store
        .write(db, move |tx| -> Result<(), Probe> {
            for sql in &setup {
                tx.execute_batch(sql)
                    .map_err(|e| Probe::Setup(format!("{e}: {sql}")))?;
            }
            Err(Probe::Ran(
                tx.execute_batch(&when).map_err(StoreError::from),
            ))
        })
        .await;
    match probed {
        Err(Probe::Ran(outcome)) => outcome,
        Err(Probe::Setup(why)) => panic!("fixture failed: {why}"),
        Err(Probe::Store(err)) => panic!("store failed: {err}"),
        Ok(()) => unreachable!("the probe always rolls back"),
    }
}

fn run_on_shard(path: &Path, setup: &[String], when: &str) -> Result<(), StoreError> {
    let conn = Connection::open(path).expect("open shard");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")
        .expect("begin");
    for sql in setup {
        conn.execute_batch(sql)
            .unwrap_or_else(|e| panic!("fixture failed: {e}: {sql}"));
    }
    let outcome = conn.execute_batch(when).map_err(StoreError::from);
    conn.execute_batch("ROLLBACK").expect("rollback");
    outcome
}

fn check(expect: &Value, outcome: &Result<(), StoreError>) -> Result<(), String> {
    let constraint = |wanted: &[ConstraintKind]| match outcome {
        Err(StoreError::Constraint { kind, .. }) if wanted.contains(kind) => Ok(()),
        other => Err(format!("expected constraint {wanted:?}, got {other:?}")),
    };
    match expect {
        Value::String(kind) => match kind.as_str() {
            "ok" => outcome
                .as_ref()
                .map(|_| ())
                .map_err(|e| format!("expected success, got {e}")),
            "unique" => constraint(&[ConstraintKind::Unique, ConstraintKind::PrimaryKey]),
            "check" => constraint(&[ConstraintKind::Check]),
            "foreign_key" => constraint(&[ConstraintKind::ForeignKey]),
            "generated" => match outcome {
                Err(err @ StoreError::Io { .. })
                    if err.to_string().contains("generated column") =>
                {
                    Ok(())
                }
                other => Err(format!(
                    "expected a generated-column rejection, got {other:?}"
                )),
            },
            other => panic!("unknown expect kind {other}"),
        },
        Value::Mapping(map) => {
            let code = map
                .get("raise")
                .and_then(Value::as_str)
                .unwrap_or_else(|| panic!("unknown expect mapping {map:?}"));
            match outcome {
                Err(err) if err.raise_code() == Some(code) => Ok(()),
                other => Err(format!("expected RAISE {code}, got {other:?}")),
            }
        }
        other => panic!("unknown expect value {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_1_contract_storage_constraints() {
    let doc = contract_yaml("storage/constraints.yaml");
    let fixtures = doc["fixtures"].as_mapping().expect("fixtures mapping");
    let cases = doc["cases"].as_sequence().expect("cases list");
    let root = temp_dir();
    let data = root.path().join("data");
    let store = open_store(&data, "dev-db1-constraints");
    let shards: BTreeMap<&str, _> = ["transcripts", "telemetry"]
        .into_iter()
        .map(|log| (log, active_shard_path(&data, log)))
        .collect();

    let mut failures = Vec::new();
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let db = case["db"].as_str().expect("case db");
        let setup: Vec<String> = case["given"]
            .as_sequence()
            .expect("given list")
            .iter()
            .map(|name| {
                let fixture = fixtures
                    .get(name)
                    .unwrap_or_else(|| panic!("{id}: unknown fixture {name:?}"));
                assert_eq!(
                    fixture["db"].as_str(),
                    Some(db),
                    "{id}: fixture {name:?} targets another database"
                );
                fixture["sql"].as_str().expect("fixture sql").to_string()
            })
            .collect();
        let when = case["when"].as_str().expect("case when").to_string();
        let outcome = match db {
            "desk" => run_on_store(&store, HotDb::Desk, setup, when).await,
            "cfg" => run_on_store(&store, HotDb::Cfg, setup, when).await,
            log => run_on_shard(&shards[log], &setup, &when),
        };
        if let Err(why) = check(&case["expect"], &outcome) {
            failures.push(format!("{id}: {why}"));
        }
    }
    assert!(!cases.is_empty(), "constraints.yaml lists no cases");
    assert!(
        failures.is_empty(),
        "constraint cases failed:\n{}",
        failures.join("\n")
    );
}
