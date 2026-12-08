mod support;

use ail_engine::zones::sessions::{
    CLOSE_FAILED, InputBlock, Owner, SessionsCommand, SessionsEffect, Settings, TurnFailure, TurnInput,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, INVALID_ARGUMENT, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, input_block, only_effect, turn_effect};

const USER: &str = "c1";

fn user(text: &str) -> InputBlock {
    input_block("user_message", "human", text, json!({ "text": text }))
}

fn turn(outcome: &Outcome) -> (String, TurnInput) {
    let (turn_id, input) = turn_effect(outcome, USER);
    (turn_id.to_string(), input.clone())
}

fn readback() -> Value {
    let entry = |id: &str, category: &str, current: &str, values: [&str; 2]| {
        json!({
            "id": id,
            "name": id,
            "category": category,
            "current": current,
            "options": values.map(|value| json!({ "id": value, "name": value })),
        })
    };
    json!([
        entry("mode", "mode", "plan", ["default", "plan"]),
        entry("model", "model", "m2", ["m1", "m2"]),
        entry("effort", "thought_level", "high", ["low", "high"]),
    ])
}

async fn closed(bench: &Bench, id: &str) -> Outcome {
    bench
        .apply(
            Actor::Client(USER.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: id.to_string(),
                killed_pids: vec![41],
            }),
        )
        .await
        .expect("the client reports the old agent closed")
}

fn cold_open(outcome: &Outcome) -> (Option<String>, Settings) {
    let SessionsEffect::Open { resume, settings, .. } = only_effect(outcome, USER) else {
        panic!("the failed chat is cold-resumed: {:?}", outcome.effects);
    };
    (resume.clone(), settings.clone())
}

async fn fail(bench: &Bench, id: &str, turn_id: &str, input: TurnInput, alive: bool) -> Outcome {
    bench
        .apply(
            Actor::Client(USER.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                failure: TurnFailure {
                    code: "AGENT_ERROR".to_string(),
                    message: "the agent crashed".to_string(),
                    reason: None,
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    duration_ms: Some(4),
                    process_alive: Some(alive),
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn failure is applied")
}

async fn session(bench: &Bench, id: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT status, restart_count, error, close_sent_at IS NOT NULL, process_alive FROM sessions WHERE id = ?1",
            id,
        )
        .await
        .remove(0)
}

async fn turn_row(bench: &Bench, turn_id: &str) -> Vec<Value> {
    bench
        .rows("SELECT outcome, input IS NOT NULL, trigger FROM turns WHERE id = ?1", turn_id)
        .await
        .remove(0)
}

async fn failed_chat(bench: &Bench, alive: bool) -> (String, String) {
    let id = bench.live_session(Owner::User, USER).await;
    let (t1, input) = turn(&bench.say(&id, "fix the parser").await);
    fail(bench, &id, &t1, input, alive).await;
    assert_eq!(
        session(bench, &id).await,
        [json!("failed"), json!(0), json!("AGENT_ERROR: the agent crashed"), json!(0), json!(i64::from(alive))]
    );
    assert_eq!(turn_row(bench, &t1).await, [json!("failed"), json!(1), json!("user_message")]);
    bench
        .seed(format!("UPDATE sessions SET configs = '{}' WHERE id = '{id}'", readback()))
        .await;
    (id, t1)
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_retry_closes_the_live_agent_and_cold_resumes_the_failed_turn_with_its_original_input() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-retry").await;
    let (id, t1) = failed_chat(&bench, true).await;
    bench.seed(format!("UPDATE sessions SET restart_count = 3 WHERE id = '{id}'")).await;

    let retried = bench.control(SessionsCommand::Retry { session_id: id.clone() }).await.expect("retry the chat");
    assert!(
        matches!(only_effect(&retried, USER), SessionsEffect::Close { session_id } if *session_id == id),
        "the live agent is closed before the retry: {:?}",
        retried.effects
    );
    assert_eq!(session(&bench, &id).await, [json!("ready"), json!(0), Value::Null, json!(1), json!(1)]);

    let (resume, settings) = cold_open(&closed(&bench, &id).await);
    assert_eq!(resume.as_deref(), Some("ext-live"), "the open resumes the stored external session");
    assert_eq!(
        settings,
        Settings {
            mode: Some("plan".to_string()),
            model: Some("m2".to_string()),
            thinking: Some("high".to_string()),
        },
        "the open carries the settings read back before the failure"
    );
    let (t2, input) = turn(&bench.live_opened(USER, &id).await);
    let [original, note] = input.blocks.as_slice() else {
        panic!("the failed input and a retry hint: {:?}", input.blocks);
    };
    assert_eq!(original, &user("fix the parser"));
    assert_eq!((note.kind.as_str(), note.origin_kind.as_str()), ("system_info", "engine"));
    assert_eq!(
        (&note.content["turn_id"], &note.content["why"]),
        (&json!(t1), &json!({ "trigger": "retry", "error": "AGENT_ERROR: the agent crashed" }))
    );
    assert_eq!(session(&bench, &id).await, [json!("running"), json!(0), Value::Null, json!(0), json!(1)]);
    assert_eq!(turn_row(&bench, &t2).await, [Value::Null, json!(1), json!("user_message")]);
    assert_eq!(turn_row(&bench, &t1).await[1], json!(0));
    let retries = bench
        .rows("SELECT COUNT(*) FROM journal WHERE session_id = ?1 AND kind = 'session.retry'", &id)
        .await;
    assert_eq!(retries, [vec![json!(1)]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_retry_of_a_dead_agent_and_a_direct_message_cold_resume_at_once() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-retry-dead").await;
    let (id, _) = failed_chat(&bench, false).await;
    let retried = bench.control(SessionsCommand::Retry { session_id: id.clone() }).await.expect("retry the chat");
    let (resume, settings) = cold_open(&retried);
    assert_eq!((resume.as_deref(), settings.model.as_deref()), (Some("ext-live"), Some("m2")));
    let (t, input) = turn(&bench.live_opened(USER, &id).await);
    assert_eq!(input.blocks[0], user("fix the parser"));
    bench.finish(USER, &id, &t, input, "end_turn", None).await;

    let (id, t1) = failed_chat(&bench, true).await;
    let messaged = bench.say(&id, "try something else").await;
    assert!(
        matches!(only_effect(&messaged, USER), SessionsEffect::Close { .. }),
        "a message to a failed live chat closes its agent too: {:?}",
        messaged.effects
    );
    let (resume, _) = cold_open(&closed(&bench, &id).await);
    assert_eq!(resume.as_deref(), Some("ext-live"));
    let (t2, input) = turn(&bench.live_opened(USER, &id).await);
    assert_eq!(input.blocks, [user("try something else")]);
    assert_eq!(session(&bench, &id).await, [json!("running"), json!(0), Value::Null, json!(0), json!(1)]);
    assert_eq!(turn_row(&bench, &t1).await[1], json!(0), "the new turn drops the kept input");
    assert_eq!(turn_row(&bench, &t2).await[1], json!(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_retry_is_refused_unless_a_person_retries_a_failed_session_that_closed_cleanly() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-retry-refused").await;
    let id = bench.live_session(Owner::User, USER).await;
    let retry = || SessionsCommand::Retry { session_id: id.clone() };

    let ready = bench.control(retry()).await.expect_err("a ready session is not retried");
    assert_eq!(ready.code, INVALID_ARGUMENT, "{ready:?}");
    let engine = bench
        .apply(Actor::Engine, Command::Sessions(retry()))
        .await
        .expect_err("only a person retries");
    assert_eq!(engine.code, AUTHZ_DENIED, "{engine:?}");

    let closing = bench.control(SessionsCommand::Close { session_id: id.clone() }).await.expect("close the chat");
    assert!(matches!(only_effect(&closing, USER), SessionsEffect::Close { .. }));
    bench
        .apply(
            Actor::Client(USER.to_string()),
            Command::Sessions(SessionsCommand::CloseFailed {
                session_id: id.clone(),
                message: "pid 7 survived".to_string(),
                surviving_pids: vec![7],
            }),
        )
        .await
        .expect("the client reports the failed close");
    assert_eq!(session(&bench, &id).await[0], json!("failed"));
    let refused = bench.control(retry()).await.expect_err("a failed close is never bypassed");
    assert_eq!(refused.code, CLOSE_FAILED, "{refused:?}");
    let message = bench
        .control(SessionsCommand::Message {
            session_id: id.clone(),
            text: "hello?".to_string(),
        })
        .await
        .expect_err("a message does not bypass it either");
    assert_eq!(message.code, CLOSE_FAILED, "{message:?}");
}
