mod support;

use std::fs;
use std::path::Path;

use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::world::{World, session_opens};

const CLIENT: &str = "c1";
const OPENS: [&str; 2] = ["session/new", "session/resume"];

fn wire(root: &Path) -> Vec<String> {
    let log = root.join(format!("agents-{CLIENT}")).join("mock-agent.wire.jsonl");
    fs::read_to_string(&log)
        .unwrap_or_else(|e| panic!("read {}: {e}", log.display()))
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("wire line {line}: {e}")))
        .filter_map(|frame| match frame["method"].as_str()? {
            "session/set_config_option" => Some(format!(
                "set {}={}",
                frame["params"]["configId"].as_str()?,
                frame["params"]["value"].as_str()?
            )),
            "session/prompt" => Some(format!(
                "prompt {}",
                frame["params"]["prompt"].to_string().contains("retry-me")
            )),
            method @ ("session/new" | "session/resume") => Some(method.to_string()),
            _ => None,
        })
        .collect()
}

fn boot(wire: &[String], open: usize) -> Vec<String> {
    let start = wire
        .iter()
        .enumerate()
        .filter(|(_, method)| OPENS.contains(&method.as_str()))
        .nth(open - 1)
        .unwrap_or_else(|| panic!("no open #{open} in {wire:?}"))
        .0;
    wire[start..].to_vec()
}

fn current(session: &Value, config_id: &str) -> Value {
    session["configs"]
        .as_array()
        .expect("configs")
        .iter()
        .find(|entry| entry["id"] == json!(config_id))
        .unwrap_or_else(|| panic!("no {config_id} in {}", session["configs"]))["current"]
        .clone()
}

async fn failed(world: &World, chat: &str, turns: usize) -> Value {
    world
        .wait_get(&format!("/api/sessions/{chat}"), &format!("turn {turns} fails"), |status, body| {
            status == 200
                && body["status"] == json!("failed")
                && body["turns"].as_array().is_some_and(|all| all.len() == turns && all.iter().all(|t| t["outcome"] == json!("failed")))
        })
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_retry_the_route_closes_the_agent_and_cold_resumes_the_failed_turn_and_refuses_a_session_that_did_not_fail() {
    let root = temp_dir();
    let instance = "dev-e08-4-retry";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    let chat = world.chat(CLIENT, &["workspace_read"]).await;
    let detail = format!("/api/sessions/{chat}");
    let retry = format!("{detail}/retry");

    let (status, refused) = world.post(&retry, json!({})).await;
    assert_eq!((status, &refused["code"]), (400, &json!("INVALID_ARGUMENT")), "{refused}");

    let (status, changed) = world.post(&format!("{detail}/config"), json!({ "config_id": "model", "value": "m2" })).await;
    assert_eq!(status, 200, "{changed}");
    world
        .wait_get(&detail, "the model change is applied", |status, body| {
            status == 200 && body["config_change"]["status"] == json!("applied")
        })
        .await;

    let steps = json!([{ "agent_message_chunk": "retry-me" }, { "error": { "code": -32603, "message": "internal" } }]);
    world.say(&chat, steps).await;
    let first = failed(&world, &chat, 1).await;
    assert_eq!((&first["process_alive"], current(&first, "model")), (&json!(true), json!("m2")), "{first}");

    let (status, retried) = world.post(&retry, json!({})).await;
    assert_eq!(
        (status, &retried["turn_id"]),
        (200, &Value::Null),
        "the live agent is closed and the session resumed before the turn runs again: {retried}"
    );
    let second = failed(&world, &chat, 2).await;
    let again = second["turns"]
        .as_array()
        .and_then(|turns| turns.iter().find(|t| t["id"] != first["turns"][0]["id"]))
        .unwrap_or_else(|| panic!("no second turn in {second}"));
    assert_eq!(again["trigger"], json!("user_message"), "{second}");
    assert_eq!(second["error"], first["error"], "{second}");
    assert_eq!(current(&second, "model"), json!("m2"), "{second}");
    assert_eq!(
        session_opens(&root.path().join(format!("agents-{CLIENT}"))),
        ["session/new", "session/resume"],
        "the retry resumes the external session in a new agent"
    );
    let resumed = boot(&wire(root.path()), 2);
    assert_eq!(resumed.first().map(String::as_str), Some("session/resume"), "{resumed:?}");
    let prompted = resumed
        .iter()
        .position(|method| method == "prompt true")
        .unwrap_or_else(|| panic!("the resumed agent gets the failed input again: {resumed:?}"));
    assert!(
        resumed[..prompted].contains(&"set model=m2".to_string()),
        "the resumed agent runs on the model read back before the failure: {resumed:?}"
    );
    world.close().await;
}
