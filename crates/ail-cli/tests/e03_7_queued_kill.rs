mod support;

use std::time::Duration;

use ail_testkit::{capture, temp_dir};
use serde_json::{Value, json};

use support::WAIT;
use support::jobs::{
    PERMISSIONS, RUST_TEST, field, gated, go, job_row, resource_plugin, run, running, session_cwd, started, tool,
    wait_job, wakes,
};
use support::world::World;

const CLIENT: &str = "m1";

fn cancelled(logs: &ail_testkit::LogCapture, instance: &str) -> Vec<Value> {
    logs.named(instance, "resource.cancelled")
        .into_iter()
        .filter(|record| record["key"] == json!(RUST_TEST))
        .map(|record| json!({ "key": record["key"], "client": record["client"], "reason": record["reason"] }))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_7_a_killed_queued_job_leaves_the_queue_and_never_starts() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e03-7-queued-kill";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &resource_plugin()).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;

    let j1 = running(&world, &session, &gated("cargo test", "j1", 0)).await;
    let mut queued = Vec::new();
    for (name, position) in [("j2", "1"), ("j3", "2")] {
        let text = run(&world, &session, &gated("cargo test", name, 0), 1).await;
        assert_eq!((field(&text, "status: "), field(&text, "queue_position: ")), ("queued", position), "{text}");
        queued.push(field(&text, "job_id: ").to_string());
    }
    let [j2, j3] = queued.try_into().expect("two queued jobs");

    let (status, killed) = world.post(&format!("/api/jobs/{j2}/kill"), json!({})).await;
    assert_eq!((status, &killed), (202, &json!({ "id": j2, "state": "killed" })));
    let row = job_row(&world, &j2).expect("j2");
    assert_eq!((row.state.as_str(), row.started_at), ("killed", None), "{row:?}");
    let expected = json!({ "key": RUST_TEST, "client": CLIENT, "reason": "job kill" });
    assert_eq!(cancelled(&logs, instance), [expected.clone()]);
    wakes(&world, &session, 1).await;
    let (status, again) = world.post(&format!("/api/jobs/{j2}/kill"), json!({})).await;
    assert_eq!((status, &again["code"]), (409, &json!("JOB_ENDED")), "{again}");

    let shown = tool(&world, &session, "job", json!({ "id": j3, "kill": true })).await;
    assert_eq!(field(&shown, "status: "), "killed", "{shown}");
    let row = wait_job(&world, &j3, "the Desk takes j3 off the queue", |row| row.state == "killed").await;
    assert_eq!(row.started_at, None, "{row:?}");
    let deadline = std::time::Instant::now() + WAIT;
    while cancelled(&logs, instance).len() < 2 {
        assert!(std::time::Instant::now() < deadline, "{:?}", cancelled(&logs, instance));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(cancelled(&logs, instance), [expected.clone(), expected]);

    go(&cwd, "j1");
    wait_job(&world, &j1, "j1 exits", |row| row.state == "exited").await;
    logs.wait_for(instance, "resource.released", WAIT);
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (id, name) in [(&j2, "j2"), (&j3, "j3")] {
        assert!(!started(&cwd, name), "{name} ran after the slot came free");
        let row = job_row(&world, id).expect("row");
        assert_eq!((row.state.as_str(), row.started_at), ("killed", None), "{row:?}");
    }
    let granted = logs.named(instance, "resource.granted");
    assert_eq!(
        granted.iter().filter(|record| record["key"] == json!(RUST_TEST)).count(),
        1,
        "only j1 was ever granted: {granted:?}"
    );
    let woken = wakes(&world, &session, 2).await;
    assert_eq!(woken.len(), 2, "j2's kill and j1's end come back; j3's end was shown by its own kill: {woken:?}");
    world.close().await;
}
