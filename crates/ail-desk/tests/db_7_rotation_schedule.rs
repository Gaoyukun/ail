mod support;

use std::time::Duration;

use ail_store::{
    HotDb, LogBatch, LogKind, PointEventRow, Store, StoreConfig, StoreError, TelemetryBatch,
};
use ail_testkit::{DEFAULT_DESK_TOML, capture, temp_dir};
use serde_json::json;

use support::{config, data_dir, start};

const WAIT: Duration = Duration::from_secs(20);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn point(at_ms: i64) -> LogBatch {
    LogBatch::Telemetry(TelemetryBatch {
        spans: Vec::new(),
        points: vec![PointEventRow {
            at_ms,
            kind: "restart".to_string(),
            goal_id: None,
            workflow_id: None,
            session_id: None,
            detail: None,
        }],
    })
}

async fn telemetry_shards(store: &Store) -> Vec<(i64, String)> {
    store
        .read(HotDb::Desk, |conn| -> Result<Vec<(i64, String)>, StoreError> {
            let mut stmt =
                conn.prepare("SELECT seq, state FROM shards WHERE log = 'telemetry' ORDER BY seq")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
        .expect("list the telemetry shards")
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_desk_rotates_a_log_that_passed_the_age_threshold() {
    let logs = capture();
    let root = temp_dir();
    let data = data_dir(root.path());
    let instance = "dev-db7-schedule";
    let store = Store::open(StoreConfig::new(&data, instance)).expect("open the store first");
    for at in [0, 31 * DAY_MS] {
        store
            .append(LogKind::Telemetry, point(at))
            .await
            .expect("append a point event");
    }
    assert_eq!(telemetry_shards(&store).await, vec![(1, "active".to_string())]);
    drop(store);

    let handle = start(config(root.path(), instance, DEFAULT_DESK_TOML)).await;
    let started = logs.wait_for(instance, "store.rotation_started", WAIT);
    assert_eq!(started["log_kind"], json!("telemetry"));
    assert_eq!(started["trigger"], json!("age"), "{started:?}");
    let sealed = logs.wait_for(instance, "store.rotation_sealed", WAIT);
    assert_eq!(sealed["log_kind"], json!("telemetry"));
    assert_eq!(sealed["seq"], json!(1));
    handle.shutdown().await.expect("shut down the desk");
    assert!(
        logs.named(instance, "desk.rotation_failed").is_empty(),
        "the scheduler reported no failure: {:?}",
        logs.named(instance, "desk.rotation_failed")
    );
    assert!(
        logs.named(instance, "store.rotation_started")
            .iter()
            .all(|record| record["log_kind"] == json!("telemetry")),
        "only the log over its threshold rotates"
    );

    let store = Store::open(StoreConfig::new(&data, instance)).expect("reopen the store");
    assert_eq!(
        telemetry_shards(&store).await,
        vec![(1, "sealed".to_string()), (2, "active".to_string())]
    );
    drop(store);
}
