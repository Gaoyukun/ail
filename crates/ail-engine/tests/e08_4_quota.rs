mod support;

use ail_engine::zones::sessions::{
    Block, InputBlock, SessionsCommand, SessionsEffect, StartBy, TurnEnd, TurnFailure, TurnInput,
};
use ail_engine::{Actor, Command, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, only_effect, turn_effect};

const NODE: &str = "c2";
const LIMIT: &str = "usage limit reached; resets at 5pm";
const MINUTE: i64 = 60_000;

fn turn(outcome: &Outcome) -> (String, TurnInput) {
    let (turn_id, input) = turn_effect(outcome, NODE);
    (turn_id.to_string(), input.clone())
}

async fn post(bench: &Bench, id: &str, text: &str) -> Outcome {
    bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: id.to_string(),
                by: StartBy::WorkflowSend,
                origin_kind: "architect".to_string(),
                body: json!({ "text": text }),
            }),
        )
        .await
        .expect("the architect's message is posted")
}

async fn end(bench: &Bench, id: &str, turn_id: &str, input: TurnInput, text: &str, report: Option<Value>) -> Outcome {
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                inspected: None,
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: text.chars().take(40).collect(),
                        content: json!({ "text": text }),
                    }],
                    raw: text.to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report,
                    duration_ms: 5,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn end is applied")
}

async fn fail(bench: &Bench, id: &str, turn_id: &str, input: TurnInput, tail: &str) -> Outcome {
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                failure: TurnFailure {
                    code: "AGENT_ERROR".to_string(),
                    message: "the provider said no".to_string(),
                    reason: None,
                    exit_code: None,
                    signal: None,
                    output_tail: tail.to_string(),
                    duration_ms: Some(4),
                    process_alive: Some(true),
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn failure is applied")
}

async fn quota(bench: &Bench, id: &str) -> Vec<Value> {
    bench
        .rows("SELECT status, error, quota_retry_at, quota_retries FROM sessions WHERE id = ?1", id)
        .await
        .remove(0)
}

fn backed_off(retry_at: i64, retries: i64) -> Vec<Value> {
    vec![json!("failed"), json!(format!("QUOTA_EXHAUSTED: {LIMIT}")), json!(retry_at), json!(retries)]
}

fn progress() -> Value {
    json!({ "state": "progress", "summary": "m1 is built", "wake_after_s": 30 })
}

fn resumed(input: &TurnInput, original: &[InputBlock], turn_id: &str, trigger: &str) {
    let [head @ .., note] = input.blocks.as_slice() else {
        panic!("no blocks: {input:?}");
    };
    assert_eq!(head, original, "the failed turn's input is sent again");
    assert_eq!((note.kind.as_str(), note.origin_kind.as_str()), ("system_info", "engine"), "{note:?}");
    assert_eq!(
        (&note.content["turn_id"], &note.content["why"]),
        (&json!(turn_id), &json!({ "trigger": trigger, "error": format!("QUOTA_EXHAUSTED: {LIMIT}") }))
    );
}

async fn closed(bench: &Bench, id: &str) -> Outcome {
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: id.to_string(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("the client reports the agent closed")
}

async fn cold(bench: &Bench, id: &str, outcome: &Outcome) -> (String, TurnInput) {
    let external = bench.rows("SELECT external_session_id FROM sessions WHERE id = ?1", id).await[0][0].clone();
    let SessionsEffect::Open { resume, .. } = only_effect(outcome, NODE) else {
        panic!("the session is cold-resumed: {:?}", outcome.effects);
    };
    assert_eq!(json!(resume), external, "the open resumes the stored external session");
    turn(&bench.live_opened(NODE, id).await)
}

async fn reopened(bench: &Bench, id: &str, outcome: &Outcome) -> (String, TurnInput) {
    assert!(
        matches!(only_effect(outcome, NODE), SessionsEffect::Close { .. }),
        "the live agent is closed first: {:?}",
        outcome.effects
    );
    cold(bench, id, &closed(bench, id).await).await
}

async fn node(bench: &Bench, name: &str) -> String {
    let (_, id) = bench.chat_node(name).await;
    bench
        .seed(format!("UPDATE sessions SET external_session_id = 'ext-{name}' WHERE id = '{id}'"))
        .await;
    id
}

async fn hit(bench: &Bench, id: &str) -> String {
    let (t, input) = turn(&post(bench, id, "build m1").await);
    end(bench, id, &t, input, &format!("Working on it.\n{LIMIT}"), None).await;
    assert_eq!(quota(bench, id).await, backed_off(bench.now() + 10 * MINUTE, 1));
    t
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_quota_backs_off_10_20_40_minutes_and_retries_on_its_own() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-quota").await;
    let id = node(&bench, "quota").await;
    let (mut turn_id, mut input) = turn(&post(&bench, &id, "build m1").await);
    let original = input.blocks.clone();

    for (retries, wait) in [(1, 10), (2, 20)] {
        let ended = end(&bench, &id, &turn_id, input, &format!("Working on it.\n{LIMIT}"), None).await;
        assert!(ended.effects.is_empty(), "{:?}", ended.effects);
        let retry_at = bench.now() + wait * MINUTE;
        assert_eq!(quota(&bench, &id).await, backed_off(retry_at, retries));
        assert_eq!(
            bench.rows("SELECT outcome, input IS NOT NULL FROM turns WHERE id = ?1", &turn_id).await,
            [vec![json!("failed"), json!(1)]]
        );
        assert_eq!(bench.next_deadline().await, Some(retry_at));
        assert!(bench.advance_and_tick(retry_at - 1 - bench.now()).await.effects.is_empty(), "not due yet");
        let failed_turn = turn_id.clone();
        let due = bench.advance_and_tick(1).await;
        assert_eq!(quota(&bench, &id).await, [json!("ready"), Value::Null, Value::Null, json!(retries)]);
        (turn_id, input) = reopened(&bench, &id, &due).await;
        resumed(&input, &original, &failed_turn, "quota_retry");
        assert_eq!(quota(&bench, &id).await, [json!("running"), Value::Null, Value::Null, json!(retries)]);
    }

    end(&bench, &id, &turn_id, input, &format!("Working on it.\n{LIMIT}"), None).await;
    let retry_at = bench.now() + 40 * MINUTE;
    assert_eq!(quota(&bench, &id).await, backed_off(retry_at, 3));
    let idle_at = bench.next_deadline().await.expect("the idle close is armed");
    assert!(idle_at < retry_at, "the idle close lands first: {idle_at} vs {retry_at}");
    let idled = bench.advance_and_tick(idle_at - bench.now()).await;
    assert!(matches!(only_effect(&idled, NODE), SessionsEffect::Close { .. }), "{:?}", idled.effects);
    assert_eq!(bench.next_deadline().await, None, "a retry does not wait on a close in flight");
    let idle = closed(&bench, &id).await;
    assert!(idle.effects.is_empty(), "{:?}", idle.effects);
    assert_eq!(bench.next_deadline().await, Some(retry_at));

    let due = bench.advance_and_tick(retry_at - bench.now()).await;
    let failed_turn = turn_id.clone();
    let (turn_id, input) = cold(&bench, &id, &due).await;
    resumed(&input, &original, &failed_turn, "quota_retry");

    end(&bench, &id, &turn_id, input, "m1 is built", Some(progress())).await;
    assert_eq!(quota(&bench, &id).await, [json!("ready"), Value::Null, Value::Null, json!(0)]);
    let backoffs = bench
        .rows("SELECT COUNT(*) FROM journal WHERE session_id = ?1 AND kind = 'session.quota_backoff'", &id)
        .await;
    assert_eq!(backoffs, [vec![json!(3)]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_quota_only_a_hit_on_a_scheduled_turn_backs_off() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-quota-miss").await;
    let id = node(&bench, "miss").await;

    let (t, input) = turn(&post(&bench, &id, "build m1").await);
    let bounced = end(&bench, &id, &t, input, &format!("{LIMIT}\nbut it is back now"), None).await;
    let (t, input) = turn(&bounced);
    end(&bench, &id, &t, input, &format!("{LIMIT}\nbut it is back now"), None).await;
    let row = quota(&bench, &id).await;
    assert_eq!((&row[0], &row[2], &row[3]), (&json!("failed"), &Value::Null, &json!(0)), "{row:?}");
    assert!(!row[1].as_str().is_some_and(|error| error.starts_with("QUOTA_EXHAUSTED")), "{row:?}");

    let (t, input) = reopened(&bench, &id, &bench.say(&id, "what happened?").await).await;
    end(&bench, &id, &t, input, LIMIT, None).await;
    assert_eq!(quota(&bench, &id).await, [json!("ready"), Value::Null, Value::Null, json!(0)], "a chat is not backed off");

    let failing = node(&bench, "failing").await;
    let (t, input) = turn(&post(&bench, &failing, "build m1").await);
    fail(&bench, &failing, &t, input, &format!("HTTP 429\n{LIMIT}\n")).await;
    assert_eq!(quota(&bench, &failing).await, backed_off(bench.now() + 10 * MINUTE, 1), "a failed turn is matched too");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_quota_a_person_retries_at_once_and_leaving_failed_drops_the_backoff() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-quota-leave").await;

    let retried = node(&bench, "retried").await;
    let failed_turn = hit(&bench, &retried).await;
    let retrying = bench.control(SessionsCommand::Retry { session_id: retried.clone() }).await.expect("retry");
    assert_eq!(quota(&bench, &retried).await, [json!("ready"), Value::Null, Value::Null, json!(1)], "no waiting out the backoff");
    let (_, input) = reopened(&bench, &retried, &retrying).await;
    let [original, ..] = input.blocks.as_slice() else {
        panic!("{input:?}");
    };
    resumed(&input, std::slice::from_ref(original), &failed_turn, "retry");
    assert_eq!(quota(&bench, &retried).await, [json!("running"), Value::Null, Value::Null, json!(1)]);

    let messaged = node(&bench, "messaged").await;
    hit(&bench, &messaged).await;
    reopened(&bench, &messaged, &bench.say(&messaged, "skip it for now").await).await;
    assert_eq!(quota(&bench, &messaged).await, [json!("running"), Value::Null, Value::Null, json!(1)]);

    let terminated = node(&bench, "terminated").await;
    hit(&bench, &terminated).await;
    bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Terminate {
                session_id: terminated.clone(),
            }),
        )
        .await
        .expect("terminate the node");
    assert_eq!(quota(&bench, &terminated).await[2], Value::Null);

    let stuck = node(&bench, "stuck").await;
    hit(&bench, &stuck).await;
    bench.control(SessionsCommand::Close { session_id: stuck.clone() }).await.expect("close the node");
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::CloseFailed {
                session_id: stuck.clone(),
                message: "pid 7 survived".to_string(),
                surviving_pids: vec![7],
            }),
        )
        .await
        .expect("the client reports the failed close");
    let row = quota(&bench, &stuck).await;
    assert_eq!((&row[0], &row[1], &row[2]), (&json!("failed"), &json!("CLOSE_FAILED: pid 7 survived"), &Value::Null));

    let ticked = bench.advance_and_tick(60 * MINUTE).await;
    assert!(
        !ticked.effects.iter().any(|effect| matches!(&effect.action, ail_engine::EffectAction::Sessions(SessionsEffect::Turn { .. } | SessionsEffect::Open { .. }))),
        "nothing is retried any more: {:?}",
        ticked.effects
    );
}
