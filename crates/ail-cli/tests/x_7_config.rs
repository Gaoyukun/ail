mod support;

use std::fs;
use std::sync::Arc;

use ail_testkit::{FaultProcessTree, ManualClock, contract_yaml, temp_dir};
use serde_json::{Value, json};

use support::world::{MockAgents, World, script_plugin, session_opens};

const CLIENT: &str = "c1";
const START: i64 = 1_800_000_000_000;
const OPENS: [&str; 2] = ["session/new", "session/resume"];

fn idle_ms() -> i64 {
    let minutes = contract_yaml("harness/defs.yaml")["globals"]["idle_close_minutes"]
        .as_i64()
        .expect("globals.idle_close_minutes");
    minutes * 60_000
}

fn steps(text: &str) -> Value {
    json!([{ "agent_message_chunk": text }, { "end": "end_turn" }])
}

async fn change(world: &World, id: &str, config_id: &str, value: &str) -> String {
    let (status, body) = world
        .post(&format!("/api/sessions/{id}/config"), json!({ "config_id": config_id, "value": value }))
        .await;
    assert_eq!(status, 200, "{config_id} = {value}: {body}");
    body["id"].as_str().expect("the change id").to_string()
}

async fn settled(world: &World, id: &str, change: &str) -> Value {
    world
        .wait_get(&format!("/api/sessions/{id}"), &format!("change {change} settles"), |status, body| {
            status == 200
                && body["config_change"]["id"] == json!(change)
                && matches!(body["config_change"]["status"].as_str(), Some("applied" | "failed"))
        })
        .await
}

async fn delivered(world: &World, id: &str, text: &str, turns: usize) -> Value {
    let (status, sent) = world
        .post(&format!("/api/sessions/{id}/messages"), json!({ "text": steps(text).to_string() }))
        .await;
    assert_eq!(status, 200, "{sent}");
    world
        .wait_get(&format!("/api/sessions/{id}"), &format!("turn {turns} completes"), |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"]
                    .as_array()
                    .is_some_and(|all| all.len() == turns && all.iter().all(|turn| turn["outcome"] == json!("completed")))
        })
        .await
}

async fn released(world: &World, id: &str, what: &str) -> Value {
    world
        .wait_get(&format!("/api/sessions/{id}"), what, |status, body| {
            status == 200 && body["process_alive"] == json!(false) && body["close_sent_at"].is_null()
        })
        .await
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

fn wire(world: &World) -> Vec<String> {
    let log = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.wire.jsonl");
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
            method @ ("session/new" | "session/resume" | "session/prompt" | "session/cancel") => Some(method.to_string()),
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
    wire[start..]
        .iter()
        .take_while(|method| *method != "session/prompt")
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_each_knob_reads_back_and_bad_changes_leave_the_session_running() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-x7-config-knobs", &[CLIENT]).await;
    let id = world.chat(CLIENT, &["workspace_read"]).await;
    let path = format!("/api/sessions/{id}");
    let (_, opened) = world.get(&path).await;
    let listed: Vec<(&Value, &Value)> = opened["configs"]
        .as_array()
        .expect("configs")
        .iter()
        .map(|entry| (&entry["id"], &entry["category"]))
        .collect();
    assert_eq!(
        listed,
        [
            (&json!("mode"), &json!("mode")),
            (&json!("model"), &json!("model")),
            (&json!("effort"), &json!("thought_level"))
        ],
        "{opened}"
    );
    assert_eq!(opened["configs"][1]["options"], json!([{ "id": "m1", "name": "m1" }, { "id": "m2", "name": "m2" }]));
    assert_eq!((current(&opened, "model"), &opened["config_change"]), (json!("m1"), &Value::Null));
    let before = wire(&world).len();

    for (config_id, value) in [("model", "m2"), ("effort", "high"), ("mode", "default")] {
        let change = change(&world, &id, config_id, value).await;
        let done = settled(&world, &id, &change).await;
        assert_eq!(
            done["config_change"],
            json!({ "id": change, "config_id": config_id, "value": value, "status": "applied", "error": null }),
            "{done}"
        );
        assert_eq!(current(&done, config_id), json!(value), "{done}");
        assert_eq!((&done["status"], &done["process_alive"]), (&json!("ready"), &json!(true)));
        assert!(done["idle_close_at"].is_i64(), "the idle timer is armed again: {done}");
    }
    assert_eq!(wire(&world)[before..], ["set model=m2", "set effort=high", "set mode=default"]);

    for (config_id, value, code) in [("model", "m9", "INVALID_CONFIG_VALUE"), ("temperature", "hot", "CONFIG_KNOB_UNAVAILABLE")] {
        let change = change(&world, &id, config_id, value).await;
        let done = settled(&world, &id, &change).await;
        assert_eq!(
            (&done["config_change"]["status"], &done["config_change"]["error"]["code"]),
            (&json!("failed"), &json!(code)),
            "{done}"
        );
        assert_eq!(current(&done, "model"), json!("m2"), "a failed change keeps the last readback");
        assert_eq!((&done["status"], &done["process_alive"]), (&json!("ready"), &json!(true)));
    }
    assert_eq!(wire(&world).len(), before + 3, "refused values never reach the agent");
    let turn = world.say(&id, steps("still here")).await;
    assert_eq!(world.turn_ended(&id, &turn).await["outcome"], json!("completed"));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_waits_for_the_running_turn_and_applies_before_the_next_one() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-x7-config-turn", &[CLIENT]).await;
    let id = world.chat(CLIENT, &["workspace_read"]).await;
    let path = format!("/api/sessions/{id}");
    let long = world.say(&id, json!([{ "on_cancel": { "end": "cancelled" } }])).await;

    let model = change(&world, &id, "model", "m2").await;
    let (_, queued) = world.get(&path).await;
    assert_eq!(
        (&queued["status"], &queued["open_turn"], &queued["config_change"]["status"]),
        (&json!("running"), &json!(long), &json!("queued")),
        "{queued}"
    );
    assert_eq!(current(&queued, "model"), json!("m1"));
    let (status, pending) = world
        .post(&format!("{path}/config"), json!({ "config_id": "effort", "value": "high" }))
        .await;
    assert_eq!((status, &pending["code"]), (409, &json!("CONFIG_PENDING")), "{pending}");
    let (status, sent) = world
        .post(&format!("{path}/messages"), json!({ "text": steps("next").to_string() }))
        .await;
    assert_eq!((status, &sent["turn_id"]), (200, &Value::Null), "the message waits behind the turn: {sent}");

    let (status, cancelled) = world.post(&format!("{path}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{cancelled}");
    let done = world
        .wait_get(&path, "the queued message runs after the change", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"]
                    .as_array()
                    .is_some_and(|all| all.len() == 2 && all.iter().all(|turn| !turn["outcome"].is_null()))
        })
        .await;
    assert_eq!(
        (&done["config_change"]["id"], &done["config_change"]["status"]),
        (&json!(model), &json!("applied")),
        "{done}"
    );
    assert_eq!(current(&done, "model"), json!("m2"));
    let wire = wire(&world);
    let cancel = wire.iter().rposition(|method| method == "session/cancel").expect("the cancel reaches the agent");
    assert_eq!(wire[cancel..], ["session/cancel", "set model=m2", "session/prompt"], "{wire:?}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_queues_while_the_process_is_down_and_survives_later_cold_starts() {
    let root = temp_dir();
    let clock = Arc::new(ManualClock::new(START));
    let world = World::open_clocked(root.path(), "dev-x7-config-cold", &[CLIENT], clock.clone(), |_| {}).await;
    let id = world.chat(CLIENT, &["workspace_read"]).await;
    let path = format!("/api/sessions/{id}");
    let first = world.say(&id, steps("one")).await;
    world.turn_ended(&id, &first).await;

    let (status, closing) = world.post(&format!("{path}/close"), json!({})).await;
    assert_eq!(status, 200, "{closing}");
    released(&world, &id, "the chat is released").await;
    let model = change(&world, &id, "model", "m2").await;
    let (_, queued) = world.get(&path).await;
    assert_eq!(
        (&queued["config_change"]["status"], current(&queued, "model")),
        (&json!("queued"), json!("m1")),
        "a released session queues the change: {queued}"
    );
    let resumed = delivered(&world, &id, "two", 2).await;
    assert_eq!(
        (&resumed["config_change"]["id"], &resumed["config_change"]["status"]),
        (&json!(model), &json!("applied")),
        "{resumed}"
    );
    assert_eq!(current(&resumed, "model"), json!("m2"));
    let second = boot(&wire(&world), 2);
    assert_eq!(second.first().map(String::as_str), Some("session/resume"), "{second:?}");
    assert!(second.contains(&"set model=m1".to_string()), "the cold start restores the last readback: {second:?}");
    assert_eq!(second.last().map(String::as_str), Some("set model=m2"), "the change lands before the message: {second:?}");

    clock.advance(idle_ms());
    let (status, poked) = world.post(&format!("{path}/cancel"), json!({})).await;
    assert_eq!((status, &poked["turn_id"]), (200, &Value::Null), "a commit wakes the tick scheduler: {poked}");
    released(&world, &id, "the idle chat is reclaimed").await;
    let effort = change(&world, &id, "effort", "high").await;
    let (_, queued) = world.get(&path).await;
    assert_eq!(queued["config_change"]["status"], json!("queued"), "{queued}");
    let resumed = delivered(&world, &id, "three", 3).await;
    assert_eq!(
        (&resumed["config_change"]["id"], &resumed["config_change"]["status"]),
        (&json!(effort), &json!("applied")),
        "{resumed}"
    );
    assert_eq!((current(&resumed, "model"), current(&resumed, "effort")), (json!("m2"), json!("high")));
    let third = boot(&wire(&world), 3);
    assert!(third.contains(&"set model=m2".to_string()), "the runtime model survives the idle reclaim: {third:?}");
    assert_eq!(third.last().map(String::as_str), Some("set effort=high"), "{third:?}");

    clock.advance(idle_ms());
    let (status, poked) = world.post(&format!("{path}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{poked}");
    released(&world, &id, "the chat is reclaimed again").await;
    let resumed = delivered(&world, &id, "four", 4).await;
    assert_eq!(resumed["config_change"]["id"], json!(effort), "{resumed}");
    let fourth = boot(&wire(&world), 4);
    for kept in ["set model=m2", "set effort=high"] {
        assert!(fourth.contains(&kept.to_string()), "{kept} is restored again: {fourth:?}");
    }
    assert_eq!(
        session_opens(&root.path().join(format!("agents-{CLIENT}"))),
        ["session/new", "session/resume", "session/resume", "session/resume"]
    );
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_router_keeps_a_changed_model_across_an_epoch_rotation() {
    let root = temp_dir();
    let instance = "dev-x7-config-epoch";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin(instance, 0)).await;
    let scenario_path = root.path().join(format!("agents-{CLIENT}")).join("mock-agent.json");
    let text = fs::read_to_string(&scenario_path).unwrap_or_else(|e| panic!("read {}: {e}", scenario_path.display()));
    let mut scenario: Value = serde_json::from_str(&text).expect("the mock scenario is JSON");
    scenario["envelope_steps"] = steps("The user prefers m2.");
    fs::write(&scenario_path, scenario.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", scenario_path.display()));
    let id = world.router(CLIENT).await;
    let path = format!("/api/sessions/{id}");
    world
        .wait_get(&path, "the Router opens", |status, body| status == 200 && body["status"] == json!("ready"))
        .await;

    let model = change(&world, &id, "model", "m2").await;
    let done = settled(&world, &id, &model).await;
    assert_eq!(done["config_change"]["status"], json!("applied"), "{done}");
    world
        .say(
            &id,
            json!([
                { "agent_message_chunk": "on it" },
                { "context_usage": { "used": 180_000, "size": 200_000 } },
                { "end": "end_turn" }
            ]),
        )
        .await;
    let rotated = world
        .wait_get(&path, "the Router moves to context epoch 1", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["context_epoch"] == json!(1)
                && body["turns"]
                    .as_array()
                    .is_some_and(|all| all.len() == 2 && all.iter().all(|turn| !turn["outcome"].is_null()))
        })
        .await;
    assert_eq!(current(&rotated, "model"), json!("m2"), "{rotated}");
    let wire = wire(&world);
    assert_eq!(wire.iter().filter(|method| *method == "session/new").count(), 2, "{wire:?}");
    let reopened = boot(&wire, 2);
    assert_eq!(reopened.first().map(String::as_str), Some("session/new"), "{reopened:?}");
    assert!(reopened.contains(&"set model=m2".to_string()), "the new epoch opens on the changed model: {reopened:?}");
    let next = world.say(&id, steps("fresh")).await;
    assert_eq!(world.turn_ended(&id, &next).await["outcome"], json!("completed"));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_script_engine_sessions_have_no_configuration_to_change() {
    let root = temp_dir();
    let instance = "dev-x7-config-script";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin(instance, 0)).await;
    let created = world.goal("tools/check", json!({})).await;
    world.settled_goal(created["goal_id"].as_str().expect("goal id"), "completed").await;
    let script = created["session_ids"][0].as_str().expect("the script session").to_string();
    let (_, detail) = world.get(&format!("/api/sessions/{script}")).await;
    assert_eq!((&detail["configs"], &detail["config_change"]), (&json!([]), &Value::Null), "{detail}");
    let (status, refused) = world
        .post(&format!("/api/sessions/{script}/config"), json!({ "config_id": "model", "value": "m2" }))
        .await;
    assert_eq!((status, &refused["code"]), (409, &json!("NON_INTERACTIVE_SESSION")), "{refused}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_config_failed_sessions_change_and_a_failed_close_drops_the_queued_change() {
    let root = temp_dir();
    let instance = "dev-x7-config-failed";
    let agents = root.path().join(format!("agents-{CLIENT}"));
    let world = World::open_with(root.path(), instance, &[CLIENT], |config| {
        config.adapters = Arc::new(MockAgents::with(
            &agents,
            instance,
            json!({ "linger_on_eof": true }),
            Arc::new(FaultProcessTree),
        ));
    })
    .await;
    let broken = world.chat(CLIENT, &["workspace_read"]).await;
    world.say(&broken, json!([{ "error": { "code": -32603, "message": "internal" } }])).await;
    let failed = world
        .wait_get(&format!("/api/sessions/{broken}"), "the broken turn fails", |status, body| {
            status == 200 && body["status"] == json!("failed")
        })
        .await;
    let model = change(&world, &broken, "model", "m2").await;
    let done = settled(&world, &broken, &model).await;
    assert_eq!(done["config_change"]["status"], json!("applied"), "{done}");
    assert_eq!(current(&done, "model"), json!("m2"));
    assert_eq!((&done["status"], &done["error"]), (&json!("failed"), &failed["error"]), "the failure stays: {done}");

    let id = world.chat(CLIENT, &["workspace_read"]).await;
    let path = format!("/api/sessions/{id}");
    let (status, closing) = world.post(&format!("{path}/close"), json!({})).await;
    assert_eq!(status, 200, "{closing}");
    let effort = change(&world, &id, "effort", "high").await;
    let (_, queued) = world.get(&path).await;
    assert_eq!(queued["config_change"]["status"], json!("queued"), "a close in flight queues the change: {queued}");
    let stuck = world
        .wait_get(&path, "the close leaves the agent behind", |status, body| {
            status == 200 && body["close_failed"] == json!(true)
        })
        .await;
    assert_eq!(
        (&stuck["config_change"]["id"], &stuck["config_change"]["status"], &stuck["config_change"]["error"]["code"]),
        (&json!(effort), &json!("failed"), &json!("CLOSE_FAILED")),
        "{stuck}"
    );
    assert_eq!(current(&stuck, "effort"), json!("low"));
    let (status, refused) = world
        .post(&format!("{path}/config"), json!({ "config_id": "effort", "value": "high" }))
        .await;
    assert_eq!((status, &refused["code"]), (409, &json!("CLOSE_FAILED")), "{refused}");
    world.close().await;
}
