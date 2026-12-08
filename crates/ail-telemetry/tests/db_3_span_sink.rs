mod support;

use std::collections::{BTreeSet, HashMap};

use ail_store::{PointEventRow, SpanRow, TelemetryBatch};
use ail_telemetry::{MemorySink, PointKind, Precision, ShardSink, SpanKind, SpanOutcome, SpanSink};
use ail_testkit::{contract_text, temp_dir};

use support::{open_store, points, raw_rows, seed_sessions};

const BASE_MS: i64 = 1_767_000_000_000;
const SESSIONS: [&str; 2] = ["s_db3a", "s_db3b"];

fn span(session_id: &str, index: usize, kind: SpanKind) -> SpanRow {
    let duration_ms = (index as i64) * 250;
    let started_at_ms = BASE_MS + (index as i64) * 1_000;
    let llm = kind == SpanKind::LlmCall;
    SpanRow {
        session_id: session_id.to_string(),
        seq: 0,
        goal_id: (index % 3 != 0).then(|| "g_db3".to_string()),
        workflow_id: (index % 2 == 0).then(|| "w_db3".to_string()),
        turn_id: Some(format!("t_{}", index / 4)),
        turn_seq: Some((index % 4) as i64),
        batch_id: matches!(kind, SpanKind::ToolCall | SpanKind::ResourceQueue).then(|| "b_db3".to_string()),
        call_id: matches!(kind, SpanKind::ToolCall | SpanKind::ResourceQueue | SpanKind::BackgroundJob)
            .then(|| "c_db3".to_string()),
        kind: kind.name().to_string(),
        name: matches!(kind, SpanKind::ToolCall | SpanKind::ScriptExec).then(|| format!("{}-name", kind.name())),
        precision: Precision::ALL[index % Precision::ALL.len()].name().to_string(),
        started_at_ms,
        duration_ms,
        ended_at_ms: started_at_ms + duration_ms,
        outcome: SpanOutcome::ALL[index % SpanOutcome::ALL.len()].name().to_string(),
        is_postmortem: kind == SpanKind::HumanWait,
        input_tokens: llm.then_some(1_200),
        cache_read_tokens: llm.then_some(800),
        cache_write_tokens: llm.then_some(64),
        output_tokens: llm.then_some(300),
        reasoning_tokens: llm.then_some(120),
        ttft_ms: llm.then_some(450),
        cost_microusd: (llm || kind == SpanKind::ScriptExec).then_some(2_345),
    }
}

fn every_kind_batch() -> TelemetryBatch {
    let spans = SpanKind::ALL
        .iter()
        .enumerate()
        .map(|(index, kind)| span(SESSIONS[usize::from(index >= 7)], index, *kind))
        .collect();
    let points = PointKind::ALL
        .iter()
        .enumerate()
        .map(|(index, kind)| PointEventRow {
            at_ms: BASE_MS + (index as i64) * 700,
            kind: kind.name().to_string(),
            goal_id: (index % 2 == 0).then(|| "g_db3".to_string()),
            workflow_id: (index % 3 == 0).then(|| "w_db3".to_string()),
            session_id: (index % 4 != 0).then(|| "s_db3a".to_string()),
            detail: (index % 2 == 1).then(|| format!("{} happened", kind.name())),
        })
        .collect();
    TelemetryBatch { spans, points }
}

fn numbered(batch: &TelemetryBatch) -> Vec<SpanRow> {
    let mut last: HashMap<String, i64> = HashMap::new();
    batch
        .spans
        .iter()
        .map(|span| {
            let seq = last.entry(span.session_id.clone()).or_insert(0);
            *seq += 1;
            SpanRow { seq: *seq, ..span.clone() }
        })
        .collect()
}

async fn stored(store: &ail_store::Store) -> TelemetryBatch {
    let from_ms = BASE_MS - 1;
    let to_ms = BASE_MS + 1_000_000;
    TelemetryBatch {
        spans: raw_rows(store, from_ms, to_ms).await.into_iter().map(|(_, row)| row).collect(),
        points: points(store, from_ms, to_ms).await,
    }
}

fn schema_list(sql: &str, column: &str, nth: usize) -> BTreeSet<String> {
    let marker = format!("CHECK ({column} IN (");
    let start = sql
        .match_indices(&marker)
        .nth(nth)
        .unwrap_or_else(|| panic!("telemetry.sql has no check #{nth} on {column}"))
        .0
        + marker.len();
    let end = start + sql[start..].find("))").expect("the check list closes");
    sql[start..end]
        .split(',')
        .map(|item| item.trim().trim_matches('\'').to_string())
        .collect()
}

fn names(all: impl Iterator<Item = &'static str>) -> BTreeSet<String> {
    all.map(str::to_string).collect()
}

#[test]
fn db_3_closed_sets_match_the_telemetry_schema() {
    let sql = contract_text("storage/telemetry.sql");
    assert_eq!(names(SpanKind::ALL.iter().map(|kind| kind.name())), schema_list(&sql, "kind", 0));
    assert_eq!(names(PointKind::ALL.iter().map(|kind| kind.name())), schema_list(&sql, "kind", 1));
    assert_eq!(names(Precision::ALL.iter().map(|value| value.name())), schema_list(&sql, "precision", 0));
    assert_eq!(names(SpanOutcome::ALL.iter().map(|value| value.name())), schema_list(&sql, "outcome", 0));
    for kind in SpanKind::ALL {
        assert_eq!(SpanKind::parse(kind.name()), Some(*kind));
        let delegated = matches!(kind, SpanKind::SubSessionWait | SpanKind::ChildWorkflowWait);
        assert_eq!(kind.class().is_leaf(), !delegated, "{kind:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_memory_sink_reads_back_the_batch() {
    let batch = every_kind_batch();
    let sink = MemorySink::new();
    sink.write(batch.clone()).await.expect("write to memory");
    assert_eq!(sink.batches(), vec![batch]);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_shard_sink_reads_back_the_same_batch_from_the_telemetry_log() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-seam-shard");
    seed_sessions(&store, &SESSIONS).await;
    let batch = every_kind_batch();
    ShardSink::new(store.clone())
        .write(batch.clone())
        .await
        .expect("write to the telemetry shard");
    assert_eq!(
        stored(&store).await,
        TelemetryBatch {
            spans: numbered(&batch),
            points: batch.points,
        }
    );
}
