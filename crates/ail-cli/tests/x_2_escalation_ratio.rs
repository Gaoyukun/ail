mod support;

use ail_testkit::{assert_event_contract, capture, temp_dir};
use serde_json::json;

use support::world::World;

const CLIENT: &str = "c1";
const INSTANCE: &str = "dev-x2-escalation-ratio";
const SNAPSHOT: &str = "goal.escalation_snapshot";
const PLUGIN_YAML: &str = "version: 1
roles:
  - name: planner
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--sleep-ms', '30000', '--write-report', '{\"state\":\"done\",\"summary\":\"planned\"}']
      timeout_s: 120
    permissions: [workspace_read, workflow_dispatch, workflow_control]
workflows:
  - {name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{node: plan, role: planner}]}
";

#[tokio::test(flavor = "multi_thread")]
async fn x_2_goal_escalation_snapshot_is_logged_when_an_epic_ends() {
    let logs = capture();
    let root = temp_dir();
    let world = World::open(root.path(), INSTANCE, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, PLUGIN_YAML).await;
    let (status, created) = world
        .post(
            "/api/goals",
            json!({ "kind": "Epic", "project": "app", "title": "split payments", "template": "tools/plan-flow" }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let goal_id = created["goal_id"].as_str().expect("goal id").to_string();
    let (status, goal) = world.get(&format!("/api/goals/{goal_id}")).await;
    assert_eq!(status, 200, "{goal}");
    assert_eq!(goal["escalation"], json!({ "by_module": {} }), "{goal}");
    assert!(logs.named(INSTANCE, SNAPSHOT).is_empty(), "a running Epic logs no snapshot");

    let (status, body) = world
        .post(&format!("/api/goals/{goal_id}/terminate"), json!({ "reason": "payments are cancelled" }))
        .await;
    assert_eq!(status, 200, "{body}");
    let logged = logs.named(INSTANCE, SNAPSHOT);
    let [record] = logged.as_slice() else {
        panic!("one snapshot is logged when the Epic ends: {logged:?}");
    };
    assert_event_contract(record, SNAPSHOT);
    assert_eq!((&record["goal_id"], &record["by_module"]), (&json!(goal_id), &json!("{}")), "{record:?}");
    world.close().await;
}
