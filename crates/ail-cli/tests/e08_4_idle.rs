mod support;

use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_harness::OsProcessTree;
use ail_testkit::{
    FaultProcessTree, LogCapture, ManualClock, assert_event_contract, capture, contract_yaml, process_alive,
    temp_dir,
};
use serde_json::{Map, Value, json};

use support::WAIT;
use support::world::{MockAgents, World, session_opens};

const CLIENT: &str = "c1";
const START: i64 = 1_800_000_000_000;

fn idle_ms() -> i64 {
    let minutes = contract_yaml("harness/defs.yaml")["globals"]["idle_close_minutes"]
        .as_i64()
        .expect("globals.idle_close_minutes");
    minutes * 60_000
}

fn steps(text: &str) -> Value {
    json!({ "text": json!([{ "agent_message_chunk": text }, { "end": "end_turn" }]).to_string() })
}

fn session_logs(logs: &LogCapture, instance: &str, event: &str, id: &str) -> Vec<Map<String, Value>> {
    let records: Vec<_> = logs
        .named(instance, event)
        .into_iter()
        .filter(|record| record.get("session_id") == Some(&json!(id)))
        .collect();
    assert!(!records.is_empty(), "no {event} for {id}");
    records
}

fn pids(record: &Map<String, Value>, field: &str) -> Vec<u32> {
    let text = record
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{field} is not text: {record:?}"));
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{field} is not a pid list ({e}): {record:?}"))
}

fn kill(pid: u32) {
    let pid = pid.to_string();
    let status = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).status()
    } else {
        Command::new("kill").args(["-9", &pid]).status()
    }
    .unwrap_or_else(|e| panic!("kill {pid}: {e}"));
    assert!(status.success(), "kill {pid}: {status}");
}

async fn gone(pid: u32) {
    let deadline = Instant::now() + WAIT;
    while process_alive(pid) {
        assert!(Instant::now() < deadline, "process {pid} is still alive");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_idle_close_only_flips_process_alive_and_the_next_message_cold_resumes() {
    let logs = capture();
    let instance = "dev-e08-4-idle";
    let root = temp_dir();
    let clock = Arc::new(ManualClock::new(START));
    let world = World::open_clocked(root.path(), instance, &[CLIENT], clock.clone(), |_| {}).await;
    let chat = world.chat(CLIENT, &["workspace_read"]).await;
    let turn = world.say(&chat, json!([{ "agent_message_chunk": "hi" }, { "end": "end_turn" }])).await;
    world.turn_ended(&chat, &turn).await;
    let broken = world.chat(CLIENT, &["workspace_read"]).await;
    world.say(&broken, json!([{ "error": { "code": -32603, "message": "internal" } }])).await;
    let failed = world
        .wait_get(&format!("/api/sessions/{broken}"), "the broken turn fails", |status, body| {
            status == 200 && body["status"] == json!("failed")
        })
        .await;
    assert_eq!(failed["process_alive"], json!(true), "{failed}");
    for id in [&chat, &broken] {
        let (_, detail) = world.get(&format!("/api/sessions/{id}")).await;
        assert_eq!(detail["idle_close_at"], json!(START + idle_ms()), "{detail}");
    }

    clock.advance(idle_ms());
    let (status, poked) = world.post(&format!("/api/sessions/{chat}/cancel"), json!({})).await;
    assert_eq!((status, &poked["turn_id"]), (200, &Value::Null), "a commit wakes the tick scheduler: {poked}");
    let mut idle = Vec::new();
    for id in [&chat, &broken] {
        idle.push(
            world
                .wait_get(&format!("/api/sessions/{id}"), "the idle session is reclaimed", |status, body| {
                    status == 200 && body["process_alive"] == json!(false)
                })
                .await,
        );
    }
    let fields = |s: &Value| (s["status"].clone(), s["task_state"].clone(), s["idle_close_at"].clone(), s["close_sent_at"].clone());
    assert_eq!(fields(&idle[0]), (json!("ready"), Value::Null, Value::Null, Value::Null), "{}", idle[0]);
    assert_eq!(fields(&idle[1]), (json!("failed"), Value::Null, Value::Null, Value::Null), "{}", idle[1]);
    assert_eq!(idle[1]["error"], failed["error"], "the reclaim keeps the failure");
    for id in [&chat, &broken] {
        let closed = session_logs(&logs, instance, "session.closed", id);
        let killed = pids(&closed[0], "killed_pids");
        assert!(!killed.is_empty(), "{closed:?}");
        for pid in killed {
            assert!(!process_alive(pid), "the agent {pid} of {id} is gone");
        }
        let flipped = session_logs(&logs, instance, "session.state", id)
            .into_iter()
            .find(|r| r.get("field") == Some(&json!("process_alive")) && r.get("to") == Some(&json!("false")))
            .unwrap_or_else(|| panic!("{id} logs process_alive -> false"));
        assert_event_contract(&flipped, "session.state");
        assert_eq!(flipped.get("trigger"), Some(&json!("closed")));
    }

    let (status, sent) = world.post(&format!("/api/sessions/{chat}/messages"), steps("back")).await;
    assert_eq!((status, &sent["turn_id"]), (200, &Value::Null), "the message waits for the cold start: {sent}");
    let resumed = world
        .wait_get(&format!("/api/sessions/{chat}"), "the message cold-resumes the chat", |status, body| {
            status == 200 && body["status"] == json!("ready") && body["turns"][1]["outcome"] == json!("completed")
        })
        .await;
    assert_eq!(resumed["process_alive"], json!(true), "{resumed}");
    assert_eq!(
        session_opens(&root.path().join(format!("agents-{CLIENT}"))),
        ["session/new", "session/new", "session/resume"],
        "the cold start resumes the reclaimed chat"
    );
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_idle_cold_start_without_resume_fails_and_logs_resume_required() {
    let logs = capture();
    let instance = "dev-e08-4-no-resume";
    let root = temp_dir();
    let agents = root.path().join(format!("agents-{CLIENT}"));
    let world = World::open_with(root.path(), instance, &[CLIENT], |config| {
        config.adapters = Arc::new(MockAgents::with(
            &agents,
            instance,
            json!({ "capabilities": {} }),
            Arc::new(OsProcessTree::new()),
        ));
    })
    .await;
    let id = world.chat(CLIENT, &["workspace_read"]).await;
    let (status, closed) = world.post(&format!("/api/sessions/{id}/close"), json!({})).await;
    assert_eq!(status, 200, "{closed}");
    world
        .wait_get(&format!("/api/sessions/{id}"), "the chat is released", |status, body| {
            status == 200 && body["process_alive"] == json!(false)
        })
        .await;

    let (status, sent) = world.post(&format!("/api/sessions/{id}/messages"), steps("never")).await;
    assert_eq!(status, 200, "{sent}");
    let failed = world
        .wait_get(&format!("/api/sessions/{id}"), "the cold start fails", |status, body| {
            status == 200 && body["status"] == json!("failed")
        })
        .await;
    assert!(
        failed["error"].as_str().is_some_and(|e| e.starts_with("RESUME_UNSUPPORTED")),
        "{failed}"
    );
    assert_eq!(session_opens(&agents), ["session/new"], "no new session is opened in place of the old one");
    world.close().await;

    let required = session_logs(&logs, instance, "session.resume_required", &id);
    assert_event_contract(&required[0], "session.resume_required");
    assert!(
        required[0].get("reason").and_then(Value::as_str).is_some_and(|r| r.starts_with("RESUME_UNSUPPORTED")),
        "{required:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_close_failed_blocks_delivery_until_the_tree_is_confirmed_empty() {
    let logs = capture();
    let instance = "dev-e08-4-close-failed";
    let root = temp_dir();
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
    let id = world.chat(CLIENT, &["workspace_read"]).await;
    let path = format!("/api/sessions/{id}");
    let (status, refused) = world.post(&format!("{path}/confirm-close-failed"), json!({})).await;
    assert_eq!((status, &refused["code"]), (400, &json!("INVALID_ARGUMENT")), "{refused}");

    let (status, closing) = world.post(&format!("{path}/close"), json!({})).await;
    assert_eq!(status, 200, "{closing}");
    let (status, queued) = world.post(&format!("{path}/messages"), steps("after the confirm")).await;
    assert_eq!((status, &queued["turn_id"]), (200, &Value::Null), "a message sent while closing waits: {queued}");
    let failed = world
        .wait_get(&path, "the close leaves the agent behind", |status, body| {
            status == 200 && body["close_failed"] == json!(true)
        })
        .await;
    assert_eq!(
        (&failed["status"], &failed["process_alive"], &failed["close_sent_at"]),
        (&json!("failed"), &json!(true), &Value::Null),
        "{failed}"
    );
    assert!(failed["error"].as_str().is_some_and(|e| e.starts_with("CLOSE_FAILED")), "{failed}");
    let (status, blocked) = world.post(&format!("{path}/messages"), steps("blocked")).await;
    assert_eq!((status, &blocked["code"]), (409, &json!("CLOSE_FAILED")), "{blocked}");
    let survivors = pids(&session_logs(&logs, instance, "session.close_failed", &id)[0], "surviving_pids");
    let [survivor] = survivors[..] else {
        panic!("one agent survives: {survivors:?}");
    };
    assert!(process_alive(survivor));

    let (status, confirming) = world.post(&format!("{path}/confirm-close-failed"), json!({})).await;
    assert_eq!(status, 200, "{confirming}");
    let (_, inflight) = world.get(&path).await;
    assert!(inflight["close_sent_at"].is_i64(), "the confirm is a close in flight: {inflight}");
    let (status, again) = world.post(&format!("{path}/confirm-close-failed"), json!({})).await;
    assert_eq!(status, 200, "{again}");
    let still = world
        .wait_get(&path, "the confirm finds the agent still there", |status, body| {
            status == 200 && body["close_sent_at"].is_null()
        })
        .await;
    assert_eq!((&still["status"], &still["close_failed"]), (&json!("failed"), &json!(true)), "{still}");
    let failures = session_logs(&logs, instance, "session.close_failed", &id);
    assert_eq!(failures.len(), 4, "two closes, each logged by the daemon and the desk: {failures:?}");
    for record in &failures {
        assert_event_contract(record, "session.close_failed");
        assert_eq!(pids(record, "surviving_pids"), [survivor]);
    }

    kill(survivor);
    gone(survivor).await;
    let (status, confirmed) = world.post(&format!("{path}/confirm-close-failed"), json!({})).await;
    assert_eq!(status, 200, "{confirmed}");
    let resumed = world
        .wait_get(&path, "the cleared session cold-starts with the queued message", |status, body| {
            status == 200 && body["status"] == json!("ready") && body["turns"][0]["outcome"] == json!("completed")
        })
        .await;
    assert_eq!(
        (&resumed["close_failed"], &resumed["error"], &resumed["process_alive"]),
        (&json!(false), &Value::Null, &json!(true)),
        "{resumed}"
    );
    assert_eq!(session_opens(&agents), ["session/new", "session/resume"]);
    world.close().await;
}
