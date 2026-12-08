mod support;

use std::path::Path;
use std::sync::Arc;

use ail_store::{LogKind, PointEventRow, SpanRow, Store, StoreConfig, TelemetryBatch};
use ail_telemetry::{MemorySink, PointKind, SEGMENT_MAX_MS, ShardSink, SpanSink, TELEMETRY_REJECTED, Telemetry, TelemetryError};
use ail_testkit::temp_dir;

use support::{open_store, points, raw_rows, seed_sessions, system_now};

const S: i64 = 1_000;
const HOUR: i64 = 3_600_000;
const T: i64 = 1_767_000_000_000;
const FROM: i64 = T - HOUR;
const TO: i64 = T + 100 * HOUR;

#[derive(Debug, Clone, Copy)]
enum Sink {
    Memory,
    Shard,
}

const SINKS: [Sink; 2] = [Sink::Memory, Sink::Shard];

struct Bench {
    sink: Sink,
    store: Store,
    telemetry: Telemetry,
    memory: Option<Arc<MemorySink>>,
}

impl Bench {
    async fn open(root: &Path, instance: &str, sink: Sink, sessions: &[&str]) -> Bench {
        let store = open_store(root, instance);
        seed_sessions(&store, sessions).await;
        Bench::over(store, sink)
    }

    fn over(store: Store, sink: Sink) -> Bench {
        let memory = matches!(sink, Sink::Memory).then(|| Arc::new(MemorySink::new()));
        let writer: Arc<dyn SpanSink> = match &memory {
            Some(memory) => memory.clone(),
            None => Arc::new(ShardSink::new(store.clone())),
        };
        Bench {
            sink,
            telemetry: Telemetry::new(writer, store.readonly(), system_now()),
            store,
            memory,
        }
    }

    async fn record(&self, spans: Vec<SpanRow>) -> Result<(), TelemetryError> {
        self.telemetry.record(spans, Vec::new()).await
    }

    async fn written(&self) -> Vec<SpanRow> {
        match &self.memory {
            Some(memory) => memory.batches().into_iter().flat_map(|batch| batch.spans).collect(),
            None => raw_rows(&self.store, FROM, TO).await.into_iter().map(|(_, row)| row).collect(),
        }
    }
}

fn span(kind: &str, start: i64, duration: i64) -> SpanRow {
    SpanRow {
        session_id: "s_rec".to_string(),
        goal_id: Some("g_rec".to_string()),
        kind: kind.to_string(),
        name: Some(format!("{kind}-name")),
        precision: "exact".to_string(),
        started_at_ms: start,
        duration_ms: duration,
        ended_at_ms: start + duration,
        outcome: "ok".to_string(),
        ..SpanRow::default()
    }
}

fn in_session(session: &str, span: SpanRow) -> SpanRow {
    SpanRow {
        session_id: session.to_string(),
        ..span
    }
}

fn llm(start: i64, duration: i64) -> SpanRow {
    SpanRow {
        turn_id: Some("t_rec-1".to_string()),
        turn_seq: Some(1),
        precision: "acp_event".to_string(),
        ..span("llm_call", start, duration)
    }
}

fn with_usage(span: SpanRow) -> SpanRow {
    SpanRow {
        input_tokens: Some(1_200),
        cache_read_tokens: Some(800),
        cache_write_tokens: Some(64),
        output_tokens: Some(300),
        reasoning_tokens: Some(120),
        ttft_ms: Some(450),
        cost_microusd: Some(2_345),
        ..span
    }
}

fn call(kind: &str, id: &str, start: i64, duration: i64, outcome: &str) -> SpanRow {
    SpanRow {
        call_id: Some(id.to_string()),
        precision: if kind == "tool_call" { "acp_event" } else { "exact" }.to_string(),
        outcome: outcome.to_string(),
        ..span(kind, start, duration)
    }
}

fn parallel(id: &str, start: i64, duration: i64) -> SpanRow {
    SpanRow {
        batch_id: Some("t_rec-1:b1".to_string()),
        ..call("tool_call", id, start, duration, "ok")
    }
}

fn turn_and_waits() -> Vec<SpanRow> {
    vec![
        span("harness_boot", T, 2 * S),
        with_usage(llm(T + 2 * S, 3 * S)),
        parallel("c_par_a", T + 5 * S, 3 * S),
        parallel("c_par_b", T + 6 * S, 3 * S),
        llm(T + 9 * S, S),
        call("resource_queue", "c_a", T + 10 * S, S, "ok"),
        call("tool_call", "c_a", T + 11 * S, 5 * S, "backgrounded"),
        llm(T + 16 * S, 2 * S),
        call("resource_queue", "c_b", T + 18 * S, 2 * S, "backgrounded"),
        llm(T + 20 * S, 5 * S),
        span("script_exec", T + 25 * S, S),
        span("closing", T + 26 * S, S),
        span("event_debounce", T + 27 * S, S),
        span("wake_wait", T + 28 * S, 2 * S),
        span("blocked_wait", T + 30 * S, S),
        span("human_wait", T + 31 * S, 4 * S),
        span("sub_session_wait", T + 35 * S, S),
        span("child_workflow_wait", T + 36 * S, S),
    ]
}

fn queue_in_background() -> Vec<SpanRow> {
    vec![call("resource_queue", "c_b", T + 20 * S, 30 * S, "ok")]
}

fn jobs() -> Vec<SpanRow> {
    vec![
        call("background_job", "c_a", T + 16 * S, 44 * S, "ok"),
        call("background_job", "c_b", T + 50 * S, 20 * S, "ok"),
    ]
}

fn every_point() -> Vec<PointEventRow> {
    PointKind::ALL
        .iter()
        .enumerate()
        .map(|(index, kind)| PointEventRow {
            at_ms: T + (index as i64) * S,
            kind: kind.name().to_string(),
            goal_id: Some("g_rec".to_string()),
            workflow_id: None,
            session_id: Some("s_rec".to_string()),
            detail: None,
        })
        .collect()
}

fn numbered(spans: Vec<SpanRow>) -> Vec<SpanRow> {
    spans
        .into_iter()
        .zip(1..)
        .map(|(span, seq)| SpanRow { seq, ..span })
        .collect()
}

fn background(span: &SpanRow) -> bool {
    span.kind == "background_job" || (span.kind == "resource_queue" && span.call_id.as_deref() == Some("c_b") && span.outcome == "ok")
}

fn assert_foreground_disjoint(spans: &[SpanRow]) {
    let front: Vec<&SpanRow> = spans.iter().filter(|span| !background(span)).collect();
    for (at, a) in front.iter().enumerate() {
        for b in &front[at + 1..] {
            let same_batch = a.batch_id.is_some() && a.batch_id == b.batch_id;
            let shared = a.ended_at_ms.min(b.ended_at_ms) - a.started_at_ms.max(b.started_at_ms);
            assert!(same_batch || shared <= 0, "{a:?} and {b:?} overlap by {shared} ms");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_record_takes_a_whole_session_without_overlap_through_both_sinks() {
    for sink in SINKS {
        let root = temp_dir();
        let bench = Bench::open(root.path(), "dev-tel-record-take", sink, &["s_rec"]).await;
        bench
            .telemetry
            .record(turn_and_waits(), every_point())
            .await
            .unwrap_or_else(|err| panic!("{sink:?}: the turn and the waits: {err}"));
        bench
            .record(queue_in_background())
            .await
            .unwrap_or_else(|err| panic!("{sink:?}: path B's background queue: {err}"));
        bench.record(jobs()).await.unwrap_or_else(|err| panic!("{sink:?}: the jobs of paths A and B: {err}"));

        let all: Vec<SpanRow> = [turn_and_waits(), queue_in_background(), jobs()].concat();
        let kinds: std::collections::BTreeSet<&str> = all.iter().map(|span| span.kind.as_str()).collect();
        assert_eq!(kinds.len(), 13, "the session covers every kind: {kinds:?}");
        assert_foreground_disjoint(&all);
        match sink {
            Sink::Memory => {
                let memory = bench.memory.as_ref().expect("the memory sink");
                let batches = memory.batches();
                assert_eq!(batches.len(), 3, "{sink:?}");
                assert_eq!(batches[0].points, every_point(), "{sink:?}");
                assert_eq!(bench.written().await, all, "{sink:?}");
            }
            Sink::Shard => {
                assert_eq!(bench.written().await, numbered(all), "{sink:?}");
                assert_eq!(points(&bench.store, FROM, TO).await, every_point(), "{sink:?}");
            }
        }
    }
}

fn refused_batches() -> Vec<(&'static str, &'static str, Vec<SpanRow>)> {
    let script_with_tokens = SpanRow {
        input_tokens: Some(5),
        ..span("script_exec", T + S, S)
    };
    let reasoning_over_output = SpanRow {
        output_tokens: Some(10),
        reasoning_tokens: Some(11),
        ..llm(T + S, S)
    };
    let reasoning_alone = SpanRow {
        reasoning_tokens: Some(3),
        ..llm(T + S, S)
    };
    vec![
        (
            "a parent container over the turn",
            "overlap",
            vec![with_usage(llm(T, 10 * S)), call("tool_call", "c_in", T + 2 * S, S, "ok")],
        ),
        (
            "foreground stages of two kinds overlapping",
            "overlap",
            vec![llm(T, S), span("human_wait", T + S, 5 * S), span("wake_wait", T + 5 * S, 2 * S)],
        ),
        (
            "a call out of order",
            "chain",
            vec![
                llm(T, S),
                call("background_job", "c_x", T + S, S, "ok"),
                call("tool_call", "c_x", T + 2 * S, S, "backgrounded"),
            ],
        ),
        (
            "a call overlapping itself",
            "chain",
            vec![
                call("tool_call", "c_y", T, 2 * S, "backgrounded"),
                call("background_job", "c_y", T + S, 5 * S, "ok"),
            ],
        ),
        ("script_exec carrying tokens", "usage", vec![llm(T, S), script_with_tokens]),
        ("reasoning_tokens above output_tokens", "usage", vec![llm(T, S), reasoning_over_output]),
        ("reasoning_tokens without output_tokens", "usage", vec![llm(T, S), reasoning_alone]),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_record_refuses_double_counting_and_broken_usage_through_both_sinks() {
    for sink in SINKS {
        let root = temp_dir();
        let bench = Bench::open(root.path(), "dev-tel-record-refuse", sink, &["s_rec"]).await;
        for (what, reason, spans) in refused_batches() {
            let err = bench.record(spans).await.expect_err(what);
            assert_eq!(err.code(), TELEMETRY_REJECTED, "{sink:?}, {what}: {err}");
            let text = err.to_string();
            assert!(text.starts_with(&format!("{TELEMETRY_REJECTED}: {reason}: ")), "{sink:?}, {what}: {text}");
            assert!(text.contains("session s_rec"), "{sink:?}, {what}: the message names the session: {text}");
            assert!(bench.written().await.is_empty(), "{sink:?}, {what}: the batch writes no row");
        }
        bench
            .record(vec![with_usage(llm(T, 2 * S)), call("tool_call", "c_ok", T + 2 * S, S, "ok")])
            .await
            .unwrap_or_else(|err| panic!("{sink:?}: a sound batch after the refusals: {err}"));
        assert_eq!(bench.written().await.len(), 2, "{sink:?}");
    }
}

async fn expect_refused(bench: &Bench, what: &str, spans: Vec<SpanRow>, written: usize) {
    let sink = bench.sink;
    let err = bench
        .record(spans)
        .await
        .expect_err(&format!("{sink:?}: {what}"));
    assert_eq!(err.code(), TELEMETRY_REJECTED, "{sink:?}, {what}: {err}");
    assert_eq!(bench.written().await.len(), written, "{sink:?}, {what}: the refused batch writes no row");
}

async fn expect_taken(bench: &Bench, what: &str, spans: Vec<SpanRow>, written: usize) {
    let sink = bench.sink;
    bench.record(spans).await.unwrap_or_else(|err| panic!("{sink:?}, {what}: {err}"));
    assert_eq!(bench.written().await.len(), written, "{sink:?}, {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_record_checks_overlap_and_calls_across_batches() {
    for sink in SINKS {
        let root = temp_dir();
        let bench = Bench::open(root.path(), "dev-tel-record-batches", sink, &["s_rec"]).await;
        let first = vec![
            llm(T, 4 * S),
            call("resource_queue", "c_a", T + 4 * S, S, "ok"),
            call("tool_call", "c_a", T + 5 * S, S, "backgrounded"),
            call("resource_queue", "c_b", T + 6 * S, S, "backgrounded"),
            llm(T + 7 * S, 2 * S),
        ];
        expect_taken(&bench, "the first batch", first, 5).await;
        expect_refused(&bench, "a later batch overlapping the first", vec![llm(T + 8 * S, 2 * S)], 5).await;
        expect_taken(&bench, "a later batch joining the first", vec![llm(T + 9 * S, 3 * S)], 6).await;

        expect_refused(&bench, "path A's job apart from its tool_call", vec![call("background_job", "c_a", T + 6 * S + 1, 20 * S, "ok")], 6).await;
        expect_taken(&bench, "path A's job joining its tool_call", vec![call("background_job", "c_a", T + 6 * S, 24 * S, "ok")], 7).await;
        expect_refused(&bench, "a second job of the ended path A", vec![call("background_job", "c_a", T + 30 * S, S, "ok")], 7).await;

        expect_refused(&bench, "path B's job before its background queue", vec![call("background_job", "c_b", T + 7 * S, 13 * S, "ok")], 7).await;
        expect_taken(&bench, "path B's background queue under later foreground work", vec![call("resource_queue", "c_b", T + 7 * S, 13 * S, "ok")], 8).await;
        expect_refused(&bench, "path B's job apart from its queue", vec![call("background_job", "c_b", T + 20 * S + 5, 5 * S, "ok")], 8).await;
        expect_taken(&bench, "path B's job joining its queue", vec![call("background_job", "c_b", T + 20 * S, 5 * S, "ok")], 9).await;
        expect_refused(&bench, "a queue after the ended path B", vec![call("resource_queue", "c_b", T + 25 * S, S, "ok")], 9).await;
    }
}

async fn before_reopen(root: &Path, instance: &str, rotate: bool) {
    let bench = Bench::open(root, instance, Sink::Shard, &["s_rec"]).await;
    let turn = vec![
        llm(T, 5 * S),
        call("resource_queue", "c_ra", T + 5 * S, S, "ok"),
        call("tool_call", "c_ra", T + 6 * S, 2 * S, "backgrounded"),
        call("resource_queue", "c_rb", T + 8 * S, S, "backgrounded"),
        llm(T + 9 * S, 3 * S),
    ];
    expect_taken(&bench, "the turn before the reopen", turn, 5).await;
    let long_queue = call("resource_queue", "c_rb", T + 9 * S, 13 * HOUR, "ok");
    expect_taken(&bench, "path B's 13 h background queue", vec![long_queue], 8).await;
    let rows = raw_rows(&bench.store, FROM, TO).await;
    let queue: Vec<i64> = rows
        .iter()
        .filter(|(_, row)| row.call_id.as_deref() == Some("c_rb") && row.outcome == "ok")
        .map(|(_, row)| row.duration_ms)
        .collect();
    assert_eq!(queue, [SEGMENT_MAX_MS, SEGMENT_MAX_MS, HOUR], "the long queue is three rows in the log");
    if rotate {
        bench.store.rotate(LogKind::Telemetry).await.expect("seal the history into a cold shard");
    }
}

async fn after_reopen(root: &Path, instance: &str, rotate: bool) {
    before_reopen(root, instance, rotate).await;
    let bench = Bench::over(open_store(root, instance), Sink::Shard);
    if rotate {
        let cold = bench
            .store
            .read(ail_store::HotDb::Desk, |conn| {
                conn.query_row("SELECT COUNT(*) FROM shards WHERE log = 'telemetry' AND state = 'sealed'", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(ail_store::StoreError::from)
            })
            .await
            .expect("count the sealed shards");
        assert_eq!(cold, 1, "the history before the reopen is in a cold shard");
    }
    expect_refused(&bench, "a stage overlapping the history after the reopen", vec![llm(T + 11 * S, 2 * S)], 8).await;
    expect_taken(&bench, "a stage joining the history after the reopen", vec![llm(T + 12 * S, 2 * S)], 9).await;
    expect_taken(&bench, "path A's job joining the tool_call from before the reopen", vec![call("background_job", "c_ra", T + 8 * S, 30 * S, "ok")], 10).await;
    let segment_end = T + 9 * S + SEGMENT_MAX_MS;
    expect_refused(&bench, "path B's job at the end of one queue row", vec![call("background_job", "c_rb", segment_end, HOUR, "ok")], 10).await;
    let queue_end = T + 9 * S + 13 * HOUR;
    expect_taken(&bench, "path B's job at the end of the whole queue", vec![call("background_job", "c_rb", queue_end, HOUR, "ok")], 11).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_record_reads_back_the_history_after_a_reopen() {
    let root = temp_dir();
    after_reopen(root.path(), "dev-tel-record-reopen", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_record_reads_back_cold_shards_after_a_reopen() {
    let root = temp_dir();
    after_reopen(root.path(), "dev-tel-record-reopen-cold", true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_record_keeps_a_call_given_against_time_in_its_batch_after_a_reopen() {
    let root = temp_dir();
    let instance = "dev-tel-record-order";
    {
        let bench = Bench::open(root.path(), instance, Sink::Shard, &["s_rec", "s_old"]).await;
        let reversed = vec![
            call("tool_call", "c_rev", T + S, S, "backgrounded"),
            call("resource_queue", "c_rev", T, S, "ok"),
        ];
        expect_taken(&bench, "path A's first two stages given against time", reversed, 2).await;
        let order: Vec<(String, i64)> = raw_rows(&bench.store, FROM, TO)
            .await
            .into_iter()
            .map(|(_, row)| (row.kind, row.seq))
            .collect();
        assert_eq!(
            order,
            [("resource_queue".to_string(), 1), ("tool_call".to_string(), 2)],
            "the batch is written in time order"
        );
        let against_time = TelemetryBatch {
            spans: vec![
                in_session("s_old", call("tool_call", "c_old", T + S, S, "backgrounded")),
                in_session("s_old", call("resource_queue", "c_old", T, S, "ok")),
            ],
            points: Vec::new(),
        };
        ShardSink::new(bench.store.clone())
            .write(against_time)
            .await
            .expect("rows numbered against time, as the sink alone writes them");
    }
    let bench = Bench::over(open_store(root.path(), instance), Sink::Shard);
    let job = call("background_job", "c_rev", T + 2 * S, HOUR, "ok");
    expect_taken(&bench, "path A's job joining the tool_call after the reopen", vec![job], 5).await;
    let job = in_session("s_old", call("background_job", "c_old", T + 2 * S, HOUR, "ok"));
    expect_taken(&bench, "a job joining a tool_call stored with a lower seq than its queue", vec![job], 6).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_record_refuses_a_batch_whose_read_back_mounts_too_many_cold_shards() {
    let root = temp_dir();
    let config = StoreConfig {
        cold_shard_limit: 1,
        ..StoreConfig::new(root.path().join("data"), "dev-tel-record-limit")
    };
    let store = Store::open(config).expect("open the store");
    seed_sessions(&store, &["s_rec", "s_new"]).await;
    let bench = Bench::over(store, Sink::Shard);
    for start in [T, T + 2 * S] {
        bench.record(vec![llm(start, S)]).await.expect("a batch of the history");
        bench.store.rotate(LogKind::Telemetry).await.expect("seal the batch into a cold shard");
    }
    let err = bench
        .record(vec![in_session("s_new", llm(T + S / 2, S / 4))])
        .await
        .expect_err("the read-back needs two cold shards");
    assert_eq!(err.code(), "SHARD_LIMIT_EXCEEDED", "{err}");
    assert!(raw_rows(&bench.store, T + 10 * S, TO).await.is_empty(), "the refused batch writes no row");
}
