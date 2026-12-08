mod support;

use std::fs;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ail_engine::zones::sessions::IDLE_WAKE_TURNS_MAX;
use ail_engine::zones::tools::jobs::JOB_SILENT_MS;
use ail_testkit::{ManualClock, assert_event_contract, capture, temp_dir};
use serde_json::{Value, json};

use support::WAIT;
use support::world::World;

const CLIENT: &str = "c1";
const LONG_JOB: &str = if cfg!(windows) { "Start-Sleep -Seconds 600" } else { "sleep 600" };

const PLUGIN_YAML: &str = "version: 1
roles:
  - {name: waiter, prompt: prompts/waiter.md, permissions: [workspace_read]}
workflows:
  - {name: wait-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: wait, role: waiter}]}
";

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock is after 1970");
    i64::try_from(since.as_millis()).expect("ms fit in i64")
}

fn script_agent(world: &World, steps: Value) {
    let path = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.json");
    let scenario = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut scenario: Value =
        serde_json::from_str(&scenario).unwrap_or_else(|e| panic!("{} is not JSON ({e}): {scenario}", path.display()));
    scenario["envelope_steps"] = steps;
    fs::write(&path, scenario.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_11_desk_logs_session_stall_guard_when_idle_wake_turns_turn_progress_into_blocked() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-11-guard-desk";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world
        .configure_files(CLIENT, CLIENT, PLUGIN_YAML, "", &[(".ail/prompts/waiter.md", "Wait for the build.")])
        .await;
    let report = json!({ "state": "progress", "summary": "waiting on the build", "wake_after_s": 1 });
    script_agent(
        &world,
        json!([{ "agent_message_chunk": format!("Waiting.\n```ail-report\n{report}\n```") }, { "end": "end_turn" }]),
    );
    let (status, created) = world
        .post(
            "/api/goals",
            json!({ "kind": "Story", "project": "app", "title": "wait for the build", "template": "tools/wait-flow" }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let workflow = text(&created["workflow_ids"][0]);
    let session = text(&created["session_ids"][0]);

    let guard = logs.wait_for(instance, "session.stall_guard", WAIT);
    assert_event_contract(&guard, "session.stall_guard");
    assert_eq!(
        (&guard["session_id"], &guard["workflow_id"], &guard["rule"], &guard["count"]),
        (&json!(session), &json!(workflow), &json!("idle_wake_turns"), &json!(IDLE_WAKE_TURNS_MAX)),
        "{guard:?}"
    );
    let detail = world
        .wait_get(&format!("/api/sessions/{session}"), "the guard blocks the node", |status, body| {
            status == 200 && body["task_state"] == json!("blocked")
        })
        .await;
    let triggers: Vec<Value> = detail["turns"]
        .as_array()
        .expect("turns")
        .iter()
        .map(|turn| turn["trigger"].clone())
        .collect();
    assert_eq!(triggers, [json!("instruction"), json!("wake"), json!("wake")], "{detail}");
    assert_eq!(logs.named(instance, "session.stall_guard").len(), 1);
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_11_desk_logs_job_silent_alert_once_for_a_job_silent_for_30_minutes() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-11-silent-desk";
    let clock = Arc::new(ManualClock::new(now_ms()));
    let world = World::open_clocked(root.path(), instance, &[CLIENT], clock.clone(), |_| {}).await;
    let chat = world.chat(CLIENT, &["workspace_read", "workspace_write"]).await;
    let turn = world
        .say(
            &chat,
            json!([{ "mcp_call": { "name": "run", "arguments": { "command": LONG_JOB, "wait_s": 0 } } }, { "end": "end_turn" }]),
        )
        .await;
    world.turn_ended(&chat, &turn).await;
    let listed = world
        .wait_get(&format!("/api/jobs?session_id={chat}"), "the job runs", |status, body| {
            status == 200 && body["items"].as_array().is_some_and(|items| items.len() == 1 && items[0]["state"] == json!("running"))
        })
        .await;
    let job = text(&listed["items"][0]["id"]);
    assert!(logs.named(instance, "job.silent_alert").is_empty());

    clock.advance(JOB_SILENT_MS + 60_000);
    let alert = logs.wait_for(instance, "job.silent_alert", WAIT);
    assert_event_contract(&alert, "job.silent_alert");
    assert_eq!((&alert["job_id"], &alert["session_id"]), (&json!(job), &json!(chat)), "{alert:?}");
    let silent_ms = alert["silent_ms"].as_i64().unwrap_or_else(|| panic!("silent_ms is a number: {alert:?}"));
    assert!((JOB_SILENT_MS..=JOB_SILENT_MS + 60_000).contains(&silent_ms), "{alert:?}");
    let stamped: Option<i64> = world
        .desk_db()
        .query_row("SELECT silent_alert_at FROM background_jobs WHERE id = ?1", [&job], |row| row.get(0))
        .expect("read the job");
    assert!(stamped.is_some(), "the alert is stamped on the job");
    clock.advance(JOB_SILENT_MS);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(logs.named(instance, "job.silent_alert").len(), 1, "one alert per silence");

    let (status, killed) = world.post(&format!("/api/jobs/{job}/kill"), json!({})).await;
    assert_eq!(status, 202, "{killed}");
    world
        .wait_get(&format!("/api/jobs?session_id={chat}"), "the job is killed", |status, body| {
            status == 200 && body["items"].as_array().is_some_and(|items| items.len() == 1 && items[0]["state"] == json!("killed"))
        })
        .await;
    world.close().await;
}
