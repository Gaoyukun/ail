mod support;

use std::collections::BTreeSet;
use std::sync::Arc;

use ail_store::{SpanRow, Store, TelemetryBatch};
use ail_telemetry::{MemorySink, SEGMENT_MAX_MS, ShardSink, SpanSink, TELEMETRY_REJECTED, Telemetry};
use ail_testkit::temp_dir;

use support::{open_store, raw_rows, seed_sessions, stages, system_now};

const L: i64 = SEGMENT_MAX_MS;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const BASE: i64 = 1_767_000_000_000;
const SESSION_A: &str = "s_seg_a";
const SESSION_B: &str = "s_seg_b";
const FROM: i64 = BASE - DAY;
const TO: i64 = BASE + 30 * DAY;

fn stage(session_id: &str, kind: &str, started_at_ms: i64, duration_ms: i64) -> SpanRow {
    SpanRow {
        session_id: session_id.to_string(),
        goal_id: Some("g_seg".to_string()),
        workflow_id: Some("w_seg".to_string()),
        kind: kind.to_string(),
        precision: "exact".to_string(),
        started_at_ms,
        duration_ms,
        ended_at_ms: started_at_ms + duration_ms,
        outcome: "ok".to_string(),
        ..SpanRow::default()
    }
}

fn background_job() -> SpanRow {
    SpanRow {
        call_id: Some("c_job".to_string()),
        name: Some("cargo build".to_string()),
        ..stage(SESSION_A, "background_job", BASE, 10 * HOUR)
    }
}

fn human_wait() -> SpanRow {
    SpanRow {
        is_postmortem: true,
        ..stage(SESSION_A, "human_wait", BASE + 10 * HOUR, 5 * DAY)
    }
}

fn llm_call() -> SpanRow {
    SpanRow {
        turn_id: Some("t_seg-1".to_string()),
        turn_seq: Some(1),
        name: Some("claude".to_string()),
        input_tokens: Some(1_000_003),
        cache_read_tokens: Some(7),
        cache_write_tokens: Some(5),
        output_tokens: Some(10),
        reasoning_tokens: Some(9),
        ttft_ms: Some(1_234),
        cost_microusd: Some(999_999),
        ..stage(SESSION_A, "llm_call", BASE + 10 * HOUR + 5 * DAY, 7 * HOUR)
    }
}

fn tool_call() -> SpanRow {
    SpanRow {
        call_id: Some("c_tool".to_string()),
        batch_id: Some("b_seg".to_string()),
        name: Some("shell".to_string()),
        precision: "acp_event".to_string(),
        ..stage(SESSION_A, "tool_call", BASE + 17 * HOUR + 5 * DAY, 1_000)
    }
}

fn blocked_waits() -> [SpanRow; 2] {
    [stage(SESSION_B, "blocked_wait", BASE, L), stage(SESSION_B, "blocked_wait", BASE + L, L)]
}

fn first_batch() -> Vec<SpanRow> {
    vec![background_job(), human_wait()]
}

fn second_batch() -> Vec<SpanRow> {
    let [first, second] = blocked_waits();
    vec![first, second, llm_call(), tool_call()]
}

fn logical() -> Vec<SpanRow> {
    let mut all = first_batch();
    all.extend(second_batch());
    all.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    all
}

async fn write_sample(root: &std::path::Path, instance: &str) -> (Store, MemorySink) {
    let store = open_store(root, instance);
    seed_sessions(&store, &[SESSION_A, SESSION_B]).await;
    let sink = ShardSink::new(store.clone());
    let memory = MemorySink::new();
    for (index, spans) in [first_batch(), second_batch()].into_iter().enumerate() {
        if index > 0 {
            store.rotate(ail_store::LogKind::Telemetry).await.expect("rotate between the batches");
        }
        let batch = TelemetryBatch {
            spans,
            points: Vec::new(),
        };
        memory.write(batch.clone()).await.expect("write to memory");
        sink.write(batch).await.expect("write through the shard sink");
    }
    (store, memory)
}

fn unnumbered(stages: Vec<SpanRow>) -> Vec<SpanRow> {
    stages.into_iter().map(|stage| SpanRow { seq: 0, ..stage }).collect()
}

fn segments_of<'a>(rows: &'a [(i64, SpanRow)], session: &str, call_id: Option<&str>, kind: &str) -> Vec<&'a (i64, SpanRow)> {
    rows.iter()
        .filter(|(_, row)| row.session_id == session && row.call_id.as_deref() == call_id && row.kind == kind)
        .collect()
}

fn assert_one_shard_in_sequence(segments: &[&(i64, SpanRow)], first_seq: i64, what: &str) {
    let shards: BTreeSet<i64> = segments.iter().map(|(shard, _)| *shard).collect();
    assert_eq!(shards.len(), 1, "{what}: every segment lands in one shard, not {shards:?}");
    let seqs: Vec<i64> = segments.iter().map(|(_, row)| row.seq).collect();
    let expected: Vec<i64> = (first_seq..first_seq + seqs.len() as i64).collect();
    assert_eq!(seqs, expected, "{what}: the segments take consecutive seqs");
    for pair in segments.windows(2) {
        assert_eq!(pair[0].1.ended_at_ms, pair[1].1.started_at_ms, "{what}: the segments join end to start");
    }
}

fn total(rows: impl Iterator<Item = Option<i64>>) -> i64 {
    rows.flatten().sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_segmented_stages_read_back_like_the_memory_sink() {
    let root = temp_dir();
    let (store, memory) = write_sample(root.path(), "dev-tel-segment-format").await;

    let remembered: Vec<SpanRow> = memory.batches().into_iter().flat_map(|batch| batch.spans).collect();
    let mut by_session = remembered.clone();
    by_session.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    assert_eq!(by_session, logical(), "the memory sink keeps the logical stages as they came");
    assert_eq!(unnumbered(stages(&store, FROM, TO).await), by_session);

    let rows = raw_rows(&store, FROM, TO).await;
    assert_eq!(rows.len(), 2 + 20 + 2 + 2 + 1, "10 h, 5 d, two L waits, 7 h and one short call");
    for (_, row) in &rows {
        assert!((0..=L).contains(&row.duration_ms), "{row:?} is longer than L");
        if let Some(reasoning) = row.reasoning_tokens {
            assert!(reasoning <= row.output_tokens.expect("output beside reasoning"), "{row:?}");
        }
    }

    let job = segments_of(&rows, SESSION_A, Some("c_job"), "background_job");
    assert_one_shard_in_sequence(&job, 1, "the 10 h background_job");
    assert_eq!(job.iter().map(|(_, row)| row.duration_ms).collect::<Vec<_>>(), [L, 4 * HOUR]);

    let tag = format!("__seg:{SESSION_A}:3");
    let wait = segments_of(&rows, SESSION_A, Some(&tag), "human_wait");
    assert_eq!(wait.len(), 20, "5 days make 20 segments of L");
    assert_one_shard_in_sequence(&wait, 3, "the 5 d human_wait");
    assert!(wait.iter().all(|(_, row)| row.duration_ms == L));

    let blocked = segments_of(&rows, SESSION_B, None, "blocked_wait");
    assert_one_shard_in_sequence(&blocked, 1, "the two blocked_waits");
    assert_eq!(blocked.iter().map(|(_, row)| row.duration_ms).collect::<Vec<_>>(), [L, L]);

    let tag = format!("__seg:{SESSION_A}:23");
    let llm = segments_of(&rows, SESSION_A, Some(&tag), "llm_call");
    assert_one_shard_in_sequence(&llm, 23, "the 7 h llm_call");
    let field = |pick: fn(&SpanRow) -> Option<i64>| llm.iter().map(|(_, row)| pick(row)).collect::<Vec<_>>();
    assert_eq!(field(|row| Some(row.duration_ms)), [Some(L), Some(HOUR)]);
    assert_eq!(field(|row| row.output_tokens), [Some(7), Some(3)]);
    assert_eq!(field(|row| row.reasoning_tokens), [Some(7), Some(2)]);
    assert_eq!(field(|row| row.ttft_ms), [Some(1_234), None]);

    let tool = segments_of(&rows, SESSION_A, Some("c_tool"), "tool_call");
    assert_one_shard_in_sequence(&tool, 25, "the short tool_call");

    let first_shard = job[0].0;
    assert!(wait.iter().all(|(shard, _)| *shard == first_shard), "the first batch shares one shard");
    let second_shard = llm[0].0;
    assert_ne!(first_shard, second_shard, "the rotation put the second batch in a new shard");
    for segments in [&blocked, &tool] {
        assert!(segments.iter().all(|(shard, _)| *shard == second_shard), "the second batch shares one shard");
    }

    let picks: [fn(&SpanRow) -> Option<i64>; 6] = [
        |row| row.input_tokens,
        |row| row.cache_read_tokens,
        |row| row.cache_write_tokens,
        |row| row.output_tokens,
        |row| row.reasoning_tokens,
        |row| row.cost_microusd,
    ];
    for pick in picks {
        assert_eq!(
            total(rows.iter().map(|(_, row)| pick(row))),
            total(remembered.iter().map(pick)),
            "the segments add up to the logical totals"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_window_read_returns_whole_stages_across_its_edges() {
    let root = temp_dir();
    let (store, _memory) = write_sample(root.path(), "dev-tel-segment-window").await;
    let [first_blocked, second_blocked] = blocked_waits();
    let llm = llm_call();
    let cases = [
        ("inside the first L of the job", BASE + 2 * HOUR, BASE + 3 * HOUR, vec![background_job(), first_blocked.clone()]),
        ("from where the first L ends", BASE + L, BASE + L + 1, vec![background_job(), second_blocked]),
        ("in the middle of the five days", BASE + 10 * HOUR + 2 * DAY, BASE + 10 * HOUR + 2 * DAY + MINUTE, vec![human_wait()]),
        ("ending inside the first L of the llm_call", llm.started_at_ms - MINUTE, llm.started_at_ms + HOUR, vec![human_wait(), llm.clone()]),
        ("between the stages", BASE + 18 * HOUR + 5 * DAY, BASE + 19 * HOUR + 5 * DAY, Vec::new()),
    ];
    for (what, from_ms, to_ms, expected) in cases {
        assert_eq!(unnumbered(stages(&store, from_ms, to_ms).await), expected, "window {what}");
    }
}

fn short(started_at_ms: i64) -> SpanRow {
    stage("s_seq", "tool_call", started_at_ms, 1_000)
}

async fn seqs(store: &Store) -> Vec<i64> {
    raw_rows(store, FROM, TO)
        .await
        .into_iter()
        .filter(|(_, row)| row.session_id == "s_seq")
        .map(|(_, row)| row.seq)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_span_seqs_continue_across_batches_rotation_and_reopen() {
    let root = temp_dir();
    let instance = "dev-tel-segment-seq";
    let store = open_store(root.path(), instance);
    seed_sessions(&store, &["s_seq"]).await;
    let telemetry = Telemetry::new(Arc::new(ShardSink::new(store.clone())), store.readonly(), system_now());
    telemetry
        .record(vec![short(BASE), short(BASE + 1_000)], Vec::new())
        .await
        .expect("first batch");
    telemetry
        .record(vec![stage("s_seq", "wake_wait", BASE + HOUR, 13 * HOUR), short(BASE + 14 * HOUR)], Vec::new())
        .await
        .expect("second batch with a 13 h stage");
    store.rotate(ail_store::LogKind::Telemetry).await.expect("rotate");
    telemetry.record(vec![short(BASE + 15 * HOUR)], Vec::new()).await.expect("after the rotation");
    assert_eq!(seqs(&store).await, (1..=7).collect::<Vec<_>>());
    drop(telemetry);
    drop(store);

    let store = open_store(root.path(), instance);
    let telemetry = Telemetry::new(Arc::new(ShardSink::new(store.clone())), store.readonly(), system_now());
    telemetry
        .record(vec![stage("s_seq", "human_wait", BASE + DAY, 7 * HOUR), short(BASE + 2 * DAY)], Vec::new())
        .await
        .expect("after reopening");
    assert_eq!(seqs(&store).await, (1..=10).collect::<Vec<_>>(), "seqs go on past 7 without a clash");

    let tagged = SpanRow {
        call_id: Some("__seg:s_seq:99".to_string()),
        ..short(BASE + 3 * DAY)
    };
    let err = telemetry
        .record(vec![short(BASE + 3 * DAY - 2_000), tagged], Vec::new())
        .await
        .expect_err("a caller's __seg: call_id is refused");
    assert_eq!(err.code(), TELEMETRY_REJECTED, "{err}");
    assert_eq!(seqs(&store).await.len(), 10, "the refused batch writes no row");
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_shard_sink_refuses_rows_it_cannot_number_or_bound() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-segment-guard");
    seed_sessions(&store, &["s_seq"]).await;
    let sink = ShardSink::new(store.clone());
    let negative = stage("s_seq", "tool_call", BASE, -1);
    let torn = SpanRow {
        ended_at_ms: BASE + 2 * L,
        ..stage("s_seq", "human_wait", BASE, L + 1)
    };
    let stranger = stage("s_unknown", "tool_call", BASE, 1_000);
    for (what, span) in [("a negative duration", negative), ("an end that does not match", torn), ("an unknown session", stranger)] {
        let err = sink
            .write(TelemetryBatch {
                spans: vec![short(BASE - 5_000), span],
                points: Vec::new(),
            })
            .await
            .expect_err(what);
        assert_eq!(err.code(), TELEMETRY_REJECTED, "{what}: {err}");
        assert!(seqs(&store).await.is_empty(), "{what}: the batch writes no row");
    }
    sink.write(TelemetryBatch {
        spans: vec![short(BASE)],
        points: Vec::new(),
    })
    .await
    .expect("a good batch after the refusals");
    assert_eq!(seqs(&store).await, [1], "refused batches take no seqs");
}
