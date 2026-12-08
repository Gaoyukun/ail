mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use ail_testkit::{assert_event_contract, capture, temp_dir};
use serde_json::{Value, json};

use support::WAIT;
use support::world::{World, session_opens};

const CLIENT: &str = "c1";

fn hold(marker: &str) -> Value {
    json!([{ "agent_message_chunk": marker }, { "on_cancel": { "end": "cancelled" } }])
}

fn prompts(root: &Path, marker: &str) -> usize {
    let log = root.join(format!("agents-{CLIENT}")).join("mock-agent.wire.jsonl");
    fs::read_to_string(&log)
        .unwrap_or_else(|e| panic!("read {}: {e}", log.display()))
        .lines()
        .filter(|line| line.contains("\"session/prompt\"") && line.contains(marker))
        .count()
}

async fn prompted(root: &Path, marker: &str, count: usize) {
    let deadline = Instant::now() + WAIT;
    while prompts(root, marker) < count {
        assert!(Instant::now() < deadline, "the agent got no prompt {count} with {marker} within {WAIT:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(prompts(root, marker), count, "{marker}");
}

fn turn<'a>(detail: &'a Value, id: &str) -> &'a Value {
    detail["turns"]
        .as_array()
        .and_then(|turns| turns.iter().find(|turn| turn["id"] == json!(id)))
        .unwrap_or_else(|| panic!("no turn {id} in {detail}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_a_turn_cut_by_a_desk_restart_runs_again_with_its_original_input() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-4-restart";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    let busy = world.chat(CLIENT, &["workspace_read"]).await;
    let idle = world.chat(CLIENT, &["workspace_read"]).await;
    let done = world.say(&idle, json!([{ "end": "end_turn" }])).await;
    world.turn_ended(&idle, &done).await;
    let cut = world.say(&busy, hold("cut-turn")).await;
    prompted(root.path(), "cut-turn", 1).await;

    let world = world.restart_desk().await;
    let resumed = world
        .wait_get(&format!("/api/sessions/{busy}"), "the cut turn runs again", |status, body| {
            status == 200 && body["status"] == json!("running") && body["open_turn"].is_string() && body["open_turn"] != json!(cut)
        })
        .await;
    prompted(root.path(), "cut-turn", 2).await;
    assert_eq!(turn(&resumed, &cut)["outcome"], json!("interrupted_restart"), "{resumed}");
    let again = resumed["open_turn"].as_str().expect("the resumed turn").to_string();
    assert_eq!(turn(&resumed, &again)["trigger"], json!("user_message"), "{resumed}");
    assert_eq!(
        session_opens(&root.path().join(format!("agents-{CLIENT}"))),
        ["session/new", "session/new", "session/resume"],
        "only the cut chat is resumed"
    );
    let (_, quiet) = world.get(&format!("/api/sessions/{idle}")).await;
    assert_eq!((&quiet["status"], quiet["turns"].as_array().map(Vec::len)), (&json!("ready"), Some(1)), "{quiet}");

    let (status, stopped) = world.post(&format!("/api/sessions/{busy}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(world.turn_ended(&busy, &again).await["outcome"], json!("cancelled"));

    let moved = logs
        .named(instance, "session.state")
        .into_iter()
        .find(|record| {
            record.get("session_id") == Some(&json!(busy))
                && record.get("field") == Some(&json!("status"))
                && record.get("trigger") == Some(&json!("interrupted_restart"))
        })
        .unwrap_or_else(|| panic!("{busy} logs its interrupted turn"));
    assert_event_contract(&moved, "session.state");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_an_agent_that_exits_mid_turn_fails_the_chat_and_the_next_message_resumes_it() {
    let root = temp_dir();
    let instance = "dev-e08-4-exit";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    let chat = world.chat(CLIENT, &["workspace_read"]).await;
    let gone = world.say(&chat, json!([{ "agent_message_chunk": "bye" }, { "exit": 3 }])).await;
    let failed = world
        .wait_get(&format!("/api/sessions/{chat}"), "the chat fails with its agent", |status, body| {
            status == 200 && body["status"] == json!("failed") && body["process_alive"] == json!(false)
        })
        .await;
    assert_eq!(turn(&failed, &gone)["outcome"], json!("failed"), "{failed}");

    let (status, sent) = world
        .post(
            &format!("/api/sessions/{chat}/messages"),
            json!({ "text": json!([{ "agent_message_chunk": "back" }, { "end": "end_turn" }]).to_string() }),
        )
        .await;
    assert_eq!((status, &sent["turn_id"]), (200, &Value::Null), "the message waits for the cold start: {sent}");
    let back = world
        .wait_get(&format!("/api/sessions/{chat}"), "the next message resumes the chat", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"].as_array().is_some_and(|turns| turns.iter().any(|t| t["outcome"] == json!("completed")))
        })
        .await;
    assert_eq!(back["process_alive"], json!(true), "{back}");
    assert_eq!(back["error"], Value::Null, "{back}");
    assert_eq!(
        session_opens(&root.path().join(format!("agents-{CLIENT}"))),
        ["session/new", "session/resume"],
        "the dead agent is replaced by a resumed one"
    );
    world.close().await;
}
