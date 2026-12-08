mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ail_store::{LogKind, PointEventRow, SpanRow, Store, TelemetryBatch};
use ail_telemetry::{
    DelegatedWait, Effort, LeafEffort, Panel, PanelBucket, PanelQuery, PointKind, SEGMENT_MAX_MS, ShardSink, SpanKind,
    SpanSink, Telemetry, TelemetryReader, Tokens, WaterfallBar, WaterfallSession, Window,
};
use ail_testkit::temp_dir;

use support::{open_store, raw_rows, seed_sessions, system_now};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const BUCKET: i64 = 30 * MINUTE;
const A: i64 = 1_767_225_600_000;
const B: i64 = A + 4 * HOUR;
const SESSION_A: &str = "s_slice_a";
const SESSION_B: &str = "s_slice_b";
const PARENT: &str = "s_slice_parent";
const LONG: &str = "s_slice_long";
const GOAL: &str = "g_slice";
const LONG_GOAL: &str = "g_slice_long";

fn span(session: &str, goal: &str, kind: &str, started_at_ms: i64, duration_ms: i64) -> SpanRow {
    SpanRow {
        session_id: session.to_string(),
        goal_id: Some(goal.to_string()),
        workflow_id: Some(format!("w_{goal}")),
        kind: kind.to_string(),
        precision: "exact".to_string(),
        started_at_ms,
        duration_ms,
        ended_at_ms: started_at_ms + duration_ms,
        outcome: "ok".to_string(),
        ..SpanRow::default()
    }
}

fn crossing_llm() -> SpanRow {
    SpanRow {
        input_tokens: Some(1_000),
        cache_read_tokens: Some(6_000),
        cache_write_tokens: Some(300),
        output_tokens: Some(900),
        reasoning_tokens: Some(300),
        cost_microusd: Some(9_000),
        ..span(SESSION_A, GOAL, "llm_call", A + 20 * MINUTE, 30 * MINUTE)
    }
}

fn instant_llm(at_ms: i64, input: i64, output: i64, cost: i64) -> SpanRow {
    SpanRow {
        input_tokens: Some(input),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        output_tokens: Some(output),
        cost_microusd: Some(cost),
        ..span(SESSION_B, GOAL, "llm_call", at_ms, 0)
    }
}

fn postmortem_llm() -> SpanRow {
    SpanRow {
        is_postmortem: true,
        input_tokens: Some(500),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        output_tokens: Some(100),
        cost_microusd: Some(1_000),
        ..span(SESSION_A, GOAL, "llm_call", A + 200 * MINUTE, 10 * MINUTE)
    }
}

fn first_batch() -> Vec<SpanRow> {
    vec![
        span(SESSION_B, GOAL, "tool_call", A - 10 * MINUTE, 10 * MINUTE),
        span(LONG, LONG_GOAL, "human_wait", A - 3 * HOUR, 10 * HOUR),
        crossing_llm(),
    ]
}

fn second_batch() -> Vec<SpanRow> {
    vec![
        instant_llm(A, 11, 7, 50),
        instant_llm(A + 60 * MINUTE, 13, 5, 70),
        instant_llm(B, 17, 3, 90),
        span(PARENT, GOAL, "sub_session_wait", A + 30 * MINUTE, 60 * MINUTE),
        span(PARENT, GOAL, "child_workflow_wait", A + 120 * MINUTE, 60 * MINUTE),
        span(SESSION_A, GOAL, "tool_call", A + 95 * MINUTE, 10 * MINUTE),
        span(SESSION_B, GOAL, "tool_call", A + 100 * MINUTE, 10 * MINUTE),
        span(SESSION_A, GOAL, "script_exec", A + 115 * MINUTE, 10 * MINUTE),
        postmortem_llm(),
    ]
}

fn point(at_ms: i64, kind: PointKind, goal: Option<&str>) -> PointEventRow {
    PointEventRow {
        at_ms,
        kind: kind.name().to_string(),
        goal_id: goal.map(str::to_string),
        workflow_id: None,
        session_id: None,
        detail: None,
    }
}

fn points() -> Vec<PointEventRow> {
    vec![
        point(A - MINUTE, PointKind::Restart, None),
        point(A + 45 * MINUTE, PointKind::Revise, Some(GOAL)),
        point(A + 100 * MINUTE, PointKind::GateReject, Some("g_other")),
        point(B, PointKind::Blocked, Some(GOAL)),
    ]
}

async fn sample(root: &Path, instance: &str) -> (Store, TelemetryReader) {
    let store = open_store(root, instance);
    seed_sessions(&store, &[SESSION_A, SESSION_B, PARENT, LONG]).await;
    let sink = Arc::new(ShardSink::new(store.clone()));
    let telemetry = Telemetry::new(sink.clone(), store.readonly(), system_now());
    let first = TelemetryBatch {
        spans: first_batch(),
        points: Vec::new(),
    };
    sink.write(first).await.expect("write the first batch");
    store.rotate(LogKind::Telemetry).await.expect("rotate between the batches");
    let second = TelemetryBatch {
        spans: second_batch(),
        points: points(),
    };
    sink.write(second).await.expect("write the second batch");
    let reader = telemetry.reader().clone();
    (store, reader)
}

async fn panel(reader: &TelemetryReader, from_ms: i64, to_ms: i64, goal: Option<&str>, postmortem: bool) -> Panel {
    let window = Window::new(from_ms, to_ms).expect("a window");
    let query = PanelQuery::new(window, BUCKET, goal.map(str::to_string), postmortem).expect("a panel query");
    reader.panel(query).await.expect("the panel")
}

fn kinds(entries: &[(SpanKind, i64)]) -> BTreeMap<SpanKind, i64> {
    entries.iter().copied().collect()
}

fn tokens(input: i64, cache_read: i64, cache_write: i64, output: i64, reasoning: Option<i64>, cost: Option<i64>) -> Tokens {
    Tokens {
        input,
        cache_read,
        cache_write,
        output,
        reasoning,
        cost_microusd: cost,
    }
}

fn leaves_ms(bucket: &PanelBucket) -> i64 {
    let leaves = &bucket.effort.leaves;
    leaves.active_compute_ms + leaves.async_background_ms + leaves.system_queue_wait_ms + leaves.human_wait_ms
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_panel_cuts_spans_at_half_open_bucket_edges_by_share() {
    let root = temp_dir();
    let (_store, reader) = sample(root.path(), "dev-tel-slice-cut").await;
    let goal = panel(&reader, A, B, Some(GOAL), false).await;
    assert_eq!(goal.buckets.len(), 8);
    for (index, bucket) in goal.buckets.iter().enumerate() {
        assert_eq!((bucket.from_ms, bucket.to_ms), (A + index as i64 * BUCKET, A + (index as i64 + 1) * BUCKET));
        assert_eq!(bucket.inflight, Effort::default(), "no in-flight part yet");
    }
    let [b0, b1, b2, ..] = goal.buckets.as_slice() else {
        panic!("eight buckets")
    };

    assert_eq!(b0.effort.kinds, kinds(&[(SpanKind::LlmCall, 10 * MINUTE)]), "10 of the 30 minutes; the tool_call ending at A adds nothing");
    assert_eq!(b1.effort.kinds, kinds(&[(SpanKind::LlmCall, 20 * MINUTE), (SpanKind::SubSessionWait, 30 * MINUTE)]));
    assert_eq!(
        b0.tokens,
        tokens(333 + 11, 2_000, 100, 300 + 7, Some(100), Some(3_000 + 50)),
        "a third of the crossing call plus the 0 ms call at the window start"
    );
    assert_eq!(b1.tokens, tokens(667, 4_000, 200, 600, Some(200), Some(6_000)), "the other two thirds");
    assert_eq!(b2.tokens, tokens(13, 0, 0, 5, None, Some(70)), "the 0 ms call on the bucket edge lands only in the later bucket");

    let window_input: i64 = goal.buckets.iter().map(|bucket| bucket.tokens.input).sum();
    assert_eq!(window_input, 1_000 + 11 + 13, "the 0 ms call at the window end belongs to the next window");
    let next = panel(&reader, B, B + HOUR, Some(GOAL), false).await;
    assert_eq!(next.buckets[0].tokens, tokens(17, 0, 0, 3, None, Some(90)));
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_adjacent_windows_add_up_to_the_joined_window() {
    let root = temp_dir();
    let (_store, reader) = sample(root.path(), "dev-tel-slice-adjacent").await;
    for goal in [None, Some(GOAL), Some(LONG_GOAL)] {
        let parts = [
            panel(&reader, A - HOUR, A, goal, false).await,
            panel(&reader, A, B, goal, false).await,
            panel(&reader, B, B + HOUR, goal, false).await,
        ];
        let joined = panel(&reader, A - HOUR, B + HOUR, goal, false).await;
        let stitched: Vec<PanelBucket> = parts.iter().flat_map(|part| part.buckets.clone()).collect();
        assert_eq!(stitched, joined.buckets, "goal {goal:?}: every bucket of the three windows matches the joined one");
    }

    let middle = panel(&reader, A, B, Some(GOAL), false).await;
    let tool_ms: i64 = middle.buckets.iter().filter_map(|bucket| bucket.effort.kinds.get(&SpanKind::ToolCall)).sum();
    assert_eq!(tool_ms, 20 * MINUTE, "the tool_call ending exactly at A counts zero in [A, B)");
    let before = panel(&reader, A - HOUR, A, Some(GOAL), false).await;
    assert_eq!(before.buckets[1].effort.kinds, kinds(&[(SpanKind::ToolCall, 10 * MINUTE)]), "it counts in [A - 1h, A)");

    let joined = panel(&reader, A - HOUR, B + HOUR, None, false).await;
    let sum = |pick: fn(&Tokens) -> i64| joined.buckets.iter().map(|bucket| pick(&bucket.tokens)).sum::<i64>();
    assert_eq!(sum(|tokens| tokens.input), 1_000 + 11 + 13 + 17, "each 0 ms call counts once");
    assert_eq!(sum(|tokens| tokens.cost_microusd.unwrap_or(0)), 9_000 + 50 + 70 + 90);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_delegated_waits_stand_apart_and_wall_stays_within_the_bucket() {
    let root = temp_dir();
    let (_store, reader) = sample(root.path(), "dev-tel-slice-stack").await;
    let goal = panel(&reader, A, B, Some(GOAL), false).await;

    let stacked: i64 = goal.buckets.iter().map(leaves_ms).sum();
    assert_eq!(stacked, 30 * MINUTE + 20 * MINUTE + 10 * MINUTE, "llm 30 min, tools 20 min, script 10 min");
    let delegated = goal.buckets.iter().fold(DelegatedWait::default(), |mut sum, bucket| {
        sum.sub_session_wait_ms += bucket.effort.delegated.sub_session_wait_ms;
        sum.child_workflow_wait_ms += bucket.effort.delegated.child_workflow_wait_ms;
        sum
    });
    assert_eq!(
        delegated,
        DelegatedWait {
            sub_session_wait_ms: 60 * MINUTE,
            child_workflow_wait_ms: 60 * MINUTE,
        },
        "the delegated waits show in their own column"
    );
    assert_eq!(goal.buckets[1].effort.leaves.active_compute_ms, 20 * MINUTE, "the sub_session_wait is not stacked");
    assert_eq!(goal.buckets[4].effort.kinds, kinds(&[(SpanKind::ScriptExec, 5 * MINUTE), (SpanKind::ChildWorkflowWait, 30 * MINUTE)]));

    let walls: Vec<i64> = goal.buckets.iter().map(|bucket| bucket.wall_ms).collect();
    assert_eq!(walls, [10, 20, 0, 20, 5, 0, 0, 0].map(|minutes| minutes * MINUTE), "the union of the clipped leaf stages");
    let global = panel(&reader, A, B, None, false).await;
    for bucket in goal.buckets.iter().chain(&global.buckets) {
        assert!(bucket.wall_ms <= bucket.to_ms - bucket.from_ms, "{bucket:?}");
    }
    assert!(global.buckets.iter().all(|bucket| bucket.wall_ms == BUCKET), "the 10 h wait keeps every bucket busy");

    assert_eq!(goal.buckets[6].effort, Effort::default(), "the postmortem call is left out by default");
    assert_eq!(goal.buckets[6].tokens, Tokens::default());
    let with_postmortem = panel(&reader, A, B, Some(GOAL), true).await;
    assert!(with_postmortem.include_postmortem);
    assert_eq!(with_postmortem.buckets[6].effort.kinds, kinds(&[(SpanKind::LlmCall, 10 * MINUTE)]));
    assert_eq!(with_postmortem.buckets[6].tokens, tokens(500, 0, 0, 100, None, Some(1_000)));
    for index in (0..8).filter(|index| *index != 6) {
        assert_eq!(with_postmortem.buckets[index], goal.buckets[index], "bucket {index} has no postmortem stage");
    }

    let revise = PointKind::Revise;
    assert_eq!(goal.points.iter().map(|point| (point.at_ms, point.kind)).collect::<Vec<_>>(), [(A + 45 * MINUTE, revise)]);
    assert_eq!(
        global.points.iter().map(|point| (point.at_ms, point.kind)).collect::<Vec<_>>(),
        [(A + 45 * MINUTE, revise), (A + 100 * MINUTE, PointKind::GateReject)],
        "the window's point events on the same axis, the one at B left for the next window"
    );
    assert!(!global.points_truncated);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_goal_waterfall_shows_a_split_stage_as_one_bar() {
    let root = temp_dir();
    let (store, reader) = sample(root.path(), "dev-tel-slice-waterfall").await;
    let long_rows: Vec<i64> = raw_rows(&store, A - 4 * HOUR, A + 8 * HOUR)
        .await
        .into_iter()
        .filter(|(_, row)| row.session_id == LONG)
        .map(|(_, row)| row.duration_ms)
        .collect();
    assert_eq!(long_rows, [SEGMENT_MAX_MS, 4 * HOUR], "the 10 h stage is stored as two segments");

    let waterfall = reader.goal_waterfall(LONG_GOAL).await.expect("the long goal's waterfall");
    assert_eq!(waterfall.goal_id, LONG_GOAL);
    assert!(!waterfall.truncated);
    assert_eq!(
        waterfall.sessions,
        [WaterfallSession {
            session_id: LONG.to_string(),
            workflow_id: Some(format!("w_{LONG_GOAL}")),
            effort: Effort {
                leaves: LeafEffort {
                    human_wait_ms: 10 * HOUR,
                    ..LeafEffort::default()
                },
                delegated: DelegatedWait::default(),
                kinds: kinds(&[(SpanKind::HumanWait, 10 * HOUR)]),
            },
            bars: vec![WaterfallBar {
                kind: SpanKind::HumanWait,
                started_at_ms: A - 3 * HOUR,
                ended_at_ms: A + 7 * HOUR,
                inflight: false,
            }],
        }],
        "one whole 10 h bar across the window start"
    );

    let waterfall = reader.goal_waterfall(GOAL).await.expect("the goal's waterfall");
    let lanes: Vec<(&str, Vec<(SpanKind, i64)>)> = waterfall
        .sessions
        .iter()
        .map(|session| {
            let bars = session.bars.iter().map(|bar| (bar.kind, bar.started_at_ms - A)).collect();
            (session.session_id.as_str(), bars)
        })
        .collect();
    assert_eq!(
        lanes,
        [
            (
                SESSION_B,
                vec![
                    (SpanKind::ToolCall, -10 * MINUTE),
                    (SpanKind::LlmCall, 0),
                    (SpanKind::LlmCall, 60 * MINUTE),
                    (SpanKind::ToolCall, 100 * MINUTE),
                    (SpanKind::LlmCall, 240 * MINUTE),
                ]
            ),
            (
                SESSION_A,
                vec![
                    (SpanKind::LlmCall, 20 * MINUTE),
                    (SpanKind::ToolCall, 95 * MINUTE),
                    (SpanKind::ScriptExec, 115 * MINUTE),
                ]
            ),
            (PARENT, vec![(SpanKind::SubSessionWait, 30 * MINUTE), (SpanKind::ChildWorkflowWait, 120 * MINUTE)]),
        ],
        "sessions in order of their first stage, bars in start order, the postmortem call left out"
    );
    let empty = reader.goal_waterfall("g_none").await.expect("a goal without stages");
    assert!(empty.sessions.is_empty() && !empty.truncated);
}
