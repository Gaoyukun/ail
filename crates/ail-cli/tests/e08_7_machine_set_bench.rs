mod support;

use std::fs;
use std::path::Path;

use ail_testkit::{capture, temp_dir};
use serde_json::{Value, json};

use support::world::{World, result_text};
use support::{WAIT, clients};

async fn session_cwd(world: &World, session: &str) -> String {
    let (status, detail) = world.get(&format!("/api/sessions/{session}")).await;
    assert_eq!(status, 200, "{detail}");
    detail["cwd"]
        .as_str()
        .filter(|cwd| !cwd.is_empty())
        .unwrap_or_else(|| panic!("session {session} has no cwd: {detail}"))
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_single_machine_session_inspects_its_own_dir_and_stores_no_other_machines() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-inspect-self", &["m1"]).await;
    let session = world.chat("m1", &[]).await;
    let cwd = session_cwd(&world, &session).await;

    let result = world.call(&session, "inspect", json!({ "target": "self" })).await;
    assert_eq!(result["isError"], json!(false), "{result}");
    let shown: Value = serde_json::from_str(result_text(&result)).unwrap_or_else(|e| panic!("not JSON ({e}): {result}"));
    assert_eq!(shown["machine_set"], json!([{ "name": "m1", "cwd": cwd }]), "{shown}");
    assert_eq!(shown["cwd"], json!(cwd), "{shown}");

    let stored: String = world
        .desk_db()
        .query_row("SELECT machine_set FROM sessions WHERE id = ?1", [&session], |row| row.get(0))
        .expect("read sessions.machine_set");
    assert_eq!(stored, "[]");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_bench_runs_two_daemons_with_homes_calls_view_through_the_shim_and_reconnects() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-7-bench";
    let world = World::open(root.path(), instance, &["m1", "m2"]).await;

    let (m1, m2) = (world.home("m1"), world.home("m2"));
    assert!(m1.is_dir() && m2.is_dir(), "{} {}", m1.display(), m2.display());
    assert_ne!(m1, m2);
    for client in ["m1", "m2"] {
        for other in [format!("state-{client}"), format!("projects-{client}")] {
            assert_ne!(world.home(client), root.path().join(other).as_path());
        }
    }
    let listed = clients(&world.desk).await;
    for client in ["m1", "m2"] {
        assert!(
            listed.iter().any(|item| item["name"] == json!(client) && item["online"] == json!(true)),
            "{client} is online: {listed:?}"
        );
    }

    let session = world.chat("m1", &["workspace_read"]).await;
    let cwd = session_cwd(&world, &session).await;
    fs::write(Path::new(&cwd).join("bench.txt"), "bench-view").expect("write bench.txt");
    let result = world.call(&session, "view", json!({ "path": "bench.txt" })).await;
    assert_eq!(result["isError"], json!(false), "{result}");
    assert!(result_text(&result).contains("bench-view"), "{result}");
    logs.wait_for(instance, "mcp.tool_call", WAIT);
    let calls = logs.named(instance, "mcp.tool_call");
    assert!(
        calls.iter().any(|call| call["session_id"] == json!(session) && call["tool"] == json!("view") && call["outcome"] == json!("ok")),
        "{calls:?}"
    );

    world.set_capacity(&[("core:harness:claude", "m2", 1)]).await;
    let (status, capacities) = world.get("/api/cfg/resource-capacity").await;
    assert_eq!(status, 200, "{capacities}");
    assert_eq!(
        capacities["items"],
        json!([{ "resource": "core:harness:claude", "client_name": "m2", "capacity": 1 }])
    );

    world.sever("m2").await;
    let listed = clients(&world.desk).await;
    let online = |name: &str| listed.iter().find(|item| item["name"] == json!(name)).map(|item| item["online"].clone());
    assert_eq!(online("m2"), Some(json!(false)), "{listed:?}");
    assert_eq!(online("m1"), Some(json!(true)), "{listed:?}");
    world.restore("m2").await;
    assert!(
        clients(&world.desk).await.iter().all(|item| item["online"] == json!(true)),
        "both clients are back online"
    );
    world.close().await;
}
