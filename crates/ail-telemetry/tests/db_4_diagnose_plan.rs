mod support;

use std::sync::Arc;

use ail_store::{LogKind, PointEventRow, ReadConn, ShardScope, SpanRow, StoreError};
use ail_telemetry::{CALL_SQL, POINTS_MAX, POINTS_SQL, SEGMENT_MAX_MS, ShardSink, Telemetry, WINDOW_SQL, Window};
use ail_testkit::temp_dir;
use rusqlite::params;

use support::{open_store, seed_sessions, system_now};

const HOUR: i64 = 3_600_000;
const A: i64 = 1_767_225_600_000;
const SESSION: &str = "s_plan";

fn span(kind: &str, call_id: Option<&str>, started_at_ms: i64, duration_ms: i64, outcome: &str) -> SpanRow {
    SpanRow {
        session_id: SESSION.to_string(),
        call_id: call_id.map(str::to_string),
        kind: kind.to_string(),
        precision: "exact".to_string(),
        started_at_ms,
        duration_ms,
        ended_at_ms: started_at_ms + duration_ms,
        outcome: outcome.to_string(),
        ..SpanRow::default()
    }
}

fn explain<P: rusqlite::Params>(conn: &ReadConn<'_>, sql: &str, params: P) -> Result<Vec<String>, StoreError> {
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let details = statement.query_map(params, |row| row.get::<_, String>(3))?;
    Ok(details.collect::<Result<Vec<_>, _>>()?)
}

#[tokio::test(flavor = "multi_thread")]
async fn db_4_top_slow_and_anomalies_scan_the_window_bounded_at_both_ends() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-diagnose-plan");
    seed_sessions(&store, &[SESSION]).await;
    let telemetry = Telemetry::new(Arc::new(ShardSink::new(store.clone())), store.readonly(), system_now());
    let point = PointEventRow {
        at_ms: A,
        kind: "restart".to_string(),
        goal_id: None,
        workflow_id: None,
        session_id: None,
        detail: None,
    };
    telemetry
        .record(
            vec![
                span("tool_call", Some("c_plan"), A, HOUR, "backgrounded"),
                span("background_job", Some("c_plan"), A + HOUR, 10 * HOUR, "ok"),
            ],
            vec![point],
        )
        .await
        .expect("record the first shard");
    store.rotate(LogKind::Telemetry).await.expect("rotate");
    telemetry
        .record(vec![span("script_exec", None, A + 12 * HOUR, HOUR, "timeout")], Vec::new())
        .await
        .expect("record the second shard");

    let (from, to) = (A + 2 * HOUR, A + 14 * HOUR);
    let reader = telemetry.reader();
    let window = Window::new(from, to).expect("a window");
    assert_eq!(reader.top_slow(window, 5).await.expect("top slow").jobs.len(), 1);
    assert_eq!(reader.anomalies(window).await.expect("anomalies").outcomes.len(), 1);

    let upper = to + SEGMENT_MAX_MS;
    let plans = store
        .read_log(LogKind::Telemetry, ShardScope::Window { from_ms: from, to_ms: to }, move |shards| {
            let mut plans = Vec::new();
            for shard in shards {
                let window = explain(shard.conn, WINDOW_SQL, params![from, upper, to])?;
                let call = explain(shard.conn, CALL_SQL, ["c_plan"])?;
                let points = explain(shard.conn, POINTS_SQL, params![from, to, POINTS_MAX as i64 + 1])?;
                plans.push((shard.seq, window, call, points));
            }
            Ok::<_, StoreError>(plans)
        })
        .await
        .expect("explain the window queries on both shards");
    assert_eq!(plans.len(), 2, "one sealed and one active shard");
    for (shard, window, call, points) in &plans {
        println!("db_4 plan, shard {shard}: window {window:?}; call {call:?}; points {points:?}");
        assert_eq!(window, &["SEARCH spans USING INDEX spans_window (ended_at_ms>? AND ended_at_ms<?)"]);
        assert_eq!(call, &["SEARCH spans USING INDEX spans_call (call_id=?)"]);
        assert_eq!(points, &["SEARCH point_events USING INDEX point_events_window (at_ms>? AND at_ms<?)"]);
    }
}
