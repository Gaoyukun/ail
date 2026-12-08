mod support;

use ail_engine::zones::sessions::{
    CLOSE_FAILED, CONFIG_PENDING, ConfigChoice, ConfigEntry, NON_INTERACTIVE_SESSION, Owner, SessionsCommand, SessionsEffect,
    SessionsReply,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, EngineError, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, goal_created, only_effect, turn_effect};

const CLIENT: &str = "c1";

fn entry(id: &str, category: &str, current: &str, values: &[&str]) -> ConfigEntry {
    ConfigEntry {
        id: id.to_string(),
        name: id.to_string(),
        category: category.to_string(),
        current: current.to_string(),
        options: values
            .iter()
            .map(|value| ConfigChoice {
                id: value.to_string(),
                name: value.to_string(),
            })
            .collect(),
    }
}

fn readback(model: &str) -> Vec<ConfigEntry> {
    vec![
        entry("mode", "mode", "default", &["default", "plan"]),
        entry("model", "model", model, &["m1", "m2"]),
        entry("effort", "thought_level", "low", &["low", "high"]),
    ]
}

async fn configure(bench: &Bench, id: &str, config_id: &str, value: &str) -> Result<Outcome, EngineError> {
    bench
        .control(SessionsCommand::Configure {
            session_id: id.to_string(),
            config_id: config_id.to_string(),
            value: value.to_string(),
        })
        .await
}

fn change_id(outcome: &Outcome) -> String {
    let Reply::Sessions(SessionsReply::Configuring { change_id, .. }) = &outcome.reply else {
        panic!("not a configuring reply: {:?}", outcome.reply);
    };
    change_id.clone()
}

async fn report(bench: &Bench, command: SessionsCommand) -> Outcome {
    bench
        .apply(Actor::Client(CLIENT.to_string()), Command::Sessions(command))
        .await
        .expect("the client report is applied")
}

async fn column(bench: &Bench, id: &str, name: &str) -> Value {
    bench.session(id).await[name].clone()
}

async fn change(bench: &Bench, id: &str) -> Value {
    let text = column(bench, id, "config_change").await;
    serde_json::from_str(text.as_str().expect("a config_change")).expect("config_change is JSON")
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_refuses_script_foreign_close_failed_and_pending_changes_in_order() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-x7-config-refusals").await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, _, script, _) = goal_created(&created);
    let err = configure(&bench, &script, "model", "m2").await.expect_err("a script session");
    assert_eq!(err.code, NON_INTERACTIVE_SESSION, "{err}");
    let (_, node) = bench.chat_node("cfg").await;
    let err = configure(&bench, &node, "model", "m2").await.expect_err("a workflow session");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");

    let router = bench.live_session(Owner::Server, CLIENT).await;
    let outcome = configure(&bench, &router, "model", "m2").await.expect("a server session changes its model");
    let id = change_id(&outcome);
    assert_eq!(
        only_effect(&outcome, CLIENT),
        &SessionsEffect::Configure {
            session_id: router.clone(),
            config_id: "model".to_string(),
            value: "m2".to_string(),
        }
    );
    assert_eq!(outcome.effects[0].id, id, "the effect id is the change id");
    let err = configure(&bench, &router, "effort", "high").await.expect_err("one change at a time");
    assert_eq!(err.code, CONFIG_PENDING, "{err}");

    let chat = bench.live_session(Owner::User, CLIENT).await;
    bench.control(SessionsCommand::Close { session_id: chat.clone() }).await.expect("close the chat");
    let queued = configure(&bench, &chat, "effort", "high").await.expect("a close in flight queues the change");
    assert!(queued.effects.is_empty(), "{:?}", queued.effects);
    assert_eq!(change(&bench, &chat).await["status"], json!("queued"));
    report(
        &bench,
        SessionsCommand::CloseFailed {
            session_id: chat.clone(),
            message: "processes survived".to_string(),
            surviving_pids: vec![41],
        },
    )
    .await;
    let dropped = change(&bench, &chat).await;
    assert_eq!(
        (&dropped["id"], &dropped["status"], &dropped["error"]["code"]),
        (&json!(change_id(&queued)), &json!("failed"), &json!(CLOSE_FAILED)),
        "{dropped}"
    );
    let err = configure(&bench, &chat, "effort", "high").await.expect_err("a failed close");
    assert_eq!(err.code, CLOSE_FAILED, "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_holds_delivery_while_applying_and_rearms_the_idle_timer_after() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-x7-config-hold").await;
    let chat = bench.live_session(Owner::User, CLIENT).await;
    assert!(column(&bench, &chat, "idle_close_at").await.is_i64(), "the open chat is armed");

    let outcome = configure(&bench, &chat, "model", "m2").await.expect("change the model");
    let id = change_id(&outcome);
    assert_eq!(change(&bench, &chat).await["status"], json!("applying"));
    assert_eq!(column(&bench, &chat, "idle_close_at").await, Value::Null, "applying is not idle");
    let said = bench.say(&chat, "hello").await;
    assert_eq!(applied(&said).0, None, "no turn starts while the change is applying");
    assert!(said.effects.is_empty(), "{:?}", said.effects);

    let done = report(
        &bench,
        SessionsCommand::ConfigApplied {
            session_id: chat.clone(),
            change_id: id.clone(),
            configs: readback("m2"),
        },
    )
    .await;
    let (turn_id, _) = applied(&done);
    let (effect_turn, input) = turn_effect(&done, CLIENT);
    assert_eq!(turn_id.as_deref(), Some(effect_turn), "the held message runs once the change lands");
    assert_eq!(input.blocks[0].content, json!({ "text": "hello" }));
    assert_eq!(
        change(&bench, &chat).await,
        json!({ "id": id, "config_id": "model", "value": "m2", "status": "applied", "error": null })
    );
    let configs: Value = serde_json::from_str(column(&bench, &chat, "configs").await.as_str().expect("configs")).expect("JSON");
    assert_eq!(configs, json!(readback("m2")));
    bench
        .finish(CLIENT, &chat, effect_turn, input.clone(), "end_turn", None)
        .await;

    let outcome = configure(&bench, &chat, "effort", "max").await.expect("change the effort");
    let failed = report(
        &bench,
        SessionsCommand::ConfigFailed {
            session_id: chat.clone(),
            change_id: change_id(&outcome),
            code: "INVALID_CONFIG_VALUE".to_string(),
            message: "\"max\" is not a value of thinking".to_string(),
        },
    )
    .await;
    assert!(failed.effects.is_empty(), "{:?}", failed.effects);
    let dropped = change(&bench, &chat).await;
    assert_eq!(
        (&dropped["status"], &dropped["error"]["code"]),
        (&json!("failed"), &json!("INVALID_CONFIG_VALUE")),
        "{dropped}"
    );
    assert_eq!(column(&bench, &chat, "status").await, json!("ready"));
    assert!(column(&bench, &chat, "idle_close_at").await.is_i64(), "the idle timer is armed again");
    let kept: Value = serde_json::from_str(column(&bench, &chat, "configs").await.as_str().expect("configs")).expect("JSON");
    assert_eq!(kept, json!(readback("m2")), "a failed change keeps the last readback");
}
