mod support;

use std::time::Duration;

use ail_testkit::{capture, temp_dir};
use serde_json::json;

use support::WAIT;
use support::jobs::{GPU, PERMISSIONS, RUST_TEST, gated, resource_plugin, session_cwd, started};
use support::world::{World, result_text};

const CLIENT: &str = "m1";

#[tokio::test(flavor = "multi_thread")]
async fn e03_5_a_command_on_two_resources_is_refused_before_anything_starts() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e03-5-multi";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &resource_plugin()).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;

    let result = world
        .call(&session, "run", json!({ "command": gated("cargo test && nvidia-smi", "both", 0), "wait_s": 5 }))
        .await;
    assert_eq!(result["isError"], json!(true), "{result}");
    let text = result_text(&result);
    assert!(text.starts_with("RESOURCE_MULTI_HIT: "), "{text}");
    assert!(text.contains(RUST_TEST) && text.contains(GPU), "both resources are named: {text}");

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!started(&cwd, "both"), "no child process ran");
    let rows: i64 = world
        .desk_db()
        .query_row("SELECT COUNT(*) FROM background_jobs", [], |row| row.get(0))
        .expect("count jobs");
    assert_eq!(rows, 0, "no job was recorded");
    let jobs = root.path().join(format!("state-{CLIENT}")).join("jobs");
    let made: Vec<_> = std::fs::read_dir(&jobs)
        .expect("jobs directory")
        .map(|entry| entry.expect("jobs entry").path())
        .filter(|path| path.is_dir())
        .collect();
    assert!(made.is_empty(), "no job directory: {made:?}");

    let rejected = logs.wait_for(instance, "resource.multi_hit_rejected", WAIT);
    assert_eq!(rejected["session_id"], json!(session), "{rejected:?}");
    let keys = rejected["keys"].as_str().expect("keys");
    assert!(keys.contains(RUST_TEST) && keys.contains(GPU), "{rejected:?}");
    world.close().await;
}
