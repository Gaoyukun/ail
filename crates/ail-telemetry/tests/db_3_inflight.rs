mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use ail_store::{HotDb, SpanRow, Store, StoreError};
use ail_telemetry::{
    DelegatedWait, Effort, GoalWaterfall, LeafEffort, Panel, PanelQuery, ShardSink, SpanKind, Telemetry, Tokens,
    WaterfallBar, Window,
};
use ail_testkit::{ManualClock, temp_dir};

use support::{now_of, open_store};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const BUCKET: i64 = 30 * MINUTE;
const A: i64 = 1_767_225_600_000;
const GOAL: &str = "g_inflight";
const OTHER_GOAL: &str = "g_inflight_other";
const ORCH: &str = "s_inflight_orch";
const QUEUED: &str = "s_inflight_queued";
const LLM: &str = "s_inflight_llm";
const SCRIPT: &str = "s_inflight_script";
const BLOCKED: &str = "s_inflight_blocked";
const HUMAN: &str = "s_inflight_human";
const POSTMORTEM: &str = "s_inflight_postmortem";
const IDLE: &str = "s_inflight_idle";

fn basics(goals: &[&str]) -> Vec<String> {
    let mut sql = vec![
        "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
         VALUES ('c1', 'fp-c1', 0, 'online', 'linux', 'x86_64', 'test', '[]', 0, 0)"
            .to_string(),
    ];
    for goal in goals {
        sql.push(format!(
            "INSERT INTO goals (id, kind, title, state, created_at) VALUES ('{goal}', 'Story', '{goal}', 'running', 0)"
        ));
    }
    sql
}

fn session(id: &str, goal: &str, harness: &str, status: &str, queued_at: Option<i64>) -> String {
    let interactive = i32::from(harness != "script-engine");
    let queued_at = queued_at.map_or("NULL".to_string(), |at| at.to_string());
    format!(
        "INSERT INTO sessions (id, owner, goal_id, role, permissions, harness, client, machine_set, interactive, cwd, \
         status, queued_at, schedulable, process_alive, created_at) \
         VALUES ('{id}', 'user', '{goal}', 'user', '[]', '{harness}', 'c1', '[]', {interactive}, '.', '{status}', {queued_at}, 0, 0, 0)"
    )
}

fn open_turn(session: &str, goal: &str, seq: i64, started_at: i64, postmortem: bool) -> String {
    format!(
        "INSERT INTO turns (id, session_id, seq, context_epoch, goal_id, trigger, is_postmortem, started_at, input) \
         VALUES ('t_{session}-{seq}', '{session}', {seq}, 0, '{goal}', 'user_message', {}, {started_at}, '{{\"blocks\":[]}}')",
        i32::from(postmortem)
    )
}

fn end_turn(session: &str, seq: i64, ended_at: i64) -> String {
    format!(
        "UPDATE turns SET ended_at = {ended_at}, outcome = 'completed', input = NULL, \
         transcript_shard = (SELECT id FROM shards WHERE log = 'transcripts' AND state = 'active') \
         WHERE id = 't_{session}-{seq}'"
    )
}

fn job(id: &str, session: &str, state: &str, created_at: i64, started_at: Option<i64>, ended_at: Option<i64>) -> String {
    let at = |value: Option<i64>| value.map_or("NULL".to_string(), |at| at.to_string());
    let exit_code = if state == "exited" { "0" } else { "NULL" };
    format!(
        "INSERT INTO background_jobs (id, session_id, client, call_id, command, state, exit_code, log_path, created_at, started_at, ended_at) \
         VALUES ('{id}', '{session}', 'c1', 'call-{id}', 'make', '{state}', {exit_code}, 'job-logs/{id}.log', {created_at}, {}, {})",
        at(started_at),
        at(ended_at)
    )
}

fn wait(session: &str, kind: &str, goal: &str, workflow: Option<&str>, started_at: i64) -> String {
    let workflow = workflow.map_or("NULL".to_string(), |id| format!("'{id}'"));
    format!(
        "INSERT INTO open_waits (session_id, kind, goal_id, workflow_id, started_at) \
         VALUES ('{session}', '{kind}', '{goal}', {workflow}, {started_at})"
    )
}

async fn desk(store: &Store, statements: Vec<String>) {
    store
        .write(HotDb::Desk, move |tx| {
            for sql in &statements {
                tx.execute(sql, [])?;
            }
            Ok::<_, StoreError>(())
        })
        .await
        .expect("write the desk.db state");
}

async fn everything_in_flight(store: &Store) {
    let mut sql = basics(&[GOAL, OTHER_GOAL]);
    sql.extend([
        session(ORCH, GOAL, "claude", "ready", None),
        session(QUEUED, GOAL, "claude", "queued", Some(A + 10 * MINUTE)),
        session(LLM, GOAL, "claude", "running", None),
        session(SCRIPT, GOAL, "script-engine", "running", None),
        session(BLOCKED, GOAL, "claude", "ready", None),
        session(HUMAN, OTHER_GOAL, "claude", "ready", None),
        session(POSTMORTEM, GOAL, "claude", "running", None),
        session(IDLE, GOAL, "claude", "ready", None),
        open_turn(LLM, GOAL, 1, A - 30 * MINUTE, false),
        end_turn(LLM, 1, A - 10 * MINUTE),
        open_turn(LLM, GOAL, 2, A + 20 * MINUTE, false),
        open_turn(SCRIPT, GOAL, 1, A + 50 * MINUTE, false),
        open_turn(POSTMORTEM, GOAL, 1, A + 60 * MINUTE, true),
        job("j_done", LLM, "exited", A - 50 * MINUTE, Some(A - 50 * MINUTE), Some(A - 40 * MINUTE)),
        job("j_running", LLM, "running", A + 5 * MINUTE, Some(A + 15 * MINUTE), None),
        job("j_queued", LLM, "queued", A + 40 * MINUTE, None, None),
        wait(ORCH, "child_workflow_wait", GOAL, Some("w_inflight_orch"), A),
        wait(BLOCKED, "blocked_wait", GOAL, None, A + 70 * MINUTE),
        wait(HUMAN, "human_wait", OTHER_GOAL, None, A - 2 * HOUR),
    ]);
    desk(store, sql).await;
}

fn open_telemetry(store: &Store, clock: &Arc<ManualClock>) -> Telemetry {
    Telemetry::new(Arc::new(ShardSink::new(store.clone())), store.readonly(), now_of(clock.clone()))
}

async fn panel(telemetry: &Telemetry, from_ms: i64, to_ms: i64, goal: Option<&str>, postmortem: bool) -> Panel {
    let window = Window::new(from_ms, to_ms).expect("a window");
    let query = PanelQuery::new(window, BUCKET, goal.map(str::to_string), postmortem).expect("a panel query");
    telemetry.reader().panel(query).await.expect("the panel")
}

async fn waterfall(telemetry: &Telemetry, goal: &str) -> GoalWaterfall {
    telemetry.reader().goal_waterfall(goal).await.expect("the goal waterfall")
}

fn minutes(entries: &[(SpanKind, i64)]) -> BTreeMap<SpanKind, i64> {
    entries.iter().map(|&(kind, count)| (kind, count * MINUTE)).collect()
}

fn bar(kind: SpanKind, started_at_ms: i64, ended_at_ms: i64, inflight: bool) -> WaterfallBar {
    WaterfallBar {
        kind,
        started_at_ms,
        ended_at_ms,
        inflight,
    }
}

fn llm_turn_span(started_at_ms: i64, duration_ms: i64) -> SpanRow {
    SpanRow {
        session_id: LLM.to_string(),
        goal_id: Some(GOAL.to_string()),
        turn_id: Some(format!("t_{LLM}-1")),
        turn_seq: Some(1),
        kind: "llm_call".to_string(),
        name: Some("claude".to_string()),
        precision: "exact".to_string(),
        started_at_ms,
        duration_ms,
        ended_at_ms: started_at_ms + duration_ms,
        outcome: "ok".to_string(),
        input_tokens: Some(1_200),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        output_tokens: Some(600),
        ..SpanRow::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_inflight_stages_count_from_their_desk_db_start_up_to_now() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-inflight-stages");
    everything_in_flight(&store).await;
    let clock = Arc::new(ManualClock::new(A + 100 * MINUTE));
    let telemetry = open_telemetry(&store, &clock);

    let global = panel(&telemetry, A, A + 4 * HOUR, None, false).await;
    assert_eq!(global.as_of_ms, A + 100 * MINUTE, "the in-flight part is cut at the clock's now");
    let expected = [
        minutes(&[
            (SpanKind::LlmCall, 10),
            (SpanKind::BackgroundJob, 15),
            (SpanKind::ResourceQueue, 20),
            (SpanKind::HumanWait, 30),
            (SpanKind::ChildWorkflowWait, 30),
        ]),
        minutes(&[
            (SpanKind::LlmCall, 30),
            (SpanKind::ScriptExec, 10),
            (SpanKind::BackgroundJob, 30),
            (SpanKind::ResourceQueue, 20 + 30),
            (SpanKind::HumanWait, 30),
            (SpanKind::ChildWorkflowWait, 30),
        ]),
        minutes(&[
            (SpanKind::LlmCall, 30),
            (SpanKind::ScriptExec, 30),
            (SpanKind::BackgroundJob, 30),
            (SpanKind::ResourceQueue, 30 + 30),
            (SpanKind::BlockedWait, 20),
            (SpanKind::HumanWait, 30),
            (SpanKind::ChildWorkflowWait, 30),
        ]),
        minutes(&[
            (SpanKind::LlmCall, 10),
            (SpanKind::ScriptExec, 10),
            (SpanKind::BackgroundJob, 10),
            (SpanKind::ResourceQueue, 10 + 10),
            (SpanKind::BlockedWait, 10),
            (SpanKind::HumanWait, 10),
            (SpanKind::ChildWorkflowWait, 10),
        ]),
    ];
    assert_eq!(global.buckets.len(), 8);
    for (index, bucket) in global.buckets.iter().enumerate() {
        let want = expected.get(index).cloned().unwrap_or_default();
        assert_eq!(bucket.inflight.kinds, want, "bucket {index}: each stage from its desk.db start, cut at now");
        assert_eq!(bucket.effort, bucket.inflight, "bucket {index}: nothing has landed, so the effort is all in flight");
        assert_eq!(bucket.tokens, Tokens::default(), "bucket {index}: in-flight stages carry no usage");
        let wall = [30, 30, 30, 10].get(index).copied().unwrap_or(0) * MINUTE;
        assert_eq!(bucket.wall_ms, wall, "bucket {index}: the human_wait covers the leaves up to now");
    }
    assert_eq!(
        global.buckets[0].inflight.leaves,
        LeafEffort {
            active_compute_ms: 10 * MINUTE,
            async_background_ms: 15 * MINUTE,
            system_queue_wait_ms: 20 * MINUTE,
            human_wait_ms: 30 * MINUTE,
        }
    );
    assert_eq!(
        global.buckets[0].inflight.delegated,
        DelegatedWait {
            sub_session_wait_ms: 0,
            child_workflow_wait_ms: 30 * MINUTE,
        }
    );

    let before = panel(&telemetry, A - HOUR, A, None, false).await;
    for bucket in &before.buckets {
        assert_eq!(
            bucket.inflight.kinds,
            minutes(&[(SpanKind::HumanWait, 30)]),
            "a window that ended before now cuts at its own end; ended turns and jobs are not in flight"
        );
    }

    let with_postmortem = panel(&telemetry, A, A + 4 * HOUR, None, true).await;
    let extra: Vec<i64> = with_postmortem
        .buckets
        .iter()
        .zip(&global.buckets)
        .map(|(with, without)| {
            let llm = |effort: &Effort| effort.kinds.get(&SpanKind::LlmCall).copied().unwrap_or(0);
            llm(&with.inflight) - llm(&without.inflight)
        })
        .collect();
    assert_eq!(
        extra,
        [0, 0, 30 * MINUTE, 10 * MINUTE, 0, 0, 0, 0],
        "the open postmortem turn counts only when the panel asks for postmortems"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_inflight_child_workflow_wait_stays_out_of_the_goal_stack() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-inflight-goal");
    everything_in_flight(&store).await;
    let clock = Arc::new(ManualClock::new(A + 100 * MINUTE));
    let telemetry = open_telemetry(&store, &clock);

    let goal = panel(&telemetry, A, A + 4 * HOUR, Some(GOAL), false).await;
    let b0 = &goal.buckets[0];
    assert_eq!(
        b0.inflight.kinds,
        minutes(&[
            (SpanKind::LlmCall, 10),
            (SpanKind::BackgroundJob, 15),
            (SpanKind::ResourceQueue, 20),
            (SpanKind::ChildWorkflowWait, 30),
        ]),
        "the other goal's human_wait is not in this goal"
    );
    assert_eq!(
        b0.inflight.leaves,
        LeafEffort {
            active_compute_ms: 10 * MINUTE,
            async_background_ms: 15 * MINUTE,
            system_queue_wait_ms: 20 * MINUTE,
            human_wait_ms: 0,
        },
        "the child_workflow_wait is not stacked into the leaves"
    );
    assert_eq!(b0.inflight.delegated.child_workflow_wait_ms, 30 * MINUTE, "it stands in the delegated column");
    assert_eq!(b0.wall_ms, 20 * MINUTE, "the wall starts with the queue at A+10, not with the child_workflow_wait at A");
    for (index, bucket) in goal.buckets.iter().enumerate() {
        assert_eq!(bucket.effort, bucket.inflight, "bucket {index}");
        let child = [30, 30, 30, 10].get(index).copied().unwrap_or(0) * MINUTE;
        assert_eq!(bucket.inflight.delegated.child_workflow_wait_ms, child, "bucket {index}");
    }

    let other = panel(&telemetry, A, A + 4 * HOUR, Some(OTHER_GOAL), false).await;
    assert_eq!(other.buckets[0].inflight.kinds, minutes(&[(SpanKind::HumanWait, 30)]));

    let shown = waterfall(&telemetry, GOAL).await;
    assert_eq!(shown.as_of_ms, A + 100 * MINUTE);
    assert!(!shown.truncated);
    let end = A + 100 * MINUTE;
    let lanes: Vec<(&str, Option<&str>, &[WaterfallBar], BTreeMap<SpanKind, i64>)> = shown
        .sessions
        .iter()
        .map(|lane| (lane.session_id.as_str(), lane.workflow_id.as_deref(), lane.bars.as_slice(), lane.effort.kinds.clone()))
        .collect();
    assert_eq!(
        lanes,
        [
            (
                ORCH,
                Some("w_inflight_orch"),
                &[bar(SpanKind::ChildWorkflowWait, A, end, true)][..],
                minutes(&[(SpanKind::ChildWorkflowWait, 100)]),
            ),
            (
                QUEUED,
                None,
                &[bar(SpanKind::ResourceQueue, A + 10 * MINUTE, end, true)][..],
                minutes(&[(SpanKind::ResourceQueue, 90)]),
            ),
            (
                LLM,
                None,
                &[
                    bar(SpanKind::BackgroundJob, A + 15 * MINUTE, end, true),
                    bar(SpanKind::LlmCall, A + 20 * MINUTE, end, true),
                    bar(SpanKind::ResourceQueue, A + 40 * MINUTE, end, true),
                ][..],
                minutes(&[(SpanKind::BackgroundJob, 85), (SpanKind::LlmCall, 80), (SpanKind::ResourceQueue, 60)]),
            ),
            (
                SCRIPT,
                None,
                &[bar(SpanKind::ScriptExec, A + 50 * MINUTE, end, true)][..],
                minutes(&[(SpanKind::ScriptExec, 50)]),
            ),
            (
                BLOCKED,
                None,
                &[bar(SpanKind::BlockedWait, A + 70 * MINUTE, end, true)][..],
                minutes(&[(SpanKind::BlockedWait, 30)]),
            ),
        ],
        "every open stage of the goal is an in-flight bar up to now; the postmortem turn stays out"
    );
    let orch = &shown.sessions[0].effort;
    assert_eq!(orch.leaves, LeafEffort::default(), "the orchestrator's child wait is no leaf effort");
    assert_eq!(orch.delegated.child_workflow_wait_ms, 100 * MINUTE);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_inflight_turn_counts_once_after_it_lands() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-inflight-landed");
    let mut sql = basics(&[GOAL]);
    sql.extend([
        session(LLM, GOAL, "claude", "running", None),
        open_turn(LLM, GOAL, 1, A + 20 * MINUTE, false),
    ]);
    desk(&store, sql).await;
    let clock = Arc::new(ManualClock::new(A + 50 * MINUTE));
    let telemetry = open_telemetry(&store, &clock);
    let llm = |effort: &Effort| effort.kinds.get(&SpanKind::LlmCall).copied().unwrap_or(0);

    let running = panel(&telemetry, A, A + 2 * HOUR, Some(GOAL), false).await;
    let in_flight: Vec<i64> = running.buckets.iter().map(|bucket| llm(&bucket.inflight)).collect();
    assert_eq!(in_flight, [10 * MINUTE, 20 * MINUTE, 0, 0], "the running turn counts up to now");

    clock.advance(30 * MINUTE);
    desk(&store, vec![end_turn(LLM, 1, A + 80 * MINUTE)]).await;
    let between = panel(&telemetry, A, A + 2 * HOUR, Some(GOAL), false).await;
    assert!(
        between.buckets.iter().all(|bucket| llm(&bucket.effort) == 0),
        "after desk.db closes the turn and before its span lands it counts nowhere, never twice: {between:?}"
    );

    telemetry
        .record(vec![llm_turn_span(A + 20 * MINUTE, 60 * MINUTE)], Vec::new())
        .await
        .expect("record the turn's span");
    clock.advance(20 * MINUTE);
    let landed = panel(&telemetry, A, A + 2 * HOUR, Some(GOAL), false).await;
    let effort: Vec<i64> = landed.buckets.iter().map(|bucket| llm(&bucket.effort)).collect();
    assert_eq!(effort, [10 * MINUTE, 30 * MINUTE, 20 * MINUTE, 0], "the landed span alone, not stretched to now");
    for bucket in &landed.buckets {
        assert_eq!(bucket.inflight, Effort::default(), "the ended turn is no longer in flight");
    }
    assert_eq!(landed.buckets.iter().map(|bucket| bucket.tokens.input).sum::<i64>(), 1_200);

    let shown = waterfall(&telemetry, GOAL).await;
    assert_eq!(shown.sessions.len(), 1);
    assert_eq!(
        shown.sessions[0].bars,
        [bar(SpanKind::LlmCall, A + 20 * MINUTE, A + 80 * MINUTE, false)],
        "one bar from the telemetry row"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_inflight_long_waits_resume_from_desk_db_after_a_restart() {
    let root = temp_dir();
    let instance = "dev-tel-inflight-restart";
    let store = open_store(root.path(), instance);
    let mut sql = basics(&[GOAL]);
    sql.extend([
        session(HUMAN, GOAL, "claude", "ready", None),
        session(BLOCKED, GOAL, "claude", "ready", None),
        wait(HUMAN, "human_wait", GOAL, None, A - 2 * HOUR),
        wait(BLOCKED, "blocked_wait", GOAL, None, A + 10 * MINUTE),
    ]);
    desk(&store, sql).await;
    let clock = Arc::new(ManualClock::new(A + 30 * MINUTE));
    let telemetry = open_telemetry(&store, &clock);
    let first = panel(&telemetry, A, A + 2 * HOUR, Some(GOAL), false).await;
    assert_eq!(
        first.buckets[0].inflight.kinds,
        minutes(&[(SpanKind::HumanWait, 30), (SpanKind::BlockedWait, 20)])
    );
    assert_eq!(first.buckets[1].inflight, Effort::default());
    drop(telemetry);
    drop(store);

    clock.advance(70 * MINUTE);
    let store = open_store(root.path(), instance);
    let telemetry = open_telemetry(&store, &clock);
    let reopened = panel(&telemetry, A, A + 2 * HOUR, Some(GOAL), false).await;
    let expected = [
        minutes(&[(SpanKind::HumanWait, 30), (SpanKind::BlockedWait, 20)]),
        minutes(&[(SpanKind::HumanWait, 30), (SpanKind::BlockedWait, 30)]),
        minutes(&[(SpanKind::HumanWait, 30), (SpanKind::BlockedWait, 30)]),
        minutes(&[(SpanKind::HumanWait, 10), (SpanKind::BlockedWait, 10)]),
    ];
    let kinds: Vec<BTreeMap<SpanKind, i64>> = reopened.buckets.iter().map(|bucket| bucket.inflight.kinds.clone()).collect();
    assert_eq!(kinds, expected, "the waits keep counting from their desk.db start across the restart, downtime included");

    let shown = waterfall(&telemetry, GOAL).await;
    let bars: Vec<(&str, &[WaterfallBar], i64)> = shown
        .sessions
        .iter()
        .map(|lane| (lane.session_id.as_str(), lane.bars.as_slice(), lane.effort.leaves.human_wait_ms + lane.effort.leaves.system_queue_wait_ms))
        .collect();
    assert_eq!(
        bars,
        [
            (HUMAN, &[bar(SpanKind::HumanWait, A - 2 * HOUR, A + 100 * MINUTE, true)][..], 220 * MINUTE),
            (BLOCKED, &[bar(SpanKind::BlockedWait, A + 10 * MINUTE, A + 100 * MINUTE, true)][..], 90 * MINUTE),
        ],
        "no time is lost: each wait lasts from its desk.db start to now"
    );
}
