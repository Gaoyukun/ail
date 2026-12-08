mod support;

use ail_engine::zones::sessions::{INVALID_REPORT, Note, SessionsCommand, TurnInput};
use ail_engine::{Actor, Command, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, goal_created, opened, script_end, script_input, transitions, turn_effect};

struct Node {
    goal: String,
    workflow: String,
    session: String,
}

async fn node(bench: &Bench) -> (Node, String, TurnInput) {
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (goal, workflow, session, _) = goal_created(&created);
    let (turn, script) = opened(bench, &session).await;
    (Node { goal, workflow, session }, turn, script_input(script))
}

async fn end(bench: &Bench, node: &Node, turn: &str, input: TurnInput, report: Option<Value>) -> Outcome {
    let mut end = script_end(Value::Null);
    end.report = report;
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

fn rejected(notes: &[Note]) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::ReportRejected { code, message, .. } => Some((code.clone(), message.clone())),
            _ => None,
        })
        .collect()
}

async fn session(bench: &Bench, node: &Node) -> Vec<Value> {
    bench
        .rows("SELECT status, task_state, report_rejections, error FROM sessions WHERE id = ?1", &node.session)
        .await
        .remove(0)
}

fn bounced(outcome: &Outcome, code: &str) -> (String, TurnInput) {
    let (turn, input) = turn_effect(outcome, "c2");
    let [block] = input.blocks.as_slice() else {
        panic!("the bounce is the only input of the next turn: {:?}", input.blocks);
    };
    assert_eq!((block.kind.as_str(), block.origin_kind.as_str()), ("event_envelope", "engine"), "{block:?}");
    assert_eq!(block.content["code"], json!(code), "{block:?}");
    assert!(
        block.content["text"]
            .as_str()
            .is_some_and(|text| text.contains("another rejection fails this node")),
        "{block:?}"
    );
    (turn.to_string(), input.clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_9_a_turn_without_a_report_is_bounced_once_and_the_corrected_report_lands() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-9-missing").await;
    let (node, turn, input) = node(&bench).await;

    let missed = end(&bench, &node, &turn, input, None).await;
    let (_, notes) = applied(&missed);
    let [(code, _)] = rejected(&notes).try_into().expect("one rejection");
    assert_eq!(code, INVALID_REPORT);
    assert!(transitions(&notes).is_empty(), "the first rejection moves nothing: {notes:?}");
    assert_eq!(session(&bench, &node).await, [json!("running"), json!("active"), json!(1), Value::Null]);
    let (retry, input) = bounced(&missed, INVALID_REPORT);

    let fixed = end(&bench, &node, &retry, input, Some(json!({ "state": "done", "summary": "checked" }))).await;
    assert!(rejected(&applied(&fixed).1).is_empty(), "{:?}", applied(&fixed).1);
    assert_eq!(session(&bench, &node).await, [json!("ready"), json!("done"), json!(0), Value::Null]);
    assert_eq!(bench.workflow(&node.workflow).await["state"], json!("done"));
    assert_eq!(bench.goal(&node.goal).await["state"], json!("completed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_9_only_a_second_rejection_in_a_row_fails_the_node() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-9-twice").await;
    let (node, turn, input) = node(&bench).await;
    let bad = json!({ "state": "done" });

    let first = end(&bench, &node, &turn, input, Some(bad.clone())).await;
    let (retry, input) = bounced(&first, INVALID_REPORT);
    let waiting = json!({ "state": "progress", "summary": "waiting on the build", "wake_after_s": 30 });
    let accepted = end(&bench, &node, &retry, input, Some(waiting)).await;
    assert!(rejected(&applied(&accepted).1).is_empty());
    assert_eq!(
        session(&bench, &node).await,
        [json!("ready"), json!("active"), json!(0), Value::Null],
        "an accepted report clears the count"
    );

    let due = bench.advance_and_tick(30_000).await;
    let (woken, input) = turn_effect(&due, "c2");
    let (woken, input) = (woken.to_string(), input.clone());
    let second = end(&bench, &node, &woken, input, Some(bad.clone())).await;
    assert!(transitions(&applied(&second).1).is_empty(), "the count starts again after an accepted report");
    let (retry, input) = bounced(&second, INVALID_REPORT);
    assert_eq!(session(&bench, &node).await[..3], [json!("running"), json!("active"), json!(1)]);

    let third = end(&bench, &node, &retry, input, Some(bad)).await;
    let (_, notes) = applied(&third);
    let [(code, message)] = rejected(&notes).try_into().expect("one rejection");
    assert!(third.effects.is_empty(), "a failed node is not bounced again: {:?}", third.effects);
    assert_eq!(
        transitions(&notes),
        [
            "workflow running->failed by report_rejected".to_string(),
            format!("goal running->failed by workflow {} failed", node.workflow),
        ]
    );
    assert_eq!(
        session(&bench, &node).await,
        [json!("failed"), json!("active"), json!(2), json!(format!("{code}: {message}"))]
    );
    let journaled = bench
        .rows(
            "SELECT COUNT(*) FROM journal WHERE kind = 'workflow.report_rejected' AND session_id = ?1",
            &node.session,
        )
        .await;
    assert_eq!(journaled, [[json!(3)]]);
}
