mod support;

use std::collections::BTreeSet;
use std::path::Path;

use ail_testkit::{assert_event_contract, capture, contract_yaml, temp_dir};
use ail_tools::{ContentBlock, ToolCtx, ToolOutput, tool_specs};
use serde_json::{Map, Value, json};
use serde_yaml::Value as Yaml;

use support::mcp::{machine, tool_ctx};
use support::world::{World, result_text};

const CLIENT: &str = "c1";
const TOOL: &str = "workflow_send";
const HOLD_MS: u64 = 30000;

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
  - {{name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{{node: plan, role: planner}}]}}
"
    )
}

fn object(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else { panic!("not an object: {value}") };
    map
}

fn ctx(session_id: &str, cwd: &Path) -> ToolCtx {
    tool_ctx(session_id, machine(CLIENT, cwd), Vec::new(), &[])
}

fn cap() -> usize {
    tool_specs()
        .into_iter()
        .find(|spec| spec.name == TOOL)
        .unwrap_or_else(|| panic!("{TOOL} is registered"))
        .output_max_bytes
}

fn shown(output: &ToolOutput) -> Value {
    let [ContentBlock::Text { text }] = output.content.as_slice() else {
        panic!("{TOOL} answers one text block: {output:?}");
    };
    assert!(text.len() <= cap(), "{TOOL} answered {} bytes", text.len());
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{TOOL} answers JSON ({e}): {text}"))
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value.as_object().expect("an object").keys().map(String::as_str).collect()
}

fn entry() -> Yaml {
    contract_yaml("mcp/tools.yaml")["tools"]
        .as_sequence()
        .expect("tools list")
        .iter()
        .find(|entry| entry["name"].as_str() == Some(TOOL))
        .unwrap_or_else(|| panic!("mcp/tools.yaml lists {TOOL}"))
        .clone()
}

fn wrong(kind: &str) -> Value {
    match kind {
        "string" => json!(7),
        "string[]" => json!(["ok", 7]),
        "boolean" => json!("yes"),
        other => panic!("tools.yaml type {other} has no wrong value here"),
    }
}

async fn opened(instance: &str) -> (ail_testkit::Scratch, World, String) {
    let root = temp_dir();
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &plugin_yaml()).await;
    let router = world.router(CLIENT).await;
    (root, world, router)
}

async fn created(world: &World, by: &ToolCtx, kind: &str, template: &str) -> (String, String) {
    let output = world
        .desk
        .call_tool(
            by,
            "goal_create",
            object(json!({ "kind": kind, "title": format!("a {kind}"), "project": "app", "template": template })),
        )
        .await
        .unwrap_or_else(|e| panic!("create a {kind}: {e}"));
    let [ContentBlock::Text { text }] = output.content.as_slice() else {
        panic!("goal_create answers one text block: {output:?}");
    };
    let receipt: Value = serde_json::from_str(text).expect("a goal receipt");
    let id = |key: &str| receipt[key][0].as_str().unwrap_or_else(|| panic!("{key}: {receipt}")).to_string();
    (id("workflow_ids"), id("session_ids"))
}

fn workflow_state(world: &World, workflow_id: &str) -> (String, Option<String>) {
    world
        .desk_db()
        .query_row(
            "SELECT state, fault_kind FROM workflows WHERE id = ?1",
            [workflow_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read the workflow")
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_send_refuses_out_of_scope_checks_params_and_answers_a_bounded_receipt() {
    const INSTANCE: &str = "dev-contract-mcp-send-tool";
    let logs = capture();
    let (root, world, router) = opened(INSTANCE).await;
    let as_router = ctx(&router, root.path());
    let (workflow, node_session) = created(&world, &as_router, "Story", "tools/hold-flow").await;
    let (_, architect) = created(&world, &as_router, "Epic", "tools/plan-flow").await;
    let base = json!({ "workflow_id": workflow, "message": "add a test for the edge case" });

    let chat = world.chat(CLIENT, &["workspace_read"]).await;
    let result = world.call(&chat, TOOL, base.clone()).await;
    assert_eq!(result["isError"], json!(true), "{result}");
    assert!(result_text(&result).starts_with("AUTHZ_DENIED:"), "{result}");
    let err = world
        .desk
        .call_tool(&ctx(&architect, root.path()), TOOL, object(base.clone()))
        .await
        .expect_err("an architect sends to its own children only");
    assert_eq!(err.code, "AUTHZ_DENIED", "{err}");
    assert!(err.message.contains("not a child"), "{err}");

    let entry = entry();
    let mut cases: Vec<(String, Map<String, Value>, String)> = Vec::new();
    let mut unknown = object(base.clone());
    unknown.insert("bogus".to_string(), json!("x"));
    cases.push(("an unknown parameter".to_string(), unknown, "bogus".to_string()));
    for (name, param) in entry["params"].as_mapping().expect("params") {
        let name = name.as_str().expect("param name");
        let mut typed = object(base.clone());
        typed.insert(name.to_string(), wrong(param["type"].as_str().expect("param type")));
        cases.push((format!("{name} of the wrong type"), typed, format!("{TOOL}.{name}")));
        if param.get("req").and_then(Yaml::as_bool) == Some(true) {
            let mut missing = object(base.clone());
            missing.remove(name);
            cases.push((format!("{name} missing"), missing, format!("{TOOL}.{name} is required")));
        }
    }
    for (what, args, needle) in cases {
        let err = world.desk.call_tool(&as_router, TOOL, args).await.expect_err(&what);
        assert_eq!(err.code, "INVALID_ARGUMENT", "{what}: {err}");
        assert!(err.message.contains(&needle), "{what}: {err}");
    }
    assert!(logs.named(INSTANCE, "workflow.send_resolved").is_empty(), "refused sends resolve nothing");

    let output = world
        .desk
        .call_tool(&as_router, TOOL, object(base.clone()))
        .await
        .expect("the Router sends to its Story");
    let receipt = shown(&output);
    assert_eq!(keys(&receipt), BTreeSet::from(["workflow_id", "target_node_id", "target_session_id"]));
    assert_eq!(
        receipt,
        json!({ "workflow_id": workflow, "target_node_id": "hold", "target_session_id": node_session })
    );
    let resolved = logs.named(INSTANCE, "workflow.send_resolved");
    let [record] = resolved.as_slice() else {
        panic!("one resolution is logged: {resolved:?}");
    };
    assert_event_contract(record, "workflow.send_resolved");
    assert_eq!(
        (&record["workflow_id"], &record["target_node_id"], &record["target_session_id"]),
        (&json!(workflow), &json!("hold"), &json!(node_session))
    );

    let mut huge = object(base);
    huge.insert("node_id".to_string(), json!("x".repeat(10_000)));
    let err = world
        .desk
        .call_tool(&as_router, TOOL, huge)
        .await
        .expect_err("another node while hold has the token");
    assert_eq!(err.code, "INVALID_ARGUMENT", "{err}");
    assert!(err.to_string().len() <= cap(), "{} bytes", err.to_string().len());
    assert!(err.message.contains(" … "), "the long refusal is elided: {err}");
    assert_eq!(cap() as u64, entry["output"]["max_bytes"].as_u64().expect("max_bytes"));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_send_routes_send_and_clear_a_fault_as_a_person() {
    const INSTANCE: &str = "dev-contract-mcp-send-routes";
    let logs = capture();
    let (root, world, router) = opened(INSTANCE).await;
    let (workflow, node_session) = created(&world, &ctx(&router, root.path()), "Story", "tools/hold-flow").await;
    let send = format!("/api/workflows/{workflow}/send");
    let clear = format!("/api/workflows/{workflow}/clear-fault");

    let (status, body) = world.post(&send, json!({ "message": "how far along?" })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({ "workflow_id": workflow, "target_node_id": "hold", "target_session_id": node_session })
    );
    let (status, body) = world.post(&send, json!({ "message": "x", "bogus": 1 })).await;
    assert_eq!((status, &body["code"]), (400, &json!("INVALID_ARGUMENT")), "{body}");
    let (status, body) = world.post("/api/workflows/w_nope/send", json!({ "message": "x" })).await;
    assert_eq!((status, &body["code"]), (404, &json!("NOT_FOUND")), "{body}");

    let (status, body) = world.post(&clear, json!({})).await;
    assert_eq!((status, &body["code"]), (400, &json!("INVALID_ARGUMENT")), "nothing to clear: {body}");
    let seeded = world
        .desk_db()
        .execute(
            "UPDATE workflows SET state = 'failed', fault_kind = 'orphan_blocked', fault_reason = 'seeded for the route', \
             fault_at = 1 WHERE id = ?1",
            [&workflow],
        )
        .expect("seed a fault");
    assert_eq!(seeded, 1);
    let (status, body) = world.post(&clear, json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({ "workflow_id": workflow }));
    assert_eq!(workflow_state(&world, &workflow), ("running".to_string(), None));
    let faults = logs.named(INSTANCE, "workflow.fault");
    let cleared: Vec<_> = faults.iter().filter(|record| record["action"] == json!("cleared")).collect();
    let [record] = cleared.as_slice() else {
        panic!("one fault is cleared: {faults:?}");
    };
    assert_event_contract(record, "workflow.fault");
    assert_eq!(
        (&record["workflow_id"], &record["kind"], &record["reason"]),
        (&json!(workflow), &json!("orphan_blocked"), &json!("seeded for the route"))
    );
    world.close().await;
}
