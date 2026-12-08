mod support;

use std::time::{Duration, Instant};

use ail_testkit::{LogCapture, assert_event_contract, capture, temp_dir};
use serde_json::{Value, json};

use support::WAIT;
use support::world::World;

const INSTANCE: &str = "dev-e06-11-playbook-full-desk";
const KEY: &str = "UNBLOCK-6f1c";

const PLUGIN_YAML: &str = "version: 1
roles:
  - name: checker
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{\"state\":\"done\",\"summary\":\"checked\"}']
      timeout_s: 60
    permissions: [workspace_read]
  - name: signer
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{\"state\":\"blocked\",\"summary\":\"stuck\",\"reason\":\"the signing key is missing\"}', '--write-report-if-input-has', 'NEEDLE', '{\"state\":\"done\",\"summary\":\"signed\"}']
      timeout_s: 60
    permissions: [workspace_read]
workflows:
  - {name: lint-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: lint, role: checker}]}
  - {name: sign-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: sign, role: signer}]}
  - {name: ship-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: ship, role: checker}]}
goals:
  - name: release
    input_schema: {type: object, required: [target], properties: {target: {type: string}}}
    nodes:
      - {id: lint, workflow: lint-flow}
      - {id: sign, workflow: sign-flow}
      - {id: ship, workflow: ship-flow, depends_on: [lint, sign]}
";

fn node<'g>(goal: &'g Value, intent: &str) -> &'g Value {
    goal["workflows"]
        .as_array()
        .and_then(|workflows| workflows.iter().find(|w| w["intent"] == json!(intent)))
        .unwrap_or_else(|| panic!("goal has no node {intent}: {goal}"))
}

async fn watch(world: &World, goal_id: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let path = format!("/api/goals/{goal_id}");
    let deadline = Instant::now() + WAIT;
    loop {
        let (status, goal) = world.get_readonly(&path).await;
        if status == 200 && done(&goal) {
            return goal;
        }
        assert!(Instant::now() < deadline, "{what}: readonly GET {path} answered {status} {goal}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn events(world: &World) -> i64 {
    world
        .desk_db()
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .expect("count the events")
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_playbook_full_desk_blocked_node_fails_in_place_and_send_delivers() {
    let logs: LogCapture = capture();
    let root = temp_dir();
    let world = World::open(root.path(), INSTANCE, &["c1", "c2"]).await;
    world.configure("c1", "c2", &PLUGIN_YAML.replace("NEEDLE", KEY)).await;

    let created = world.goal("tools/release", json!({ "target": "src" })).await;
    let goal_id = created["goal_id"].as_str().expect("goal id").to_string();
    assert_eq!(created["workflow_ids"].as_array().map(Vec::len), Some(3), "{created}");
    assert_eq!(created["session_ids"].as_array().map(Vec::len), Some(2), "{created}");

    let failed = watch(&world, &goal_id, "the blocked node fails the Playbook in place", |goal| {
        goal["state"] == json!("failed") && node(goal, "lint")["state"] == json!("done")
    })
    .await;
    let sign = node(&failed, "sign");
    assert_eq!(sign["state"], json!("failed"), "{failed}");
    assert_eq!(sign["fault"]["kind"], json!("orphan_blocked"), "{failed}");
    assert_eq!(sign["fault"]["reason"], json!("the signing key is missing"), "{failed}");
    assert_eq!(node(&failed, "ship")["state"], json!("pending"), "{failed}");
    assert_eq!(events(&world), 0, "no event goes to the Router");

    let sign_id = sign["id"].as_str().expect("workflow id").to_string();
    let (status, receipt) = world
        .post(
            &format!("/api/workflows/{sign_id}/send"),
            json!({ "message": format!("{KEY}: the key is in place") }),
        )
        .await;
    assert_eq!(status, 200, "{receipt}");
    assert_eq!(receipt["target_node_id"], json!("sign"), "{receipt}");

    let completed = watch(&world, &goal_id, "the unblocked Playbook delivers", |goal| {
        goal["state"] == json!("completed")
    })
    .await;
    for intent in ["lint", "sign", "ship"] {
        let workflow = node(&completed, intent);
        assert_eq!((&workflow["state"], &workflow["fault"]), (&json!("done"), &Value::Null), "{intent}: {completed}");
    }
    assert!(completed["finished_at"].is_i64(), "{completed}");
    assert_eq!(events(&world), 0, "delivery wakes no Router");
    world.close().await;

    let created_logs = logs.named(INSTANCE, "goal.created");
    let record = created_logs
        .iter()
        .find(|record| record["goal_id"] == json!(goal_id))
        .unwrap_or_else(|| panic!("goal.created for {goal_id}: {created_logs:?}"));
    assert_event_contract(record, "goal.created");
    assert_eq!((&record["template"], &record["input_valid"]), (&json!("tools/release"), &json!(true)));

    let orphaned = logs.named(INSTANCE, "workflow.orphan_failed");
    let [record] = orphaned.as_slice() else {
        panic!("one orphan failure is logged: {orphaned:?}");
    };
    assert_event_contract(record, "workflow.orphan_failed");
    assert_eq!(
        (&record["workflow_id"], &record["kind"], &record["reason"]),
        (&json!(sign_id), &json!("orphan_blocked"), &json!("the signing key is missing"))
    );
}
