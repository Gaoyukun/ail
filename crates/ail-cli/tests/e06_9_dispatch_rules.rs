mod support;

use std::path::Path;
use std::time::Duration;

use ail_testkit::{assert_event_contract, capture, temp_dir};
use ail_tools::{ToolCtx, ToolError};
use serde_json::{Map, Value, json};

use support::mcp::{machine, tool_ctx};
use support::world::World;

const CLIENT: &str = "c1";
const INSTANCE: &str = "dev-e06-9-dispatch-rules";

const PLUGIN_YAML: &str = "version: 1
roles:
  - name: builder
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{\"state\":\"done\",\"summary\":\"built\"}']
      timeout_s: 120
    permissions: [workspace_read]
workflows:
  - {name: build-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: build, role: builder}]}
  - {name: probe-flow, role_class: worker, graph: explore, closing_mode: none, chain: [{node: probe, role: builder}]}
";

fn router_ctx(session_id: &str, cwd: &Path) -> ToolCtx {
    let permissions = ["goal_manage", "workflow_dispatch", "workflow_control"].map(str::to_string);
    tool_ctx(session_id, machine(CLIENT, cwd), Vec::new(), &permissions)
}

fn object(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else { panic!("not an object: {value}") };
    map
}

fn probe(goal_id: &str, n: u32) -> Map<String, Value> {
    object(json!({
        "project": "app",
        "template": "tools/probe-flow",
        "title": format!("probe {n}"),
        "request": "look around",
        "goal_id": goal_id,
    }))
}

fn explore(used: i64, limit: i64) -> Value {
    json!({ "used": used, "limit": limit, "remaining": limit - used })
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_9_desk_a_person_raises_a_full_scope_on_the_control_plane() {
    let logs = capture();
    let root = temp_dir();
    let world = World::open(root.path(), INSTANCE, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, PLUGIN_YAML).await;
    let (status, created) = world
        .post(
            "/api/goals",
            json!({ "kind": "Story", "project": "app", "title": "fix login", "template": "tools/build-flow" }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let goal_id = created["goal_id"].as_str().expect("goal id").to_string();
    let router = world.router(CLIENT).await;
    let ctx = router_ctx(&router, root.path());

    for n in 1..=4 {
        world
            .desk
            .call_tool(&ctx, "workflow_dispatch", probe(&goal_id, n))
            .await
            .unwrap_or_else(|e| panic!("probe {n} fits the explore budget: {e}"));
    }
    let full: ToolError = world
        .desk
        .call_tool(&ctx, "workflow_dispatch", probe(&goal_id, 5))
        .await
        .expect_err("the explore graph is full");
    assert_eq!(full.code, "SCOPE_WORKFLOW_BUDGET_EXCEEDED", "{full}");
    let rejected = logs
        .named(INSTANCE, "goal.dispatch_rejected")
        .pop()
        .expect("the refusal is logged");
    assert_event_contract(&rejected, "goal.dispatch_rejected");
    assert_eq!(
        (&rejected["goal_id"], &rejected["code"]),
        (&json!(json!(goal_id).to_string()), &json!("SCOPE_WORKFLOW_BUDGET_EXCEEDED")),
        "{rejected:?}"
    );

    let budget = format!("/api/goals/{goal_id}/budget");
    let refusals = [
        (budget.as_str(), json!({ "explore_limit": 3 }), 400, "INVALID_ARGUMENT"),
        (budget.as_str(), json!({ "explore_limit": 4 }), 400, "INVALID_ARGUMENT"),
        (budget.as_str(), json!({}), 400, "INVALID_ARGUMENT"),
        (budget.as_str(), json!({ "explore_limit": 6, "graph": "explore" }), 400, "INVALID_ARGUMENT"),
        ("/api/goals/g-nope/budget", json!({ "explore_limit": 6 }), 404, "NOT_FOUND"),
        (budget.as_str(), json!({ "module_name": "ledger", "explore_limit": 6 }), 404, "NOT_FOUND"),
    ];
    for (path, body, want, code) in refusals {
        let (status, refused) = world.post(path, body.clone()).await;
        assert_eq!((status, &refused["code"]), (want, &json!(code)), "{path} {body}: {refused}");
    }
    assert!(logs.named(INSTANCE, "goal.budget_raised").is_empty(), "refused raises log nothing");

    let (status, raised) = world.post(&budget, json!({ "explore_limit": 5 })).await;
    assert_eq!(status, 200, "{raised}");
    assert_eq!(
        (&raised["scope_id"], &raised["module_name"], &raised["explore"], &raised["execute"]),
        (&json!(format!("{goal_id}/")), &json!(null), &explore(4, 5), &json!({ "used": 1, "limit": 8, "remaining": 7 })),
        "{raised}"
    );
    let logged = logs.named(INSTANCE, "goal.budget_raised");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_event_contract(&logged[0], "goal.budget_raised");
    assert_eq!(
        (&logged[0]["goal_id"], &logged[0]["graph"], &logged[0]["from"], &logged[0]["to"], &logged[0]["module_name"]),
        (&json!(goal_id), &json!("explore"), &json!(4), &json!(5), &json!("null")),
        "{logged:?}"
    );

    let output = world
        .desk
        .call_tool(&ctx, "workflow_dispatch", probe(&goal_id, 5))
        .await
        .expect("the raised graph dispatches again");
    let ail_tools::ContentBlock::Text { text } = &output.content[0] else {
        panic!("a text receipt: {output:?}");
    };
    let receipt: Value = serde_json::from_str(text).expect("a JSON receipt");
    assert_eq!(receipt["scope_budget"]["explore"], explore(5, 5), "{receipt}");
    assert_eq!(receipt["scope_budget"]["explore"]["limit"], raised["explore"]["limit"]);
    let workflow_id = receipt["workflow_id"].as_str().expect("workflow id");
    let created = logs
        .named(INSTANCE, "workflow.created")
        .into_iter()
        .find(|record| record["workflow_id"] == json!(workflow_id))
        .expect("workflow.created for the new probe");
    assert_event_contract(&created, "workflow.created");
    assert_eq!((&created["graph"], &created["role_class"]), (&json!("explore"), &json!("worker")));

    let db = rusqlite::Connection::open(root.path().join("desk").join("desk.db")).expect("open desk.db");
    db.busy_timeout(Duration::from_secs(10)).expect("busy timeout");
    db.execute(
        "UPDATE goals SET explicitly_terminated = 1, state = 'terminated', finished_at = 1 WHERE id = ?1",
        [&goal_id],
    )
    .expect("mark the goal terminated");
    let (status, refused) = world.post(&budget, json!({ "explore_limit": 9 })).await;
    assert_eq!((status, &refused["code"]), (409, &json!("GOAL_TERMINATED")), "{refused}");
    world.close().await;
}
