mod support;

use std::collections::BTreeSet;
use std::path::Path;

use ail_testkit::{assert_event_contract, capture, contract_yaml, temp_dir};
use ail_tools::{ContentBlock, ToolCtx, ToolError, ToolOutput, tool_specs};
use serde_json::{Map, Value, json};
use serde_yaml::Value as Yaml;

use support::mcp::{machine, tool_ctx};
use support::world::{World, result_text};

const CLIENT: &str = "c1";
const REPLACE: &str = "architect_replace";
const TERMINATE: &str = "workflow_terminate";
const HOLD_MS: u64 = 30000;
const ROUTER: [&str; 3] = ["goal_manage", "workflow_dispatch", "workflow_control"];
const PLANNER: [&str; 3] = ["workspace_read", "workflow_dispatch", "workflow_control"];
const HOLDER: [&str; 2] = ["workspace_read", "event_emit"];

fn plugin_yaml() -> String {
    format!(
        "version: 1
roles:
  - name: holder
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--sleep-ms', '{HOLD_MS}', '--write-report', '{{\"state\":\"done\",\"summary\":\"held\"}}']
      timeout_s: 120
    permissions: [workspace_read, event_emit]
  - name: quick
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--sleep-ms', '0', '--write-report', '{{\"state\":\"done\",\"summary\":\"quick\"}}']
      timeout_s: 120
    permissions: [workspace_read]
  - name: planner
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--sleep-ms', '{HOLD_MS}', '--write-report', '{{\"state\":\"done\",\"summary\":\"planned\"}}']
      timeout_s: 120
    permissions: [workspace_read, workflow_dispatch, workflow_control]
workflows:
  - {{name: hold-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: hold, role: holder}}]}}
  - {{name: quick-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: quick, role: quick}}]}}
  - {{name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{{node: plan, role: planner}}]}}
"
    )
}

fn object(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else { panic!("not an object: {value}") };
    map
}

fn ctx(session_id: &str, cwd: &Path, permissions: &[&str]) -> ToolCtx {
    let permissions: Vec<String> = permissions.iter().map(|p| p.to_string()).collect();
    tool_ctx(session_id, machine(CLIENT, cwd), Vec::new(), &permissions)
}

fn cap(tool: &str) -> usize {
    tool_specs()
        .into_iter()
        .find(|spec| spec.name == tool)
        .unwrap_or_else(|| panic!("{tool} is registered"))
        .output_max_bytes
}

fn entry(tool: &str) -> Yaml {
    contract_yaml("mcp/tools.yaml")["tools"]
        .as_sequence()
        .expect("tools list")
        .iter()
        .find(|entry| entry["name"].as_str() == Some(tool))
        .unwrap_or_else(|| panic!("mcp/tools.yaml lists {tool}"))
        .clone()
}

fn wrong(kind: &str) -> Value {
    match kind {
        "string" => json!(7),
        "boolean" => json!("yes"),
        other => panic!("tools.yaml type {other} has no wrong value here"),
    }
}

fn text(tool: &str, output: &ToolOutput) -> Value {
    let [ContentBlock::Text { text }] = output.content.as_slice() else {
        panic!("{tool} answers one text block: {output:?}");
    };
    assert!(text.len() <= cap(tool), "{tool} answered {} bytes", text.len());
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{tool} answers JSON ({e}): {text}"))
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value.as_object().expect("an object").keys().map(String::as_str).collect()
}

async fn call(world: &World, by: &ToolCtx, tool: &str, args: Value) -> Value {
    let output = world
        .desk
        .call_tool(by, tool, object(args))
        .await
        .unwrap_or_else(|e| panic!("{tool}: {e}"));
    text(tool, &output)
}

async fn fail(world: &World, by: &ToolCtx, tool: &str, args: Map<String, Value>) -> ToolError {
    let err = world
        .desk
        .call_tool(by, tool, args)
        .await
        .expect_err(&format!("{tool} refuses"));
    assert!(err.to_string().len() <= cap(tool), "{tool} refused with {} bytes", err.to_string().len());
    err
}

struct Created {
    goal: String,
    workflow: String,
    session: String,
}

async fn created(world: &World, by: &ToolCtx, kind: &str, template: &str) -> Created {
    let receipt = call(
        world,
        by,
        "goal_create",
        json!({ "kind": kind, "title": format!("a {kind}"), "project": "app", "template": template }),
    )
    .await;
    let first = |key: &str| receipt[key][0].as_str().unwrap_or_else(|| panic!("{key}: {receipt}")).to_string();
    Created {
        goal: receipt["goal_id"].as_str().unwrap_or_else(|| panic!("goal_id: {receipt}")).to_string(),
        workflow: first("workflow_ids"),
        session: first("session_ids"),
    }
}

async fn opened(instance: &str) -> (ail_testkit::Scratch, World, String) {
    let root = temp_dir();
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &plugin_yaml()).await;
    let router = world.router(CLIENT).await;
    (root, world, router)
}

fn param_cases(tool: &str, base: &Value) -> Vec<(String, Map<String, Value>, String)> {
    let mut cases = Vec::new();
    let mut unknown = object(base.clone());
    unknown.insert("bogus".to_string(), json!("x"));
    cases.push((format!("{tool} with an unknown parameter"), unknown, "bogus".to_string()));
    for (name, param) in entry(tool)["params"].as_mapping().expect("params") {
        let name = name.as_str().expect("param name");
        let mut typed = object(base.clone());
        typed.insert(name.to_string(), wrong(param["type"].as_str().expect("param type")));
        cases.push((format!("{tool}.{name} of the wrong type"), typed, format!("{tool}.{name}")));
        if param.get("req").and_then(Yaml::as_bool) == Some(true) {
            let mut missing = object(base.clone());
            missing.remove(name);
            cases.push((format!("{tool}.{name} missing"), missing, format!("{tool}.{name} is required")));
        }
    }
    cases
}

fn one<'a>(records: &'a [Map<String, Value>], what: &str) -> &'a Map<String, Value> {
    let [record] = records else {
        panic!("one {what} record: {records:?}");
    };
    record
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_replace_tools_refuse_check_params_and_answer_bounded_receipts() {
    const INSTANCE: &str = "dev-contract-mcp-replace-tools";
    let logs = capture();
    let (root, world, router) = opened(INSTANCE).await;
    let as_router = ctx(&router, root.path(), &ROUTER);
    let epic = created(&world, &as_router, "Epic", "tools/plan-flow").await;
    let as_architect = ctx(&epic.session, root.path(), &PLANNER);
    let child = call(
        &world,
        &as_architect,
        "workflow_dispatch",
        json!({ "project": "app", "template": "tools/hold-flow", "title": "hold", "request": "hold on" }),
    )
    .await;
    let child = world
        .verify(child["workflow_id"].as_str().unwrap_or_else(|| panic!("{child}")))
        .await;
    let child_session = child["session_id"].as_str().unwrap_or_else(|| panic!("{child}")).to_string();
    let emitted = call(
        &world,
        &ctx(&child_session, root.path(), &HOLDER),
        "event_emit",
        json!({ "kind": "note.progress", "summary": "halfway there" }),
    )
    .await;
    assert!(emitted["event_id"].is_i64(), "{emitted}");
    let replace_args = json!({ "goal_id": epic.goal, "request": "take billing over" });
    let end_goal = json!({ "goal_id": epic.goal, "reason": "billing is cancelled" });

    let chat = world.chat(CLIENT, &["workspace_read"]).await;
    for (tool, args) in [(REPLACE, replace_args.clone()), (TERMINATE, end_goal.clone())] {
        let result = world.call(&chat, tool, args).await;
        assert_eq!(result["isError"], json!(true), "{tool}: {result}");
        assert!(result_text(&result).starts_with("AUTHZ_DENIED:"), "{tool}: {result}");
    }
    let err = fail(&world, &as_architect, TERMINATE, object(end_goal.clone())).await;
    assert_eq!(err.code, "AUTHZ_DENIED", "{err}");
    assert!(err.message.contains("goal_manage"), "{err}");

    let mut cases = param_cases(REPLACE, &replace_args);
    cases.extend(param_cases(TERMINATE, &json!({ "workflow_id": epic.workflow, "reason": "stop" })));
    for (what, args, needle) in cases {
        let tool = if what.starts_with(REPLACE) { REPLACE } else { TERMINATE };
        let err = fail(&world, &as_router, tool, args).await;
        assert_eq!(err.code, "INVALID_ARGUMENT", "{what}: {err}");
        assert!(err.message.contains(&needle), "{what}: {err}");
    }
    for tool in [REPLACE, TERMINATE] {
        assert_eq!(cap(tool) as u64, entry(tool)["output"]["max_bytes"].as_u64().expect("max_bytes"), "{tool}");
    }
    let huge = "x".repeat(10_000);
    for (tool, args) in [
        (REPLACE, json!({ "goal_id": huge, "request": "take over" })),
        (TERMINATE, json!({ "workflow_id": huge, "reason": "stop" })),
    ] {
        let err = fail(&world, &as_router, tool, object(args)).await;
        assert_eq!(err.code, "NOT_FOUND", "{tool}: {err}");
        assert!(err.message.contains(" … "), "{tool}: the long refusal is elided: {err}");
    }
    assert!(logs.named(INSTANCE, "event.migrated").is_empty(), "refusals move nothing");

    let swapped = call(&world, &as_router, REPLACE, replace_args).await;
    assert_eq!(
        keys(&swapped),
        BTreeSet::from(["workflow_id", "state", "session_id", "budget_exempt", "scope_budget"])
    );
    assert_eq!(swapped["state"], json!("running"));
    let successor = swapped["workflow_id"].as_str().expect("the new architect").to_string();
    let migrated = logs.named(INSTANCE, "event.migrated");
    let record = one(&migrated, "event.migrated");
    assert_event_contract(record, "event.migrated");
    assert_eq!((&record["from"], &record["to"]), (&json!(epic.workflow), &json!(successor)));

    let ended = call(&world, &as_router, TERMINATE, end_goal.clone()).await;
    assert_eq!(ended, json!({ "goal_id": epic.goal, "workflow_id": null, "terminated": 2 }));
    let cascaded = logs.named(INSTANCE, "goal.cascade_terminated");
    let record = one(&cascaded, "goal.cascade_terminated");
    assert_event_contract(record, "goal.cascade_terminated");
    assert_eq!(record["goal_id"], json!(epic.goal));
    let dropped: Vec<Map<String, Value>> = logs
        .named(INSTANCE, "event.dropped")
        .into_iter()
        .filter(|record| record["reason"] == json!("GOAL_TERMINATED"))
        .collect();
    let record = one(&dropped, "event.dropped");
    assert_event_contract(record, "event.dropped");
    let again = call(&world, &as_router, TERMINATE, end_goal).await;
    assert_eq!(again, json!({ "goal_id": epic.goal, "workflow_id": null, "terminated": 0 }));

    let story = created(&world, &as_router, "Story", "tools/hold-flow").await;
    let waiting = call(
        &world,
        &as_router,
        "workflow_dispatch",
        json!({
            "project": "app",
            "template": "tools/hold-flow",
            "title": "after",
            "request": "after the first",
            "goal_id": story.goal,
            "depends_on": [story.workflow],
        }),
    )
    .await;
    assert_eq!(waiting["state"], json!("pending"), "{waiting}");
    let stop_first = json!({ "workflow_id": story.workflow, "reason": "wrong approach" });
    let stopped = call(&world, &as_router, TERMINATE, stop_first.clone()).await;
    assert_eq!(stopped, json!({ "goal_id": story.goal, "workflow_id": story.workflow, "terminated": 1 }));
    let deadlocked = logs.named(INSTANCE, "goal.deadlock");
    let record = one(&deadlocked, "goal.deadlock");
    assert_event_contract(record, "goal.deadlock");
    assert_eq!(record["goal_id"], json!(story.goal));
    let again = call(&world, &as_router, TERMINATE, stop_first).await;
    assert_eq!(again, json!({ "goal_id": story.goal, "workflow_id": story.workflow, "terminated": 0 }));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_replace_routes_terminate_and_replace_as_a_person() {
    const INSTANCE: &str = "dev-contract-mcp-replace-routes";
    let logs = capture();
    let (root, world, router) = opened(INSTANCE).await;
    let as_router = ctx(&router, root.path(), &ROUTER);
    let epic = created(&world, &as_router, "Epic", "tools/plan-flow").await;
    let architect_replace = format!("/api/goals/{}/architect-replace", epic.goal);

    let (status, body) = world.post(&architect_replace, json!({ "request": "take billing over" })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["state"], json!("running"), "{body}");
    let second = body["workflow_id"].as_str().expect("the new architect").to_string();
    let (status, body) = world.post(&architect_replace, json!({ "request": "x", "bogus": 1 })).await;
    assert_eq!((status, &body["code"]), (400, &json!("INVALID_ARGUMENT")), "{body}");
    let (status, body) = world.post("/api/goals/g_nope/architect-replace", json!({ "request": "x" })).await;
    assert_eq!((status, &body["code"]), (404, &json!("NOT_FOUND")), "{body}");

    let (status, body) = world.post(&format!("/api/workflows/{second}/replace"), json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_ne!(body["workflow_id"], json!(second), "{body}");
    let (status, body) = world.post(&format!("/api/workflows/{}/replace", epic.workflow), json!({})).await;
    assert_eq!((status, &body["code"]), (400, &json!("INVALID_ARGUMENT")), "only the latest architect is replaced: {body}");

    let quick = created(&world, &as_router, "Story", "tools/quick-flow").await;
    world.settled_goal(&quick.goal, "completed").await;
    let (status, body) = world
        .post(&format!("/api/workflows/{}/terminate", quick.workflow), json!({ "reason": "too late" }))
        .await;
    assert_eq!((status, &body["code"]), (409, &json!("WORKFLOW_ALREADY_DONE")), "{body}");
    let (status, body) = world.post(&format!("/api/workflows/{}/replace", quick.workflow), json!({})).await;
    assert_eq!((status, &body["code"]), (409, &json!("WORKFLOW_ALREADY_DONE")), "{body}");

    let hold = created(&world, &as_router, "Story", "tools/hold-flow").await;
    let terminate = format!("/api/workflows/{}/terminate", hold.workflow);
    let (status, body) = world.post(&terminate, json!({})).await;
    assert_eq!((status, &body["code"]), (400, &json!("INVALID_ARGUMENT")), "a reason is required: {body}");
    let (status, body) = world.post(&terminate, json!({ "reason": "not needed" })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({ "goal_id": hold.goal, "workflow_id": hold.workflow, "terminated": 1 }));
    let (status, body) = world.post(&terminate, json!({ "reason": "not needed" })).await;
    assert_eq!((status, &body["terminated"]), (200, &json!(0)), "{body}");

    let end_goal = format!("/api/goals/{}/terminate", epic.goal);
    let (status, body) = world.post(&end_goal, json!({ "reason": "billing is cancelled" })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({ "goal_id": epic.goal, "workflow_id": null, "terminated": 1 }));
    let (status, body) = world.post(&architect_replace, json!({ "request": "try again" })).await;
    assert_eq!((status, &body["code"]), (409, &json!("GOAL_TERMINATED")), "{body}");
    let (status, body) = world.post(&end_goal, json!({ "reason": "billing is cancelled" })).await;
    assert_eq!((status, &body["terminated"]), (200, &json!(0)), "{body}");
    let cascaded = logs.named(INSTANCE, "goal.cascade_terminated");
    let record = one(&cascaded, "goal.cascade_terminated");
    assert_event_contract(record, "goal.cascade_terminated");
    assert_eq!(record["goal_id"], json!(epic.goal));
    world.close().await;
}
