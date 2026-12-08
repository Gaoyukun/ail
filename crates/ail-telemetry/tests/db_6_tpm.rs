mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use ail_store::{LogKind, SpanRow, TelemetryBatch};
use ail_telemetry::{
    PanelBucket, PanelQuery, SEGMENT_MAX_MS, ShardSink, SpanKind, SpanSink, Telemetry, TelemetryReader, Tokens, Window,
};
use ail_testkit::temp_dir;

use support::{open_store, raw_rows, seed_sessions, system_now};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const BUCKET: i64 = 30 * MINUTE;
const A: i64 = 1_767_225_600_000;
const FROM: i64 = A - 3 * HOUR;
const TO: i64 = A + 6 * HOUR;
const SESSION_X: &str = "s_tpm_x";
const SESSION_Y: &str = "s_tpm_y";
const SESSION_Z: &str = "s_tpm_z";
const SESSION_S: &str = "s_tpm_script";
const GOAL_X: &str = "g_tpm_x";
const GOAL: &str = "g_tpm";

fn span(session: &str, goal: &str, kind: &str, started_at_ms: i64, duration_ms: i64) -> SpanRow {
    SpanRow {
        session_id: session.to_string(),
        goal_id: Some(goal.to_string()),
        kind: kind.to_string(),
        precision: "exact".to_string(),
        started_at_ms,
        duration_ms,
        ended_at_ms: started_at_ms + duration_ms,
        outcome: "ok".to_string(),
        ..SpanRow::default()
    }
}

fn llm(session: &str, goal: &str, started_at_ms: i64, duration_ms: i64, usage: [i64; 4], reasoning: Option<i64>, cost: i64) -> SpanRow {
    let [input, cache_read, cache_write, output] = usage;
    SpanRow {
        input_tokens: Some(input),
        cache_read_tokens: Some(cache_read),
        cache_write_tokens: Some(cache_write),
        output_tokens: Some(output),
        reasoning_tokens: reasoning,
        cost_microusd: Some(cost),
        ..span(session, goal, "llm_call", started_at_ms, duration_ms)
    }
}

fn call_x() -> SpanRow {
    llm(SESSION_X, GOAL_X, A + 10 * MINUTE, HOUR, [6_001, 120_000, 3_000, 1_201], Some(601), 30_001)
}

fn call_y() -> SpanRow {
    llm(SESSION_Y, GOAL, A - 2 * HOUR, 7 * HOUR, [7_000_001, 13, 77, 4_201], Some(4_200), 999_999)
}

fn call_z() -> SpanRow {
    llm(SESSION_Z, GOAL, A + 30 * MINUTE, 0, [5, 7, 11, 13], None, 17)
}

fn postmortem() -> SpanRow {
    SpanRow {
        is_postmortem: true,
        ..llm(SESSION_Z, GOAL, A + 40 * MINUTE, 5 * MINUTE, [1_000_000, 1_000_000, 1_000_000, 1_000_000], None, 1_000_000)
    }
}

fn scripts() -> Vec<SpanRow> {
    vec![
        span(SESSION_S, GOAL, "script_exec", A + 20 * MINUTE, 30 * MINUTE),
        span(SESSION_S, GOAL, "script_exec", A + 5 * HOUR + 30 * MINUTE, 30 * MINUTE),
    ]
}

async fn panel(reader: &TelemetryReader, goal: Option<&str>) -> Vec<PanelBucket> {
    let window = Window::new(FROM, TO).expect("a window");
    let query = PanelQuery::new(window, BUCKET, goal.map(str::to_string), false).expect("a panel query");
    reader.panel(query).await.expect("the panel").buckets
}

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= 1e-9 * expected.abs().max(1.0)
}

fn tokens(input: i64, cache_read: i64, cache_write: i64, output: i64, reasoning: i64, cost: i64) -> Tokens {
    Tokens {
        input,
        cache_read,
        cache_write,
        output,
        reasoning: Some(reasoning),
        cost_microusd: Some(cost),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_6_tpm_follows_its_three_definitions_in_every_bucket() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-slice-tpm");
    seed_sessions(&store, &[SESSION_X, SESSION_Y, SESSION_Z, SESSION_S]).await;
    let sink = Arc::new(ShardSink::new(store.clone()));
    let telemetry = Telemetry::new(sink.clone(), store.readonly(), system_now());
    let batch = |spans: Vec<SpanRow>| TelemetryBatch {
        spans,
        points: Vec::new(),
    };
    sink.write(batch(vec![call_y()])).await.expect("write the long call");
    store.rotate(LogKind::Telemetry).await.expect("rotate");
    let mut rest = vec![call_x(), call_z(), postmortem()];
    rest.extend(scripts());
    sink.write(batch(rest)).await.expect("write the rest");
    let reader = telemetry.reader();

    let segments: Vec<i64> = raw_rows(&store, FROM, TO)
        .await
        .into_iter()
        .filter(|(_, row)| row.session_id == SESSION_Y)
        .map(|(_, row)| row.duration_ms)
        .collect();
    assert_eq!(segments, [SEGMENT_MAX_MS, HOUR], "the 7 h call is longer than L and stored as two segments");

    let buckets = panel(reader, None).await;
    assert_eq!(buckets.len(), 18);
    for bucket in &buckets {
        let minutes = (bucket.to_ms - bucket.from_ms) as f64 / MINUTE as f64;
        let Tokens {
            input,
            cache_read,
            cache_write,
            output,
            ..
        } = bucket.tokens;
        assert!(close(bucket.tpm.total, (input + output + cache_read + cache_write) as f64 / minutes), "{bucket:?}");
        assert!(close(bucket.tpm.uncached, (input + output + cache_write) as f64 / minutes), "{bucket:?}");
        assert!(close(bucket.tpm.output, output as f64 / minutes), "{bucket:?}");
    }

    let calls = [call_x(), call_y(), call_z()];
    let picks: [(&str, fn(&Tokens) -> Option<i64>, fn(&SpanRow) -> Option<i64>); 6] = [
        ("input", |tokens| Some(tokens.input), |row| row.input_tokens),
        ("cache_read", |tokens| Some(tokens.cache_read), |row| row.cache_read_tokens),
        ("cache_write", |tokens| Some(tokens.cache_write), |row| row.cache_write_tokens),
        ("output", |tokens| Some(tokens.output), |row| row.output_tokens),
        ("reasoning", |tokens| tokens.reasoning, |row| row.reasoning_tokens),
        ("cost", |tokens| tokens.cost_microusd, |row| row.cost_microusd),
    ];
    for (what, in_bucket, in_call) in picks {
        let window: i64 = buckets.iter().filter_map(|bucket| in_bucket(&bucket.tokens)).sum();
        let used: i64 = calls.iter().filter_map(in_call).sum();
        assert_eq!(window, used, "{what}: the window total is the sum of the calls; the postmortem call stays out");
    }

    let last = buckets.last().expect("a last bucket");
    assert_eq!(last.effort.kinds, BTreeMap::from([(SpanKind::ScriptExec, 30 * MINUTE)]));
    assert_eq!((last.tokens.clone(), last.tpm.total, last.tpm.uncached, last.tpm.output), (Tokens::default(), 0.0, 0.0, 0.0), "script_exec has no TPM");

    let only_x = panel(reader, Some(GOAL_X)).await;
    let shares: Vec<(i64, Tokens)> = only_x
        .iter()
        .filter(|bucket| bucket.tokens != Tokens::default())
        .map(|bucket| ((bucket.from_ms - A) / MINUTE, bucket.tokens.clone()))
        .collect();
    assert_eq!(
        shares,
        [
            (0, tokens(2_000, 40_000, 1_000, 400, 200, 10_000)),
            (30, tokens(3_000, 60_000, 1_500, 600, 300, 15_000)),
            (60, tokens(1_001, 20_000, 500, 201, 101, 5_001)),
        ],
        "the 60 min call split 20/30/10 minutes across three buckets"
    );
    let first = &only_x[6];
    assert!(close(first.tpm.total, (2_000.0 + 400.0 + 40_000.0 + 1_000.0) / 30.0));
    assert!(close(first.tpm.uncached, (2_000.0 + 400.0 + 1_000.0) / 30.0));
    assert!(close(first.tpm.output, 400.0 / 30.0));
}
