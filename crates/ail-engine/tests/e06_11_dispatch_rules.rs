mod support;

use ail_engine::zones::sessions::PLAYBOOK_TOPOLOGY_FROZEN;
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, goal_created, module, work};

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_dispatch_into_a_playbook_is_refused() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-11-dispatch").await;
    let router = bench.router().await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the Playbook");
    let (goal_id, _, node_session, _) = goal_created(&created);
    let footprint = (bench.count("workflows").await, bench.count("sessions").await, bench.count("workflow_edges").await);

    let mut from_router = work("implement", "one more node");
    from_router.goal_id = Some(goal_id.clone());
    let err = bench.dispatch(&router, from_router).await.expect_err("the Router adds no node");
    assert_eq!(err.code, PLAYBOOK_TOPOLOGY_FROZEN, "{err}");
    assert_eq!(err.details.as_ref().map(|d| &d["goal_id"]), Some(&json!(goal_id)), "{err:?}");

    let err = bench.dispatch(&node_session, work("implement", "a helper")).await.expect_err("a node adds no node");
    assert_eq!(err.code, PLAYBOOK_TOPOLOGY_FROZEN, "{err}");
    let err = bench.dispatch_module(&node_session, module("ledger")).await.expect_err("a node adds no orchestrator");
    assert_eq!(err.code, PLAYBOOK_TOPOLOGY_FROZEN, "{err}");

    assert_eq!(
        (bench.count("workflows").await, bench.count("sessions").await, bench.count("workflow_edges").await),
        footprint,
        "the frozen topology is untouched"
    );
}
