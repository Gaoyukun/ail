mod support;

use std::sync::Arc;
use std::time::Duration;

use ail_store::SpanRow;
use ail_telemetry::{MemorySink, TELEMETRY_REJECTED, Telemetry};
use ail_testkit::{assert_event_contract, capture, temp_dir};

use support::{open_store, system_now};

const T: i64 = 1_767_000_000_000;

fn span(kind: &str, start: i64, duration: i64) -> SpanRow {
    SpanRow {
        session_id: "s_x2".to_string(),
        kind: kind.to_string(),
        precision: "exact".to_string(),
        started_at_ms: start,
        duration_ms: duration,
        ended_at_ms: start + duration,
        outcome: "ok".to_string(),
        ..SpanRow::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_telemetry_rejected_names_the_reason_and_the_span_kind() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-telemetry-rejected";
    let store = open_store(root.path(), instance);
    let telemetry = Telemetry::new(Arc::new(MemorySink::new()), store.readonly(), system_now());
    let parent = vec![span("llm_call", T, 10_000), span("tool_call", T + 2_000, 1_000)];
    let tokens = vec![SpanRow {
        input_tokens: Some(5),
        ..span("script_exec", T, 1_000)
    }];
    for spans in [parent, tokens] {
        let err = telemetry.record(spans, Vec::new()).await.expect_err("the batch is refused");
        assert_eq!(err.code(), TELEMETRY_REJECTED, "{err}");
    }
    logs.wait_for(instance, "telemetry.rejected", Duration::from_secs(10));
    let records = logs.named(instance, "telemetry.rejected");
    let fields: Vec<(Option<&str>, Option<&str>)> = records
        .iter()
        .map(|record| {
            assert_event_contract(record, "telemetry.rejected");
            (
                record.get("reason").and_then(|value| value.as_str()),
                record.get("span_kind").and_then(|value| value.as_str()),
            )
        })
        .collect();
    assert_eq!(fields, [(Some("overlap"), Some("tool_call")), (Some("usage"), Some("script_exec"))]);
}
