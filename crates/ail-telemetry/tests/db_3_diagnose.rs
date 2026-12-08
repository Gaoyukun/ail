mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ail_store::{LogKind, PointEventRow, SpanRow, Store};
use ail_telemetry::{
    CallSpan, DelegatedWait, DiagnoseTarget, LeafShare, NOT_FOUND, PointKind, Precision, SEGMENT_MAX_MS,
    SPIKE_BUCKETS, SPIKE_FACTOR, SPIKES_MAX, SUMMARY_SPIKES_MAX, ShardSink, SlowSpan, SpanKind, SpanOutcome,
    SpikeBucket, Tally, Telemetry, TelemetryReader, Window,
};
use ail_testkit::temp_dir;

use support::{open_store, raw_rows, seed_goal, seed_sessions, system_now};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const A: i64 = 1_767_225_600_000;
const GOAL: &str = "g_diag";
const WORKFLOW: &str = "w_diag";

fn span(session: &str, kind: &str, started_at_ms: i64, duration_ms: i64, outcome: &str) -> SpanRow {
    SpanRow {
        session_id: session.to_string(),
        goal_id: Some(GOAL.to_string()),
        workflow_id: Some(WORKFLOW.to_string()),
        kind: kind.to_string(),
        precision: "exact".to_string(),
        started_at_ms,
        duration_ms,
        ended_at_ms: started_at_ms + duration_ms,
        outcome: outcome.to_string(),
        ..SpanRow::default()
    }
}

fn named(span: SpanRow, name: &str) -> SpanRow {
    SpanRow {
        name: Some(name.to_string()),
        ..span
    }
}

fn called(span: SpanRow, call_id: &str, name: &str) -> SpanRow {
    SpanRow {
        call_id: Some(call_id.to_string()),
        ..named(span, name)
    }
}

fn in_workflow(span: SpanRow, workflow: &str) -> SpanRow {
    SpanRow {
        workflow_id: Some(workflow.to_string()),
        ..span
    }
}

fn point(at_ms: i64, kind: PointKind, workflow: Option<&str>, session: Option<&str>) -> PointEventRow {
    PointEventRow {
        at_ms,
        kind: kind.name().to_string(),
        goal_id: Some(GOAL.to_string()),
        workflow_id: workflow.map(str::to_string),
        session_id: session.map(str::to_string),
        detail: None,
    }
}

async fn telemetry(root: &Path, instance: &str, sessions: &[&str]) -> (Store, Telemetry) {
    let store = open_store(root, instance);
    seed_sessions(&store, sessions).await;
    let telemetry = Telemetry::new(Arc::new(ShardSink::new(store.clone())), store.readonly(), system_now());
    (store, telemetry)
}

fn window(from_ms: i64, to_ms: i64) -> Window {
    Window::new(from_ms, to_ms).expect("a window")
}

fn tally(stages: i64, total_ms: i64, outcomes: [i64; 5]) -> Tally {
    let [succeeded, failed, cancelled, backgrounded, interrupted] = outcomes;
    Tally {
        stages,
        total_ms,
        succeeded,
        failed,
        cancelled,
        backgrounded,
        interrupted,
    }
}

fn lengths(spans: &[SlowSpan]) -> Vec<(i64, Option<&str>, SpanOutcome)> {
    spans
        .iter()
        .map(|span| (span.duration_ms, span.call_id.as_deref(), span.outcome))
        .collect()
}

const RUN: &str = "s_diag_run";

fn shell_and_scripts() -> Vec<SpanRow> {
    vec![
        named(span(RUN, "resource_queue", A, 2 * MINUTE, "ok"), "core:script"),
        named(span(RUN, "script_exec", A + 2 * MINUTE, 5 * MINUTE, "ok"), "lint"),
        called(span(RUN, "resource_queue", A + 10 * MINUTE, MINUTE, "ok"), "c_a", "core:shell"),
        called(span(RUN, "tool_call", A + 11 * MINUTE, MINUTE, "backgrounded"), "c_a", "run"),
        called(span(RUN, "background_job", A + 12 * MINUTE, 28 * MINUTE, "ok"), "c_a", "cargo build"),
        called(span(RUN, "resource_queue", A + 15 * MINUTE, MINUTE, "backgrounded"), "c_b", "core:shell"),
        called(span(RUN, "resource_queue", A + 16 * MINUTE, 14 * MINUTE, "ok"), "c_b", "core:shell"),
        called(span(RUN, "background_job", A + 30 * MINUTE, 20 * MINUTE, "error"), "c_b", "pytest"),
        named(span(RUN, "script_exec", A + 20 * MINUTE, 4 * MINUTE, "interrupted_restart"), "deploy"),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_top_slow_keeps_scripts_shell_and_queues_apart_and_counts_neither_backgrounded_nor_restarts() {
    let root = temp_dir();
    let (_store, telemetry) = telemetry(root.path(), "dev-tel-diagnose-top", &[RUN]).await;
    telemetry.record(shell_and_scripts(), Vec::new()).await.expect("record the session");
    let top = telemetry.reader().top_slow(window(A, A + HOUR), 10).await.expect("the slowest");

    assert_eq!(
        lengths(&top.scripts),
        [(5 * MINUTE, None, SpanOutcome::Ok), (4 * MINUTE, None, SpanOutcome::InterruptedRestart)],
        "scripts rank apart from shell commands, without their 2 min queue"
    );
    assert_eq!(top.scripts[0].name.as_deref(), Some("lint"));
    assert_eq!(lengths(&top.tools), [(MINUTE, Some("c_a"), SpanOutcome::Backgrounded)]);
    assert_eq!(
        lengths(&top.jobs),
        [(28 * MINUTE, Some("c_a"), SpanOutcome::Ok), (20 * MINUTE, Some("c_b"), SpanOutcome::Error)],
        "path A's job joins its foreground tool_call by c_a; path B's job runs 20 min without the 15 min it queued"
    );
    assert_eq!(
        lengths(&top.queues),
        [
            (14 * MINUTE, Some("c_b"), SpanOutcome::Ok),
            (2 * MINUTE, None, SpanOutcome::Ok),
            (MINUTE, Some("c_a"), SpanOutcome::Ok),
            (MINUTE, Some("c_b"), SpanOutcome::Backgrounded),
        ],
        "queueing ranks on its own"
    );
    assert!(top.tools.iter().chain(&top.scripts).chain(&top.jobs).all(|span| span.kind != SpanKind::ResourceQueue));
    assert!(top.queues.iter().all(|span| span.kind == SpanKind::ResourceQueue));

    let expected: BTreeMap<SpanKind, Tally> = [
        (SpanKind::ScriptExec, tally(2, 9 * MINUTE, [1, 0, 0, 0, 1])),
        (SpanKind::ToolCall, tally(1, MINUTE, [0, 0, 0, 1, 0])),
        (SpanKind::BackgroundJob, tally(2, 48 * MINUTE, [1, 1, 0, 0, 0])),
        (SpanKind::ResourceQueue, tally(4, 18 * MINUTE, [3, 0, 0, 1, 0])),
    ]
    .into_iter()
    .collect();
    assert_eq!(top.tallies, expected);
    let shell = |pick: fn(&Tally) -> i64| pick(&top.tallies[&SpanKind::ToolCall]) + pick(&top.tallies[&SpanKind::BackgroundJob]);
    assert_eq!(
        (shell(|t| t.succeeded), shell(|t| t.failed)),
        (1, 1),
        "two shell commands, each counted once by the stage that ends it; the backgrounded tool_call is neither"
    );
    let script = &top.tallies[&SpanKind::ScriptExec];
    assert_eq!((script.succeeded, script.failed), (1, 0), "the script cut by a restart is neither a success nor a failure");

    let first = telemetry.reader().top_slow(window(A, A + HOUR), 1).await.expect("the slowest one");
    assert_eq!(lengths(&first.jobs), [(28 * MINUTE, Some("c_a"), SpanOutcome::Ok)]);
    assert_eq!((first.limit, first.queues.len(), first.tallies), (1, 1, top.tallies));
}

const ORCH: &str = "s_diag_orch";
const PARENT: &str = "s_diag_parent";
const CHILD: &str = "s_diag_child";
const NODE: &str = "w_diag_node";

fn epic() -> Vec<SpanRow> {
    vec![
        span(ORCH, "llm_call", A, 10 * MINUTE, "ok"),
        span(ORCH, "child_workflow_wait", A + 10 * MINUTE, 8 * HOUR, "ok"),
        in_workflow(span(PARENT, "llm_call", A + 20 * MINUTE, 5 * MINUTE, "ok"), NODE),
        in_workflow(span(PARENT, "sub_session_wait", A + 25 * MINUTE, 30 * MINUTE, "ok"), NODE),
        in_workflow(called(span(CHILD, "tool_call", A + 30 * MINUTE, 20 * MINUTE, "ok"), "c_child", "run"), NODE),
        in_workflow(span(CHILD, "human_wait", A + 50 * MINUTE, 10 * MINUTE, "ok"), NODE),
    ]
}

fn epic_points() -> Vec<PointEventRow> {
    vec![
        point(A + HOUR, PointKind::Revise, Some(NODE), Some(CHILD)),
        point(A + 2 * HOUR, PointKind::EngineFault, None, None),
        PointEventRow {
            goal_id: None,
            ..point(A + 3 * HOUR, PointKind::Restart, None, None)
        },
    ]
}

fn kinds_and_lengths(items: &[CallSpan]) -> Vec<(SpanKind, i64, Option<&str>)> {
    items.iter().map(|item| (item.kind, item.duration_ms, item.call_id.as_deref())).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_delegated_waits_show_in_session_calls_but_not_in_the_goal_leaf_share() {
    let root = temp_dir();
    let (store, telemetry) = telemetry(root.path(), "dev-tel-diagnose-epic", &[ORCH, PARENT, CHILD]).await;
    seed_goal(&store, GOAL, &[WORKFLOW, NODE]).await;
    telemetry.record(epic(), epic_points()).await.expect("record the epic");
    let reader = telemetry.reader();

    let orch = reader.session_calls(ORCH, None, 200).await.expect("the orchestrator's calls");
    assert_eq!(
        kinds_and_lengths(&orch.items),
        [(SpanKind::LlmCall, 10 * MINUTE, None), (SpanKind::ChildWorkflowWait, 8 * HOUR, None)],
        "the 8 h wait on the child workflow shows whole, not as its 6 h and 2 h segments"
    );
    assert_eq!(orch.next_cursor, None);
    let parent = reader.session_calls(PARENT, None, 200).await.expect("the parent's calls");
    assert_eq!(
        kinds_and_lengths(&parent.items),
        [(SpanKind::LlmCall, 5 * MINUTE, None), (SpanKind::SubSessionWait, 30 * MINUTE, None)]
    );

    let goal = reader.diagnose(DiagnoseTarget::Goal(GOAL.to_string())).await.expect("the goal's diagnosis");
    assert_eq!(goal.target, DiagnoseTarget::Goal(GOAL.to_string()));
    assert_eq!(
        goal.effort.delegated,
        DelegatedWait {
            sub_session_wait_ms: 30 * MINUTE,
            child_workflow_wait_ms: 8 * HOUR,
        }
    );
    assert_eq!(goal.effort.leaves.active_compute_ms, 35 * MINUTE);
    assert_eq!(goal.effort.leaves.human_wait_ms, 10 * MINUTE);
    assert_eq!(
        goal.leaf_share,
        Some(LeafShare {
            active_compute: 0.778,
            async_background: 0.0,
            system_queue_wait: 0.0,
            human_wait: 0.222,
        }),
        "35 of the 45 leaf minutes compute and 10 wait for a human; the delegated waits are not in the share"
    );
    let necks: Vec<(SpanKind, Option<&str>, i64, i64, i64)> = goal
        .bottlenecks
        .iter()
        .map(|neck| (neck.kind, neck.name.as_deref(), neck.count, neck.total_ms, neck.max_ms))
        .collect();
    assert_eq!(
        necks,
        [
            (SpanKind::ToolCall, Some("run"), 1, 20 * MINUTE, 20 * MINUTE),
            (SpanKind::LlmCall, None, 2, 15 * MINUTE, 10 * MINUTE),
            (SpanKind::HumanWait, None, 1, 10 * MINUTE, 10 * MINUTE),
        ]
    );
    assert!(goal.spikes.len() <= SUMMARY_SPIKES_MAX);
    assert!(goal.spikes.iter().all(|spike| spike.kind.class().is_leaf()), "{:?}", goal.spikes);
    assert_eq!(
        goal.events,
        [(PointKind::Revise, 1), (PointKind::EngineFault, 1)].into_iter().collect(),
        "the restart belongs to no goal"
    );

    let node = reader.diagnose(DiagnoseTarget::Workflow(NODE.to_string())).await.expect("the node's diagnosis");
    assert_eq!(node.effort.leaves.active_compute_ms, 25 * MINUTE);
    assert_eq!(node.effort.delegated.sub_session_wait_ms, 30 * MINUTE);
    assert_eq!(node.effort.delegated.child_workflow_wait_ms, 0);
    assert_eq!(node.events, [(PointKind::Revise, 1)].into_iter().collect());

    let session = reader.diagnose(DiagnoseTarget::Session(PARENT.to_string())).await.expect("the parent's diagnosis");
    assert_eq!(session.effort.delegated.sub_session_wait_ms, 30 * MINUTE, "the single session view shows its wait");
    assert_eq!(session.leaf_share.map(|share| share.active_compute), Some(1.0));
    assert_eq!(session.events, BTreeMap::new());
    let child = reader.diagnose(DiagnoseTarget::Session(CHILD.to_string())).await.expect("the child's diagnosis");
    assert_eq!(child.events, [(PointKind::Revise, 1)].into_iter().collect());

    for target in [
        DiagnoseTarget::Goal("g_missing".to_string()),
        DiagnoseTarget::Workflow("w_missing".to_string()),
        DiagnoseTarget::Session("s_missing".to_string()),
    ] {
        let err = reader.diagnose(target.clone()).await.expect_err("an unknown target");
        assert_eq!(err.code(), NOT_FOUND, "{target:?}: {err}");
        assert!(err.to_string().contains(target.id()), "{err}");
    }
    let err = reader.session_calls("s_missing", None, 10).await.expect_err("an unknown session");
    assert_eq!(err.code(), NOT_FOUND, "{err}");
}

const LONG: &str = "s_diag_long";

fn long_jobs() -> Vec<SpanRow> {
    vec![
        called(span(LONG, "tool_call", A - 7 * HOUR - MINUTE, MINUTE, "backgrounded"), "c_long", "run"),
        called(span(LONG, "background_job", A - 7 * HOUR, 10 * HOUR, "ok"), "c_long", "nightly build"),
        called(span(LONG, "tool_call", A + 10 * MINUTE, MINUTE, "backgrounded"), "c_soak", "run"),
        called(span(LONG, "background_job", A + 11 * MINUTE, 7 * HOUR, "timeout"), "c_soak", "soak"),
        called(span(LONG, "tool_call", A + HOUR, MINUTE, "backgrounded"), "c_short", "run"),
        called(span(LONG, "background_job", A + HOUR + MINUTE, 59 * MINUTE, "ok"), "c_short", "short build"),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_a_job_across_the_window_start_ranks_whole_and_a_cut_timeout_counts_once() {
    let root = temp_dir();
    let (store, telemetry) = telemetry(root.path(), "dev-tel-diagnose-long", &[LONG]).await;
    telemetry.record(long_jobs(), Vec::new()).await.expect("record the jobs");
    let reader = telemetry.reader();
    let (from, to) = (A, A + 12 * HOUR);

    let rows = raw_rows(&store, from - 8 * HOUR, to).await;
    let segments = |call: &str| rows.iter().filter(|(_, row)| row.call_id.as_deref() == Some(call)).count();
    assert_eq!((segments("c_long"), segments("c_soak")), (3, 3), "each long job is cut into two rows beside its tool_call");
    let window_timeouts = rows
        .iter()
        .filter(|(_, row)| row.outcome == "timeout" && row.started_at_ms < to && row.ended_at_ms > from)
        .count();
    assert_eq!(window_timeouts, 2, "counting rows would see the timeout twice");

    let top = reader.top_slow(window(from, to), 10).await.expect("the slowest");
    assert_eq!(
        top.jobs.iter().map(|job| (job.call_id.as_deref(), job.started_at_ms, job.duration_ms)).collect::<Vec<_>>(),
        [
            (Some("c_long"), A - 7 * HOUR, 10 * HOUR),
            (Some("c_soak"), A + 11 * MINUTE, 7 * HOUR),
            (Some("c_short"), A + HOUR + MINUTE, 59 * MINUTE),
        ],
        "the 10 h job that started before the window ranks by its whole 10 h, not the 3 h inside"
    );
    assert_eq!(top.tallies[&SpanKind::BackgroundJob], tally(3, 17 * HOUR + 59 * MINUTE, [2, 1, 0, 0, 0]));
    let first = reader.top_slow(window(from, to), 1).await.expect("the slowest one");
    assert_eq!(first.jobs.iter().map(|job| job.duration_ms).collect::<Vec<_>>(), [10 * HOUR]);

    let anomalies = reader.anomalies(window(from, to)).await.expect("the anomalies");
    assert_eq!(
        anomalies.outcomes,
        [(SpanKind::BackgroundJob, [(SpanOutcome::Timeout, 1)].into_iter().collect())].into_iter().collect(),
        "the cut timeout counts once; backgrounded tool_calls are no anomaly"
    );
}

const BURST: &str = "s_diag_burst";

#[tokio::test(flavor = "multi_thread")]
async fn db_3_anomalies_list_window_points_and_buckets_three_times_over_the_mean() {
    let root = temp_dir();
    let (_store, telemetry) = telemetry(root.path(), "dev-tel-diagnose-spikes", &[BURST]).await;
    let spans = vec![
        span(BURST, "llm_call", A - 30 * MINUTE, 48 * MINUTE, "ok"),
        named(span(BURST, "tool_call", A + 18 * MINUTE, 3 * MINUTE, "error"), "run"),
        span(BURST, "llm_call", A + 21 * MINUTE, 27 * MINUTE, "cancelled"),
        span(BURST, "human_wait", A + 48 * MINUTE, 10 * MINUTE, "ok"),
    ];
    let points = vec![
        point(A - MINUTE, PointKind::Restart, None, None),
        point(A, PointKind::GateReject, None, None),
        point(A + 47 * MINUTE, PointKind::Blocked, None, None),
        point(A + 48 * MINUTE, PointKind::Reassign, None, None),
    ];
    telemetry.record(spans, points).await.expect("record the burst");
    let anomalies = telemetry.reader().anomalies(window(A, A + 48 * MINUTE)).await.expect("the anomalies");

    assert_eq!(anomalies.bucket_ms, MINUTE, "48 minutes make {SPIKE_BUCKETS} buckets of a minute");
    assert_eq!(
        anomalies.points.iter().map(|point| (point.at_ms, point.kind)).collect::<Vec<_>>(),
        [(A, PointKind::GateReject), (A + 47 * MINUTE, PointKind::Blocked)],
        "the half-open window keeps the point at its start and drops the one at its end"
    );
    assert!(!anomalies.points_truncated);
    let tool_spike = |minute: i64| SpikeBucket {
        from_ms: A + minute * MINUTE,
        to_ms: A + (minute + 1) * MINUTE,
        kind: SpanKind::ToolCall,
        effort_ms: MINUTE,
        baseline_ms: 3 * MINUTE / SPIKE_BUCKETS,
    };
    assert_eq!(
        anomalies.spikes,
        [tool_spike(18), tool_spike(19), tool_spike(20)],
        "the 3 min tool_call is {SPIKE_FACTOR} times its mean or more in each of its minutes; the llm_call fills every minute and never spikes"
    );
    assert!(anomalies.spikes.len() <= SPIKES_MAX);
    assert_eq!(
        anomalies.outcomes,
        [
            (SpanKind::LlmCall, [(SpanOutcome::Cancelled, 1)].into_iter().collect()),
            (SpanKind::ToolCall, [(SpanOutcome::Error, 1)].into_iter().collect()),
        ]
        .into_iter()
        .collect()
    );
}

const PAGE: &str = "s_diag_page";

fn page_first_batch() -> Vec<SpanRow> {
    vec![
        called(span(PAGE, "tool_call", A, MINUTE, "ok"), "c_page_1", "read"),
        span(PAGE, "human_wait", A + MINUTE, 14 * HOUR, "ok"),
    ]
}

fn page_second_batch() -> Vec<SpanRow> {
    vec![
        SpanRow {
            turn_id: Some("t_page-1".to_string()),
            turn_seq: Some(1),
            input_tokens: Some(10),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            output_tokens: Some(5),
            precision: "acp_event".to_string(),
            ..span(PAGE, "llm_call", A + 15 * HOUR, 5 * MINUTE, "ok")
        },
        span(PAGE, "blocked_wait", A + 15 * HOUR + 5 * MINUTE, 7 * HOUR, "ok"),
        SpanRow {
            batch_id: Some("b_page".to_string()),
            turn_id: Some("t_page-2".to_string()),
            turn_seq: Some(2),
            ..called(span(PAGE, "tool_call", A + 22 * HOUR + 6 * MINUTE, MINUTE, "error"), "c_page_2", "run")
        },
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_session_calls_page_whole_stages_one_by_one_across_a_rotation() {
    let root = temp_dir();
    let (store, telemetry) = telemetry(root.path(), "dev-tel-diagnose-page", &[PAGE]).await;
    telemetry.record(page_first_batch(), Vec::new()).await.expect("record the first batch");
    store.rotate(LogKind::Telemetry).await.expect("rotate between the batches");
    telemetry.record(page_second_batch(), Vec::new()).await.expect("record the second batch");
    let reader = telemetry.reader();

    let rows = raw_rows(&store, A - HOUR, A + 2 * 24 * HOUR).await;
    let placed: Vec<(i64, i64)> = rows.iter().map(|(shard, row)| (row.seq, *shard)).collect();
    assert_eq!(placed.len(), 8, "the 14 h wait is 3 rows and the 7 h wait 2: {placed:?}");
    assert_ne!(rows[3].0, rows[4].0, "the rotation puts seqs 1-4 and 5-8 in different shards: {placed:?}");
    assert!(rows.iter().all(|(_, row)| row.duration_ms <= SEGMENT_MAX_MS));

    let mut cursor = None;
    let mut pages = Vec::new();
    loop {
        let page = reader.session_calls(PAGE, cursor, 1).await.expect("a page");
        assert_eq!(page.session_id, PAGE);
        pages.push((page.items.iter().map(|item| (item.seq, item.kind, item.duration_ms)).collect::<Vec<_>>(), page.next_cursor));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
        assert!(pages.len() < 10, "the pages end: {pages:?}");
    }
    assert_eq!(
        pages,
        [
            (vec![(1, SpanKind::ToolCall, MINUTE)], Some(1)),
            (vec![(2, SpanKind::HumanWait, 14 * HOUR)], Some(4)),
            (vec![(5, SpanKind::LlmCall, 5 * MINUTE)], Some(5)),
            (vec![(6, SpanKind::BlockedWait, 7 * HOUR)], Some(7)),
            (vec![(8, SpanKind::ToolCall, MINUTE)], None),
        ],
        "each long wait comes whole on one page and the cursor goes on past its last segment"
    );

    let all = reader.session_calls(PAGE, None, 200).await.expect("one page of everything");
    assert_eq!(all.next_cursor, None);
    let wait = &all.items[1];
    assert_eq!((wait.call_id.as_deref(), wait.ended_at_ms), (None, A + MINUTE + 14 * HOUR), "the segment tag stays inside");
    let llm = &all.items[2];
    assert_eq!(
        (llm.turn_id.as_deref(), llm.turn_seq, llm.precision, llm.input_tokens, llm.output_tokens),
        (Some("t_page-1"), Some(1), Precision::AcpEvent, Some(10), Some(5))
    );
    let tool = &all.items[4];
    assert_eq!(
        (tool.call_id.as_deref(), tool.batch_id.as_deref(), tool.turn_seq, tool.outcome),
        (Some("c_page_2"), Some("b_page"), Some(2), SpanOutcome::Error)
    );
    let middle = reader.session_calls(PAGE, Some(1), 2).await.expect("two from the first cursor");
    assert_eq!(middle.items.iter().map(|item| item.seq).collect::<Vec<_>>(), [2, 5]);
    assert_eq!(middle.next_cursor, Some(5));
    let empty = reader.session_calls(PAGE, Some(8), 5).await.expect("past the end");
    assert_eq!((empty.items.len(), empty.next_cursor), (0, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_reader_refuses_empty_pages_and_diagnoses_a_quiet_session() {
    let root = temp_dir();
    let (_store, telemetry) = telemetry(root.path(), "dev-tel-diagnose-zero", &[PAGE]).await;
    let reader: &TelemetryReader = telemetry.reader();
    let err = reader.session_calls(PAGE, None, 0).await.expect_err("an empty page");
    assert_eq!(err.code(), ail_telemetry::INVALID_ARGUMENT, "{err}");
    let err = reader.top_slow(window(A, A + HOUR), 0).await.expect_err("an empty top");
    assert_eq!(err.code(), ail_telemetry::INVALID_ARGUMENT, "{err}");
    let quiet = reader.diagnose(DiagnoseTarget::Session(PAGE.to_string())).await.expect("a quiet session");
    assert_eq!((quiet.leaf_share, quiet.bottlenecks.len(), quiet.spikes.len()), (None, 0, 0));
}
