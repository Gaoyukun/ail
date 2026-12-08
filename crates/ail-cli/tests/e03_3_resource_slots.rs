mod support;

use std::time::Duration;

use ail_testkit::temp_dir;
use serde_json::json;

use support::jobs::{
    PERMISSIONS, RUST_TEST, field, gated, go, has_field, job_row, resource_plugin, run, running, session_cwd, started,
    tool, wait_job, wait_started, wakes,
};
use support::world::World;

const A: &str = "m1";
const B: &str = "m2";
const C: &str = "m3";

async fn queued(world: &World, session: &str, command: &str, position: usize) -> String {
    let text = run(world, session, command, 1).await;
    assert_eq!(field(&text, "status: "), "queued", "{text}");
    assert_eq!(field(&text, "resource: "), RUST_TEST, "{text}");
    assert_eq!(field(&text, "queue_position: "), position.to_string(), "{text}");
    let id = field(&text, "job_id: ").to_string();
    let row = job_row(world, &id).unwrap_or_else(|| panic!("the Desk lists the queued job {id}"));
    assert_eq!((row.state.as_str(), row.resource.as_deref()), ("queued", Some(RUST_TEST)), "{row:?}");
    assert_eq!((row.started_at, row.log_bytes), (None, 0), "a queued job has not started: {row:?}");
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_3_resource_slots_are_fifo_per_machine_and_cfg_overrides_the_plugin_capacity() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e03-3-slots", &[A, B, C]).await;
    world.configure(A, A, &resource_plugin()).await;
    world.set_capacity(&[(RUST_TEST, B, 2)]).await;
    let (sa, sb, sc) = (
        world.chat(A, PERMISSIONS).await,
        world.chat(B, PERMISSIONS).await,
        world.chat(C, PERMISSIONS).await,
    );
    let (ca, cb, cc) = (session_cwd(&world, &sa).await, session_cwd(&world, &sb).await, session_cwd(&world, &sc).await);

    let a1 = running(&world, &sa, &gated("cargo test -p a", "a1", 0)).await;
    let shown = tool(&world, &sa, "job", json!({ "id": a1 })).await;
    assert_eq!(field(&shown, "status: "), "running", "{shown}");
    assert_eq!(field(&shown, "resource_slot: "), "granted", "{shown}");
    let a2 = queued(&world, &sa, &gated("cargo  test -p a", "a2", 0), 1).await;

    let b1 = running(&world, &sb, &gated("cargo test -p b", "b1", 0)).await;
    let b2 = running(&world, &sb, &gated("cargo test -p b", "b2", 0)).await;
    let b3 = queued(&world, &sb, &gated("cargo test -p b", "b3", 0), 1).await;
    let shown = tool(&world, &sb, "job", json!({ "id": b2 })).await;
    assert!(!has_field(&shown, "note: "), "capacity 2 is not exclusive: {shown}");

    let c1 = running(&world, &sc, &gated("cargo test -p c", "c1", 0)).await;
    let c2 = queued(&world, &sc, &gated("cargo test -p c", "c2", 0), 1).await;

    tokio::time::sleep(Duration::from_millis(300)).await;
    for (cwd, name) in [(&ca, "a2"), (&cb, "b3"), (&cc, "c2")] {
        assert!(!started(cwd, name), "{name} started while its machine's slots were full");
    }

    go(&ca, "a1");
    let a1_row = wait_job(&world, &a1, "a1 exits", |row| row.state == "exited").await;
    let a2_row = wait_job(&world, &a2, "a2 gets the slot a1 gave back", |row| row.state == "running").await;
    wait_started(&ca, "a2").await;
    assert!(
        a2_row.started_at.expect("a2 started") >= a1_row.ended_at.expect("a1 ended"),
        "the two cargo test runs on A are strictly serial: {a1_row:?} {a2_row:?}"
    );
    wakes(&world, &sa, 1).await;

    go(&cb, "b1");
    wait_job(&world, &b3, "b3 gets the slot b1 gave back", |row| row.state == "running").await;
    wait_started(&cb, "b3").await;
    go(&cc, "c1");
    wait_job(&world, &c2, "c2 gets the slot c1 gave back", |row| row.state == "running").await;
    wait_started(&cc, "c2").await;

    for (cwd, name) in [(&ca, "a2"), (&cb, "b2"), (&cb, "b3"), (&cc, "c2")] {
        go(cwd, name);
    }
    for id in [&a2, &b1, &b2, &b3, &c1, &c2] {
        let row = wait_job(&world, id, "the job exits", |row| row.state == "exited").await;
        assert_eq!(row.exit_code, Some(0), "{id}: {row:?}");
    }
    wakes(&world, &sa, 2).await;
    wakes(&world, &sb, 3).await;
    wakes(&world, &sc, 2).await;
    world.close().await;
}
