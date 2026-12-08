mod support;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use ail_testkit::{assert_event_contract, capture, contract_yaml, temp_dir};
use ail_tools::{ContentBlock, ToolCtx, ToolError, ToolOutput, tool_specs};
use serde_json::{Map, Value, json};
use serde_yaml::Value as Yaml;

use support::mcp::{machine, tool_ctx};
use support::world::{World, result_text};

const CLIENT: &str = "c1";
const TOOLS: [&str; 3] = ["goal_create", "workflow_dispatch", "module_dispatch"];
const HOLD_MS: u64 = 15000;

fn plugin_yaml() -> String {
    format!(
        "version: 1
roles:
  - name: planner
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--sleep-ms', '{HOLD_MS}', '--write-report', '{{\"state\":\"done\",\"summary\":\"planned\"}}']
      timeout_s: 120
    permissions: [workspace_read, workflow_dispatch, module_dispatch]
  - name: holder
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--sleep-ms', '{HOLD_MS}', '--write-report', '{{\"state\":\"done\",\"summary\":\"held\"}}']
      timeout_s: 120
    permissions: [workspace_read]
  - name: owner
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{{\"state\":\"done\",\"summary\":\"owned\"}}']
      timeout_s: 120
    permissions: [workspace_read, workflow_dispatch]
workflows:
  - {{name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{{node: plan, role: planner}}]}}
  - {{name: hold-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: hold, role: holder}}]}}
  - {{name: own-flow, role_class: module_owner, graph: execute, closing_mode: none, chain: [{{node: own, role: owner}}]}}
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

fn cap(tool: &str) -> usize {
    tool_specs()
        .into_iter()
        .find(|spec| spec.name == tool)
        .unwrap_or_else(|| panic!("{tool} is registered"))
        .output_max_bytes
}

fn shown(tool: &str, output: &ToolOutput) -> Value {
    let [ContentBlock::Text { text }] = output.content.as_slice() else {
        panic!("{tool} answers one text block: {output:?}");
    };
    assert!(text.len() <= cap(tool), "{tool} answered {} bytes", text.len());
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{tool} answers JSON ({e}): {text}"))
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value.as_object().expect("an object").keys().map(String::as_str).collect()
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
        "string[]" => json!(["ok", 7]),
        "object" => json!("not an object"),
        "boolean" => json!("yes"),
        other => panic!("tools.yaml type {other} has no wrong value here"),
    }
}

async fn workflows(root: &Path) -> i64 {
    let db = rusqlite::Connection::open(root.join("desk").join("desk.db")).expect("open desk.db");
    db.busy_timeout(Duration::from_secs(10)).expect("busy timeout");
    db.query_row("SELECT COUNT(*) FROM workflows", [], |row| row.get(0)).expect("count workflows")
}

async fn opened(instance: &str) -> (ail_testkit::Scratch, World) {
    let root = temp_dir();
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &plugin_yaml()).await;
    (root, world)
}

async fn created(world: &World, by: &ToolCtx, kind: &str, template: &str) -> Value {
    let output = world
        .desk
        .call_tool(
            by,
            "goal_create",
            object(json!({ "kind": kind, "title": format!("a {kind}"), "project": "app", "template": template })),
        )
        .await
        .unwrap_or_else(|e| panic!("create a {kind}: {e}"));
    let receipt = shown("goal_create", &output);
    assert_eq!(keys(&receipt), BTreeSet::from(["goal_id", "workflow_ids", "session_ids"]), "{receipt}");
    receipt
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_dispatch_tools_refuse_sessions_outside_their_role() {
    const INSTANCE: &str = "dev-contract-mcp-dispatch-authz";
    let logs = capture();
    let (root, world) = opened(INSTANCE).await;
    let chat = world.chat(CLIENT, &["workspace_read"]).await;
    let minimal = [
        ("goal_create", json!({ "kind": "Story", "title": "t", "project": "app", "template": "tools/hold-flow" })),
        ("workflow_dispatch", json!({ "project": "app", "template": "tools/hold-flow", "title": "t", "request": "r" })),
        ("module_dispatch", json!({ "project": "app", "module_name": "ledger", "title": "t", "request": "r" })),
    ];
    for (tool, args) in &minimal {
        let result = world.call(&chat, tool, args.clone()).await;
        assert_eq!(result["isError"], json!(true), "{tool}: {result}");
        assert!(result_text(&result).starts_with("AUTHZ_DENIED:"), "{tool}: {result}");
    }

    let router = world.router(CLIENT).await;
    let as_chat = ctx(&chat, root.path());
    let as_router = ctx(&router, root.path());
    for (by, (tool, args)) in [(&as_chat, &minimal[0]), (&as_chat, &minimal[1]), (&as_router, &minimal[2])] {
        let err: ToolError = world
            .desk
            .call_tool(by, tool, object(args.clone()))
            .await
            .expect_err("the engine refuses the role");
        assert_eq!(err.code, "AUTHZ_DENIED", "{tool} by {}: {err}", by.session_id);
    }
    let rejected = logs.named(INSTANCE, "goal.dispatch_rejected");
    assert_eq!(rejected.len(), 2, "{rejected:?}");
    for record in &rejected {
        assert_event_contract(record, "goal.dispatch_rejected");
        assert_eq!(record["code"], json!("AUTHZ_DENIED"), "{record:?}");
    }
    assert_eq!(workflows(root.path()).await, 0, "refused calls create nothing");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_dispatch_tools_check_params_answer_receipts_and_stay_under_the_cap() {
    const INSTANCE: &str = "dev-contract-mcp-dispatch-desk";
    let logs = capture();
    let (root, world) = opened(INSTANCE).await;
    let router = world.router(CLIENT).await;
    let as_router = ctx(&router, root.path());

    let story = created(&world, &as_router, "Story", "tools/hold-flow").await;
    let story_id = story["goal_id"].as_str().expect("goal id").to_string();
    let epic = created(&world, &as_router, "Epic", "tools/plan-flow").await;
    let epic_id = epic["goal_id"].as_str().expect("goal id").to_string();
    let as_architect = ctx(epic["session_ids"][0].as_str().expect("architect session"), root.path());

    let bases = [
        ("goal_create", json!({ "kind": "Story", "title": "t", "project": "app", "template": "tools/hold-flow" })),
        (
            "workflow_dispatch",
            json!({ "project": "app", "template": "tools/hold-flow", "title": "t", "request": "r", "goal_id": story_id }),
        ),
        (
            "module_dispatch",
            json!({ "project": "app", "module_name": "ledger", "title": "t", "request": "r", "template": "tools/own-flow" }),
        ),
    ];
    let before = workflows(root.path()).await;
    for (tool, base) in &bases {
        let entry = entry(tool);
        let params = entry["params"].as_mapping().expect("params");
        let mut cases: Vec<(String, Map<String, Value>, String)> = Vec::new();
        let mut unknown = object(base.clone());
        unknown.insert("bogus".to_string(), json!("x"));
        cases.push(("an unknown parameter".to_string(), unknown, "bogus".to_string()));
        for (name, param) in params {
            let name = name.as_str().expect("param name");
            let mut typed = object(base.clone());
            typed.insert(name.to_string(), wrong(param["type"].as_str().expect("param type")));
            cases.push((format!("{name} of the wrong type"), typed, format!("{tool}.{name}")));
            if param.get("req").and_then(Yaml::as_bool) == Some(true) {
                let mut missing = object(base.clone());
                missing.remove(name);
                cases.push((format!("{name} missing"), missing, format!("{tool}.{name} is required")));
            }
            if param.get("enum").is_some() {
                let mut outside = object(base.clone());
                outside.insert(name.to_string(), json!("Saga"));
                cases.push((format!("{name} outside its enum"), outside, format!("{tool}.{name}")));
            }
        }
        for (what, args, needle) in cases {
            let err = world.desk.call_tool(&as_router, tool, args).await.expect_err(&what);
            assert_eq!(err.code, "INVALID_ARGUMENT", "{tool}: {what}: {err}");
            assert!(err.message.contains(&needle), "{tool}: {what}: {err}");
        }
    }
    assert_eq!(workflows(root.path()).await, before, "invalid arguments create nothing");

    let mut held = object(bases[1].1.clone());
    held.insert("task_id".to_string(), json!("261205-login"));
    let output = world
        .desk
        .call_tool(&as_router, "workflow_dispatch", held.clone())
        .await
        .expect("dispatch into the Story");
    let receipt = shown("workflow_dispatch", &output);
    assert_eq!(
        keys(&receipt),
        BTreeSet::from(["workflow_id", "state", "session_id", "budget_exempt", "scope_budget"]),
        "{receipt}"
    );
    assert_eq!((&receipt["state"], &receipt["budget_exempt"]), (&json!("running"), &json!(false)), "{receipt}");
    assert_eq!(
        receipt["scope_budget"],
        json!({
            "scope_id": format!("{story_id}/"),
            "goal_id": story_id,
            "module_name": null,
            "explore": { "used": 0, "limit": 4, "remaining": 4 },
            "execute": { "used": 2, "limit": 8, "remaining": 6 },
        })
    );
    let holder = receipt["workflow_id"].clone();
    let err = world
        .desk
        .call_tool(&as_router, "workflow_dispatch", held)
        .await
        .expect_err("the task is bound");
    assert_eq!(err.code, "INVALID_ARGUMENT", "{err}");
    let bind = logs
        .named(INSTANCE, "workflow.task_bind_rejected")
        .pop()
        .expect("the bind refusal is logged");
    assert_event_contract(&bind, "workflow.task_bind_rejected");
    assert_eq!(
        (&bind["workflow_id"], &bind["task_id"], &bind["code"]),
        (&holder, &json!("261205-login"), &json!("INVALID_ARGUMENT")),
        "{bind:?}"
    );

    let output = world
        .desk
        .call_tool(&as_architect, "module_dispatch", object(bases[2].1.clone()))
        .await
        .expect("the architect dispatches a module owner");
    let receipt = shown("module_dispatch", &output);
    assert_eq!(
        keys(&receipt),
        BTreeSet::from(["workflow_id", "state", "session_id", "budget_exempt", "scope_budget"]),
        "{receipt}"
    );
    assert_eq!(
        (&receipt["scope_budget"]["scope_id"], &receipt["scope_budget"]["execute"]),
        (&json!(format!("{epic_id}/")), &json!({ "used": 1, "limit": 20, "remaining": 19 })),
        "{receipt}"
    );

    let mut huge = object(bases[1].1.clone());
    huge.insert("template".to_string(), json!("x".repeat(10_000)));
    let err = world
        .desk
        .call_tool(&as_router, "workflow_dispatch", huge)
        .await
        .expect_err("no such template");
    assert_eq!(err.code, "UNKNOWN_TEMPLATE", "{err}");
    assert!(err.to_string().len() <= cap("workflow_dispatch"), "{} bytes", err.to_string().len());
    assert!(err.message.contains(" … "), "the long refusal is elided: {err}");
    for tool in TOOLS {
        assert_eq!(cap(tool), entry(tool)["output"]["max_bytes"].as_u64().expect("max_bytes") as usize);
    }
    world.close().await;
}
