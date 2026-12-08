mod support;

use std::path::Path;
use std::time::Duration;

use ail_desk::Plane;
use ail_testkit::{assert_event_contract, capture, http_get, temp_dir};
use serde_json::{Value, json};

use support::{config, data_dir, four_planes_toml, open_page, request, seed_session, start};

const ROUTER: &str = "s_router";
const NODE: &str = "s_node";
const CHAT: &str = "s_chat";
const QUIET: Duration = Duration::from_millis(400);

fn seed(data: &Path) {
    seed_session(data, CHAT);
    let db = rusqlite::Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO sessions (id, owner, role, permissions, harness, client, machine_set, interactive, cwd, status, schedulable, process_alive, created_at)
           VALUES ('s_router', 'server', 'router', '[]', 'claude', 'c1', '[]', 1, '.', 'ready', 1, 1, 0);
         INSERT INTO goals (id, kind, title, state, playbook_template, playbook_inputs, created_at)
           VALUES ('g_node', 'Playbook', 'node', 'running', 'tools/check', '{}', 0);
         INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, budget_exempt, title, request, state, created_at)
           VALUES ('w_node', 'g_node', 'app', 'worker', 'execute', 'chat', 'tools/check-flow', 'none', 0, 'node', '{}', 'waiting', 0);
         INSERT INTO sessions (id, owner, workflow_id, node_id, goal_id, role, permissions, harness, client, machine_set, interactive, cwd, status, schedulable, process_alive, task_state, created_at)
           VALUES ('s_node', 'workflow', 'w_node', 'chat', 'g_node', 'chatter', '[]', 'claude', 'c2', '[]', 1, '.', 'ready', 0, 1, 'active', 0);",
    )
    .expect("seed a Router and a taken-over workflow node");
}

async fn detail(addr: std::net::SocketAddr, id: &str) -> Value {
    let response = http_get(addr, &format!("/api/sessions/{id}")).await;
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()
}

fn switch(session: &Value) -> (Value, Value, Value) {
    (session["schedulable"].clone(), session["talking"].clone(), session["paused"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_takeover_and_handback_routes_on_control() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-5-routes";
    let handle = start(config(root.path(), instance, &four_planes_toml(&[]))).await;
    seed(&data_dir(root.path()));
    let control = handle.addrs(Plane::Control)[0];
    let readonly = handle.addrs(Plane::Readonly)[0];
    assert_eq!(switch(&detail(control, ROUTER).await), (json!(true), json!(false), json!(false)));
    assert_eq!(switch(&detail(control, NODE).await), (json!(false), json!(true), json!(false)), "a taken-over node at ready is talking");

    let mut page = open_page(control, None).await.unwrap_or_else(|status| panic!("/api/live answered {status}"));
    assert_eq!(page.expect("hello").await["t"], "hello");

    let paused = request(control, "POST", &format!("/api/sessions/{ROUTER}/takeover")).await;
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert_eq!(paused.json(), json!({ "session_id": ROUTER, "turn_id": null }));
    assert_eq!(switch(&detail(readonly, ROUTER).await), (json!(false), json!(false), json!(true)), "an ops pause of the Router");
    let changed = page.collect(QUIET, |m| m["t"] == "changed").await;
    assert!(
        changed.contains(&json!({ "t": "changed", "kind": "session", "id": ROUTER })),
        "the change is pushed: {changed:?}"
    );
    let record = logs.wait_for(instance, "session.state", Duration::from_secs(10));
    assert_event_contract(&record, "session.state");
    assert_eq!(
        (&record["session_id"], &record["field"], &record["from"], &record["to"], &record["trigger"]),
        (&json!(ROUTER), &json!("schedulable"), &json!("true"), &json!("false"), &json!("takeover"))
    );

    let back = request(control, "POST", &format!("/api/sessions/{ROUTER}/handback")).await;
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(switch(&detail(control, ROUTER).await), (json!(true), json!(false), json!(false)));
    let flipped: Vec<(Value, Value, Value)> = logs
        .named(instance, "session.state")
        .iter()
        .filter(|record| record["field"] == json!("schedulable"))
        .map(|record| (record["from"].clone(), record["to"].clone(), record["trigger"].clone()))
        .collect();
    assert_eq!(
        flipped,
        [
            (json!("true"), json!("false"), json!("takeover")),
            (json!("false"), json!("true"), json!("handback")),
        ]
    );

    let stranded = request(control, "POST", &format!("/api/sessions/{NODE}/handback")).await;
    assert_eq!(stranded.status, 409, "{}", stranded.body);
    assert_eq!(stranded.json()["code"], json!("HANDBACK_NO_DRIVER"));
    assert_eq!(switch(&detail(control, NODE).await), (json!(false), json!(true), json!(false)));

    for action in ["takeover", "handback"] {
        let refused = request(control, "POST", &format!("/api/sessions/{CHAT}/{action}")).await;
        assert_eq!(refused.status, 400, "{action}: {}", refused.body);
        assert_eq!(refused.json()["code"], json!("INVALID_ARGUMENT"), "{action}");
        let absent = request(readonly, "POST", &format!("/api/sessions/{ROUTER}/{action}")).await;
        assert!(matches!(absent.status, 404 | 405), "{action} on readonly answered {}", absent.status);
    }
    handle.shutdown().await.expect("shutdown");
}
