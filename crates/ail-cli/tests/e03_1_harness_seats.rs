mod support;

use std::fs;
use std::time::{Duration, Instant};

use ail_testkit::{assert_event_contract, capture, temp_dir};
use serde_json::{Map, Value, json};

use support::WAIT;
use support::world::World;

const A: &str = "a";
const B: &str = "b";
const CLAUDE: &str = "core:harness:claude";

fn hold(session: &str) -> Value {
    json!([{ "agent_message_chunk": session }, { "on_cancel": { "end": "cancelled" } }])
}

async fn prompted(world: &World, client: &str, session: &str) {
    let log = world.root.join(format!("agents-{client}")).join("mock-agent.wire.jsonl");
    let deadline = Instant::now() + WAIT;
    loop {
        let wire = fs::read_to_string(&log).unwrap_or_else(|e| panic!("read {}: {e}", log.display()));
        if wire.lines().any(|line| line.contains("\"session/prompt\"") && line.contains(session)) {
            return;
        }
        assert!(Instant::now() < deadline, "the agent on {client} got no prompt for {session} within {WAIT:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn held(world: &World, client: &str, session: &str) -> String {
    let turn = world.say(session, hold(session)).await;
    prompted(world, client, session).await;
    turn
}

fn quick() -> Value {
    json!([{ "end": "end_turn" }])
}

async fn detail(world: &World, session: &str) -> Value {
    let (status, body) = world.get(&format!("/api/sessions/{session}")).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn chats(world: &World, client: &str, count: usize) -> Vec<String> {
    let mut ids = Vec::new();
    for _ in 0..count {
        ids.push(world.chat(client, &[]).await);
    }
    ids
}

async fn queue(world: &World, session: &str, steps: Value) {
    let (status, sent) = world
        .post(&format!("/api/sessions/{session}/messages"), json!({ "text": steps.to_string() }))
        .await;
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["turn_id"], Value::Null, "{session} waits for a seat: {sent}");
    assert_eq!(detail(world, session).await["status"], json!("queued"));
}

async fn stop(world: &World, session: &str) -> Value {
    let (status, stopped) = world.post(&format!("/api/sessions/{session}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{stopped}");
    stopped
}

async fn running_turn(world: &World, client: &str, session: &str) -> String {
    let body = world
        .wait_get(&format!("/api/sessions/{session}"), "the woken chat runs", |status, body| {
            status == 200 && body["status"] == json!("running") && body["open_turn"].is_string()
        })
        .await;
    prompted(world, client, session).await;
    body["open_turn"].as_str().expect("the open turn").to_string()
}

async fn completed(world: &World, session: &str) {
    world
        .wait_get(&format!("/api/sessions/{session}"), "the woken chat finishes its turn", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"]
                    .as_array()
                    .is_some_and(|turns| turns.iter().any(|t| t["outcome"] == json!("completed")))
        })
        .await;
}

fn sessions_of(records: &[Map<String, Value>], among: &[&String]) -> Vec<String> {
    records
        .iter()
        .filter_map(|record| record.get("session_id").and_then(Value::as_str))
        .filter(|id| among.iter().any(|wanted| wanted.as_str() == *id))
        .map(str::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_a_full_harness_on_one_machine_queues_chats_in_fifo_order_and_spares_the_other_machine() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e03-1-seats";
    let world = World::open(root.path(), instance, &[A, B]).await;
    world.set_capacity(&[(CLAUDE, A, 2)]).await;
    let ids = chats(&world, A, 4).await;
    let (s1, s2, s3, s4) = (&ids[0], &ids[1], &ids[2], &ids[3]);
    let on_b = world.chat(B, &[]).await;

    let t1 = held(&world, A, s1).await;
    let t2 = held(&world, A, s2).await;
    queue(&world, s3, hold(s3)).await;
    queue(&world, s4, quick()).await;
    let tb = world.say(&on_b, quick()).await;
    assert_eq!(world.turn_ended(&on_b, &tb).await["outcome"], json!("completed"), "{B} is not held up by {A}");

    stop(&world, s1).await;
    world.turn_ended(s1, &t1).await;
    let t3 = running_turn(&world, A, s3).await;
    assert_eq!(detail(&world, s4).await["status"], json!("queued"), "{s4} waits behind {s3}");
    stop(&world, s2).await;
    world.turn_ended(s2, &t2).await;
    completed(&world, s4).await;
    stop(&world, s3).await;
    world.turn_ended(s3, &t3).await;

    let queued = logs.named(instance, "resource.queued");
    let positions: Vec<(Value, Value, Value)> = queued
        .iter()
        .map(|record| (record["session_id"].clone(), record["client"].clone(), record["position"].clone()))
        .collect();
    assert_eq!(positions, [(json!(s3), json!(A), json!(1)), (json!(s4), json!(A), json!(2))], "{queued:?}");
    assert!(queued.iter().all(|record| record["key"] == json!(CLAUDE)));
    let granted = logs.named(instance, "resource.granted");
    assert_eq!(sessions_of(&granted, &[s3, s4]), [s3.clone(), s4.clone()], "{granted:?}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_stopping_a_queued_chat_takes_it_out_of_the_queue_and_it_is_never_woken() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e03-1-stop";
    let world = World::open(root.path(), instance, &[A]).await;
    world.set_capacity(&[(CLAUDE, A, 1)]).await;
    let ids = chats(&world, A, 2).await;
    let (s1, s2) = (&ids[0], &ids[1]);
    let t1 = held(&world, A, s1).await;
    queue(&world, s2, quick()).await;

    let stopped = stop(&world, s2).await;
    assert_eq!(stopped["turn_id"], Value::Null, "{stopped}");
    assert_eq!(detail(&world, s2).await["status"], json!("ready"));
    let cancelled = logs.wait_for(instance, "resource.cancelled", WAIT);
    assert_eq!(
        (&cancelled["session_id"], &cancelled["key"], &cancelled["client"], &cancelled["reason"]),
        (&json!(s2), &json!(CLAUDE), &json!(A), &json!("cancel")),
        "{cancelled:?}"
    );

    stop(&world, s1).await;
    world.turn_ended(s1, &t1).await;
    let after = detail(&world, s2).await;
    assert_eq!(after["status"], json!("ready"), "{after}");
    assert_eq!(after["turns"], json!([]), "the stopped chat never ran: {after}");
    assert!(sessions_of(&logs.named(instance, "resource.granted"), &[s2]).is_empty());
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_closing_a_running_chat_frees_its_seat_for_the_queue() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e03-1-close";
    let world = World::open(root.path(), instance, &[A]).await;
    world.set_capacity(&[(CLAUDE, A, 1)]).await;
    let ids = chats(&world, A, 2).await;
    let (s1, s2) = (&ids[0], &ids[1]);
    let t1 = held(&world, A, s1).await;
    queue(&world, s2, quick()).await;

    let (status, closed) = world.post(&format!("/api/sessions/{s1}/close"), json!({})).await;
    assert_eq!(status, 200, "{closed}");
    completed(&world, s2).await;
    let after = detail(&world, s1).await;
    assert_ne!(after["status"], json!("running"), "{after}");
    assert!(
        after["turns"]
            .as_array()
            .is_some_and(|turns| turns.iter().any(|t| t["id"] == json!(t1) && !t["outcome"].is_null())),
        "the closed chat's turn ended: {after}"
    );
    let released = logs.named(instance, "resource.released");
    assert!(released.iter().any(|record| record["session_id"] == json!(s1)), "{released:?}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_after_a_real_desk_restart_queued_chats_still_go_in_queued_at_order() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e03-1-restart";
    let world = World::open(root.path(), instance, &[A]).await;
    world.set_capacity(&[(CLAUDE, A, 1)]).await;
    let ids = chats(&world, A, 3).await;
    let (s1, later, first) = (&ids[0], &ids[1], &ids[2]);
    held(&world, A, s1).await;
    queue(&world, first, hold(first)).await;
    queue(&world, later, quick()).await;

    let world = world.restart_desk().await;
    let turn = running_turn(&world, A, first).await;
    assert_eq!(detail(&world, later).await["status"], json!("queued"), "{later} queued after {first}");
    stop(&world, first).await;
    world.turn_ended(first, &turn).await;
    completed(&world, later).await;
    let resumed = running_turn(&world, A, s1).await;
    stop(&world, s1).await;
    world.turn_ended(s1, &resumed).await;

    let granted = logs.named(instance, "resource.granted");
    assert_eq!(sessions_of(&granted, &[first, later]), [first.clone(), later.clone()], "{granted:?}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_harness_seat_events_are_logged_with_their_contract_fields() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x-2-seats";
    let world = World::open(root.path(), instance, &[A]).await;
    world.set_capacity(&[(CLAUDE, A, 1)]).await;
    let ids = chats(&world, A, 3).await;
    let (s1, s2, s3) = (&ids[0], &ids[1], &ids[2]);
    let t1 = held(&world, A, s1).await;
    queue(&world, s2, quick()).await;
    queue(&world, s3, quick()).await;
    stop(&world, s3).await;
    stop(&world, s1).await;
    world.turn_ended(s1, &t1).await;
    completed(&world, s2).await;

    for event in ["resource.hit", "resource.queued", "resource.granted", "resource.released", "resource.cancelled"] {
        let records = logs.named(instance, event);
        assert!(!records.is_empty(), "no {event}");
        for record in &records {
            assert_event_contract(record, event);
        }
    }
    let hits = logs.named(instance, "resource.hit");
    let hit = hits
        .iter()
        .find(|record| record["session_id"] == json!(s1))
        .unwrap_or_else(|| panic!("no resource.hit for {s1}: {hits:?}"));
    let keys: Value = serde_json::from_str(hit["keys"].as_str().expect("keys as JSON text")).expect("keys parse");
    assert_eq!((keys, &hit["source"]), (json!([CLAUDE]), &json!("turn")), "{hit:?}");
    let released = logs.named(instance, "resource.released");
    assert!(
        released.iter().any(|record| record["session_id"] == json!(s1) && record["next"] == json!(1)),
        "{released:?}"
    );
    let cancelled = logs.named(instance, "resource.cancelled");
    assert!(cancelled.iter().any(|record| record["session_id"] == json!(s3)), "{cancelled:?}");
    world.close().await;
}
