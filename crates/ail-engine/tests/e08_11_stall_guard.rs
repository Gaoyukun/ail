mod support;

use ail_engine::zones::sessions::{
    IDLE_WAKE_TURNS_MAX, INVALID_REPORT, Note, SessionsCommand, ToolTiming, TurnInput, WAKE_AFTER_MAX_S, WAKE_REPORTS_MAX,
};
use ail_engine::zones::tools::ToolsCommand;
use ail_engine::zones::tools::jobs::{JOB_SILENT_MS, JobState, JobsCommand};
use ail_engine::{Actor, Command, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, goal_created, opened, script_end, script_input, tick_notes, turn_effect};

struct Node {
    workflow: String,
    session: String,
}

async fn node(bench: &Bench) -> (Node, String, TurnInput) {
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, workflow, session, _) = goal_created(&created);
    let (turn, script) = opened(bench, &session).await;
    (Node { workflow, session }, turn, script_input(script))
}

fn progress(wake_after_s: u64) -> Value {
    json!({ "state": "progress", "summary": "waiting on the build", "wake_after_s": wake_after_s })
}

async fn end(bench: &Bench, node: &Node, turn: &str, input: TurnInput, report: Value, tool_calls: usize) -> Outcome {
    let mut end = script_end(report);
    end.tool_spans = (0..tool_calls)
        .map(|i| ToolTiming {
            call_id: format!("call-{i}"),
            name: "run".to_string(),
            start_ms: 1,
            duration_ms: 2,
            outcome: "ok".to_string(),
        })
        .collect();
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: node.session.clone(),
                turn_id: turn.to_string(),
                input,
                end,
                inspected: None,
            }),
        )
        .await
        .expect("the turn end is applied")
}

async fn woken(bench: &Bench, after_s: i64) -> (String, TurnInput) {
    let due = bench.advance_and_tick(after_s * 1000).await;
    let (turn, input) = turn_effect(&due, "c2");
    assert_eq!(bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn).await, [[json!("wake")]]);
    (turn.to_string(), input.clone())
}

async fn counters(bench: &Bench, node: &Node) -> Vec<Value> {
    bench
        .rows("SELECT task_state, idle_wake_turns, wake_reports, wake_at FROM sessions WHERE id = ?1", &node.session)
        .await
        .remove(0)
}

fn guards(notes: &[Note]) -> Vec<(String, String, String, i64)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::StallGuard {
                session_id,
                workflow_id,
                rule,
                count,
            } => Some((session_id.clone(), workflow_id.clone(), rule.clone(), *count)),
            _ => None,
        })
        .collect()
}

async fn journaled(bench: &Bench, session_id: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT detail FROM journal WHERE kind = 'session.stall_guard' AND session_id = ?1 ORDER BY id",
            session_id,
        )
        .await
        .into_iter()
        .map(|row| serde_json::from_str(row[0].as_str().expect("a detail")).expect("JSON detail"))
        .collect()
}

fn alerts(notes: &[Note]) -> Vec<(String, String, i64)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::JobSilentAlert {
                job_id,
                session_id,
                silent_ms,
            } => Some((job_id.clone(), session_id.clone(), *silent_ms)),
            _ => None,
        })
        .collect()
}

async fn job(bench: &Bench, command: JobsCommand) -> Outcome {
    bench
        .apply(Actor::Client("c2".to_string()), Command::Tools(ToolsCommand::Jobs(command)))
        .await
        .expect("the client reports the job")
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_11_wake_after_s_over_1800_is_an_invalid_report() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-11-wake-max").await;
    let (node, turn, input) = node(&bench).await;

    let over = end(&bench, &node, &turn, input, progress(WAKE_AFTER_MAX_S + 1), 1).await;
    let (_, notes) = applied(&over);
    let rejected: Vec<(String, String)> = notes
        .iter()
        .filter_map(|note| match note {
            Note::ReportRejected { code, message, .. } => Some((code.clone(), message.clone())),
            _ => None,
        })
        .collect();
    let [(code, message)] = rejected.as_slice() else {
        panic!("one rejection: {notes:?}");
    };
    assert_eq!(code, INVALID_REPORT);
    assert!(message.contains("wake_after_s 1801 is over the limit of 1800"), "{message}");
    assert_eq!(counters(&bench, &node).await, [json!("active"), json!(0), json!(0), Value::Null]);

    let (retry, input) = turn_effect(&over, "c2");
    let (retry, input) = (retry.to_string(), input.clone());
    let at_limit = end(&bench, &node, &retry, input, progress(WAKE_AFTER_MAX_S), 1).await;
    assert!(guards(&applied(&at_limit).1).is_empty());
    let wake_at = bench.now() + 1_800_000;
    assert_eq!(counters(&bench, &node).await, [json!("active"), json!(0), json!(1), json!(wake_at)]);
    assert_eq!(bench.next_deadline().await, Some(wake_at));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_11_two_wake_turns_in_a_row_without_a_tool_call_turn_progress_into_blocked() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-11-idle").await;
    let (node, turn, input) = node(&bench).await;
    end(&bench, &node, &turn, input, progress(30), 0).await;
    assert_eq!(counters(&bench, &node).await[1], json!(0), "only a turn started by a wake counts");

    let (turn, input) = woken(&bench, 30).await;
    end(&bench, &node, &turn, input, progress(30), 0).await;
    assert_eq!(counters(&bench, &node).await[..2], [json!("active"), json!(1)]);
    let (turn, input) = woken(&bench, 30).await;
    end(&bench, &node, &turn, input, progress(30), 2).await;
    assert_eq!(counters(&bench, &node).await[..2], [json!("active"), json!(0)], "a tool call breaks the run");

    let (turn, input) = woken(&bench, 30).await;
    let first = end(&bench, &node, &turn, input, progress(30), 0).await;
    assert!(guards(&applied(&first).1).is_empty());
    assert_eq!(counters(&bench, &node).await[..2], [json!("active"), json!(1)]);
    let (turn, input) = woken(&bench, 30).await;
    let second = end(&bench, &node, &turn, input, progress(30), 0).await;
    let (_, notes) = applied(&second);
    assert_eq!(
        guards(&notes),
        [(node.session.clone(), node.workflow.clone(), "idle_wake_turns".to_string(), IDLE_WAKE_TURNS_MAX)]
    );
    assert!(
        notes.iter().all(|note| !matches!(note, Note::ReportRejected { .. })),
        "the guard turns the report, it does not reject it: {notes:?}"
    );
    assert_eq!(counters(&bench, &node).await, [json!("blocked"), json!(0), json!(5), Value::Null]);
    assert_eq!(journaled(&bench, &node.session).await, [json!({ "rule": "idle_wake_turns", "count": 2 })]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_11_the_ninth_progress_report_with_a_wake_turns_into_blocked() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-11-wakes").await;
    let (node, mut turn, mut input) = node(&bench).await;
    for count in 1..=WAKE_REPORTS_MAX {
        let ended = end(&bench, &node, &turn, input, progress(30), 1).await;
        assert!(guards(&applied(&ended).1).is_empty(), "report {count}");
        assert_eq!(counters(&bench, &node).await[..3], [json!("active"), json!(0), json!(count)]);
        (turn, input) = woken(&bench, 30).await;
    }

    let ninth = end(&bench, &node, &turn, input, progress(30), 1).await;
    let (_, notes) = applied(&ninth);
    assert_eq!(
        guards(&notes),
        [(node.session.clone(), node.workflow.clone(), "wake_reports".to_string(), WAKE_REPORTS_MAX + 1)]
    );
    assert_eq!(counters(&bench, &node).await, [json!("blocked"), json!(0), json!(9), Value::Null]);
    assert_eq!(journaled(&bench, &node.session).await, [json!({ "rule": "wake_reports", "count": 9 })]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_11_a_job_silent_for_30_minutes_reminds_its_session_once_per_silence() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-11-silent").await;
    let (_, session) = bench.chat_node("silent").await;
    let started = bench.now();
    job(
        &bench,
        JobsCommand::Started {
            job_id: "j1".to_string(),
            session_id: session.clone(),
            call_id: "call-j1".to_string(),
            command: "cargo test --workspace".to_string(),
            resource: None,
            state: JobState::Running,
            created_at: started,
        },
    )
    .await;
    let due = started + JOB_SILENT_MS;
    assert_eq!(bench.next_deadline().await, Some(due));

    let early = bench.advance_and_tick(due - 1 - bench.now()).await;
    assert!(tick_notes(&early).is_empty() && early.effects.is_empty(), "{:?}", early.effects);
    let alerted = bench.advance_and_tick(1).await;
    assert_eq!(alerts(&tick_notes(&alerted)), [("j1".to_string(), session.clone(), JOB_SILENT_MS)]);
    let (_, input) = turn_effect(&alerted, "c2");
    let [block] = input.blocks.as_slice() else {
        panic!("the reminder starts the idle session's next turn: {:?}", input.blocks);
    };
    assert_eq!((block.kind.as_str(), block.origin_kind.as_str()), ("system_info", "engine"), "{block:?}");
    assert_eq!(
        (&block.content["job_id"], &block.content["silent_ms"], &block.content["log_path"]),
        (&json!("j1"), &json!(JOB_SILENT_MS), &json!("job-logs/j1.log")),
        "{block:?}"
    );
    assert_eq!(
        bench.rows("SELECT state, silent_alert_at FROM background_jobs WHERE id = ?1", "j1").await,
        [[json!("running"), json!(due)]]
    );
    assert_eq!(bench.next_deadline().await, None, "one reminder per silence");
    let quiet = bench.advance_and_tick(JOB_SILENT_MS).await;
    assert!(alerts(&tick_notes(&quiet)).is_empty(), "{:?}", tick_notes(&quiet));

    let output = job(
        &bench,
        JobsCommand::Output {
            job_id: "j1".to_string(),
            offset: 0,
            len: 12,
        },
    )
    .await;
    assert!(output.effects.is_empty());
    let spoke = bench.now();
    assert_eq!(
        bench.rows("SELECT last_output_at, silent_alert_at FROM background_jobs WHERE id = ?1", "j1").await,
        [[json!(spoke), Value::Null]],
        "new output starts a new silence"
    );
    assert_eq!(bench.next_deadline().await, Some(spoke + JOB_SILENT_MS));
    let again = bench.advance_and_tick(JOB_SILENT_MS).await;
    assert_eq!(alerts(&tick_notes(&again)), [("j1".to_string(), session.clone(), JOB_SILENT_MS)]);
    assert!(again.effects.is_empty(), "the reminder waits for the running turn, it does not interrupt it: {:?}", again.effects);
    let inbox = bench
        .rows("SELECT kind, origin_kind FROM session_inbox WHERE session_id = ?1", &session)
        .await;
    assert_eq!(inbox, [[json!("wake"), json!("engine")]]);
}
