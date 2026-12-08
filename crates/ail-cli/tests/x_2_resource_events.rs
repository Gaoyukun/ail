mod support;

use std::time::Duration;

use ail_testkit::{assert_event_contract, capture, temp_dir};
use serde_json::json;

use support::WAIT;
use support::jobs::{
    PERMISSIONS, RUST_TEST, field, gated, go, job_row, resource_plugin, run, running, session_cwd, started, wait_job,
    wait_started,
};
use support::world::World;

const CLIENT: &str = "m1";
const EVENTS: [&str; 7] = [
    "resource.hit",
    "resource.multi_hit_rejected",
    "resource.queued",
    "resource.granted",
    "resource.released",
    "resource.cancelled",
    "http.page_limit_rejected",
];

async fn queued(world: &World, session: &str, name: &str, position: &str) -> String {
    let text = run(world, session, &gated("cargo test", name, 0), 1).await;
    assert_eq!((field(&text, "status: "), field(&text, "queue_position: ")), ("queued", position), "{text}");
    field(&text, "job_id: ").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_resource_events_follow_the_contract_and_a_desk_restart_keeps_the_queue_order() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x-2-resources";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &resource_plugin()).await;
    let (first, second) = (world.chat(CLIENT, PERMISSIONS).await, world.chat(CLIENT, PERMISSIONS).await);
    let (one, two) = (session_cwd(&world, &first).await, session_cwd(&world, &second).await);

    let holder = running(&world, &first, &gated("cargo test", "holder", 0)).await;
    let older = queued(&world, &second, "older", "1").await;
    let newer = queued(&world, &first, "newer", "2").await;
    let dropped = queued(&world, &second, "dropped", "3").await;
    let (status, killed) = world.post(&format!("/api/jobs/{dropped}/kill"), json!({})).await;
    assert_eq!(status, 202, "{killed}");
    let refused = world.call(&first, "run", json!({ "command": "cargo test; nvidia-smi", "wait_s": 1 })).await;
    assert_eq!(refused["isError"], json!(true), "{refused}");
    let (status, over) = world.get("/api/jobs?limit=201").await;
    assert_eq!((status, &over["code"]), (400, &json!("PAGE_LIMIT_EXCEEDED")), "{over}");

    let world = world.restart_desk().await;
    go(&one, "holder");
    wait_job(&world, &holder, "the holder exits", |row| row.state == "exited").await;
    wait_job(&world, &older, "the older queued job runs first after the restart", |row| row.state == "running").await;
    wait_started(&two, "older").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(job_row(&world, &newer).expect("newer").state, "queued");
    assert!(!started(&one, "newer"));
    go(&two, "older");
    let older_row = wait_job(&world, &older, "older exits", |row| row.state == "exited").await;
    let newer_row = wait_job(&world, &newer, "newer runs last", |row| row.state == "running").await;
    assert!(newer_row.started_at >= older_row.ended_at, "{older_row:?} {newer_row:?}");
    go(&one, "newer");
    wait_job(&world, &newer, "newer exits", |row| row.state == "exited").await;
    assert!(!started(&two, "dropped"));

    for name in EVENTS {
        let record = logs.wait_for(instance, name, WAIT);
        assert_event_contract(&record, name);
    }
    let rust_test = |name: &str| {
        logs.named(instance, name)
            .into_iter()
            .filter(|record| record["key"] == json!(RUST_TEST))
            .count()
    };
    assert_eq!(rust_test("resource.granted"), 3, "holder, older, newer");
    assert_eq!(rust_test("resource.released"), 3);
    assert_eq!(rust_test("resource.cancelled"), 1);
    world.close().await;
}
