mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use ail_daemon::{LinkDesk, McpEndpoint, SessionTokens};
use ail_desk::DeskHandle;
use ail_proto::Link;
use ail_testkit::{Scratch, contract_yaml, temp_dir};
use ail_tools::{HostParam, MachineDir, tool_specs};
use serde_json::{Value as Json, json};
use serde_yaml::Value;
use tokio::runtime::Runtime;

use support::mcp::{Shim, link_as, machine, seed_session, text, tool_ctx, tool_host};
use support::{issue_code, join, start_desk};

const INSTANCE: &str = "dev-contract-mcp-tools";
const HOME: &str = "m1";

fn registered() -> BTreeSet<&'static str> {
    tool_specs().into_iter().map(|spec| spec.name).collect()
}

fn names(list: &Value) -> Vec<String> {
    list.as_sequence()
        .map(|items| items.iter().map(|item| item.as_str().expect("a name").to_string()).collect())
        .unwrap_or_default()
}

fn json(value: &Value) -> Json {
    serde_json::to_value(value).expect("YAML as JSON")
}

#[test]
fn contract_mcp_registered_tools_match_their_entries() {
    let doc = contract_yaml("mcp/tools.yaml");
    let entries: BTreeMap<&str, &Value> = doc["tools"]
        .as_sequence()
        .expect("tools list")
        .iter()
        .map(|tool| (tool["name"].as_str().expect("tool name"), tool))
        .collect();
    for spec in tool_specs() {
        let entry = entries
            .get(spec.name)
            .unwrap_or_else(|| panic!("{} is registered but not in mcp/tools.yaml", spec.name));
        assert_eq!(entry["permission"].as_str(), Some(spec.permission), "{} permission", spec.name);
        let host = match (
            entry.get("multi_host").and_then(Value::as_bool).unwrap_or(false),
            entry.get("only_multi_host").and_then(Value::as_bool).unwrap_or(false),
        ) {
            (false, false) => HostParam::Single,
            (true, false) => HostParam::Multi,
            (false, true) => HostParam::OnlyMulti,
            (true, true) => panic!("{} is both multi_host and only_multi_host", spec.name),
        };
        assert_eq!(spec.host, host, "{} host parameter", spec.name);
        assert_eq!(
            entry["output"]["max_bytes"].as_u64(),
            Some(spec.output_max_bytes as u64),
            "{} output limit",
            spec.name
        );
        let params = entry["params"].as_mapping().expect("params mapping");
        let properties = spec.params["properties"].as_object().expect("schema properties");
        let declared: BTreeSet<&str> = params.keys().map(|key| key.as_str().expect("param name")).collect();
        let schema: BTreeSet<&str> = properties.keys().map(String::as_str).collect();
        assert_eq!(declared, schema, "{} parameters", spec.name);
        let required: BTreeSet<&str> = spec.params["required"]
            .as_array()
            .map(|items| items.iter().map(|item| item.as_str().expect("required name")).collect())
            .unwrap_or_default();
        for (name, param) in params {
            let name = name.as_str().expect("param name");
            let want = match param["type"].as_str().expect("param type") {
                "string[]" => "array",
                other => other,
            };
            assert_eq!(properties[name]["type"], want, "{}.{name} type", spec.name);
            assert_eq!(
                param.get("req").and_then(Value::as_bool).unwrap_or(false),
                required.contains(name),
                "{}.{name} required",
                spec.name
            );
            if let Some(values) = param.get("enum") {
                assert_eq!(properties[name]["enum"], json(values), "{}.{name} enum", spec.name);
            }
            if let Some(max) = param.get("max") {
                assert_eq!(properties[name]["maximum"], json(max), "{}.{name} maximum", spec.name);
            }
        }
    }
}

struct Plane {
    runtime: Runtime,
    root: Scratch,
    desk: DeskHandle,
    tokens: SessionTokens,
    endpoint: McpEndpoint,
    _link: Link,
}

impl Plane {
    fn start() -> Plane {
        let runtime = Runtime::new().expect("tokio runtime");
        let root = temp_dir();
        let tokens = SessionTokens::new();
        let (desk, link, endpoint) = runtime.block_on(async {
            let desk = start_desk(&root.path().join("desk"), INSTANCE).await;
            let code = issue_code(&desk).await;
            let state = join(&desk, &code, HOME, root.path(), INSTANCE).await.expect("join the desk");
            let link = link_as(&desk, &state, HOME, INSTANCE).await;
            let forward = Arc::new(LinkDesk::new());
            forward.attach(Some(link.clone()));
            let endpoint = McpEndpoint::start(INSTANCE, tokens.clone(), tool_host(root.path(), INSTANCE), forward)
                .await
                .expect("start the MCP endpoint");
            (desk, link, endpoint)
        });
        Plane {
            runtime,
            root,
            desk,
            tokens,
            endpoint,
            _link: link,
        }
    }

    fn session(&self, id: &str, case: &Value) -> (String, PathBuf) {
        let cwd = self.root.path().join(id);
        fs::create_dir_all(&cwd).expect("session directory");
        let permissions = names(&case["permissions"]);
        let machines = names(&case["machine_set"]);
        assert_eq!(machines[0], HOME, "{id}: the first machine is the joined client");
        let home = machine(HOME, &cwd);
        let others: Vec<MachineDir> = machines[1..]
            .iter()
            .map(|name| {
                let dir = self.root.path().join(format!("home-{name}"));
                fs::create_dir_all(&dir).expect("the other machine's directory");
                machine(name, &dir)
            })
            .collect();
        seed_session(&self.root.path().join("desk"), id, &permissions, &home, &others);
        let ctx = tool_ctx(id, home, others, &permissions);
        (self.tokens.issue(ctx).expect("issue a token"), cwd)
    }

    fn token(&self, id: &str, case: &Value) -> (String, PathBuf) {
        match case.get("token").and_then(Value::as_str) {
            None => self.session(id, case),
            Some("none") => (String::new(), self.root.path().to_path_buf()),
            Some("random") => ("ab".repeat(32), self.root.path().to_path_buf()),
            Some("of_closed_session") => {
                let quiet = json!({"permissions": [], "machine_set": [HOME]});
                let (token, cwd) = self.session(id, &serde_yaml::to_value(quiet).expect("YAML"));
                self.tokens.revoke(id);
                (token, cwd)
            }
            Some(other) => panic!("{id}: token {other} is not supported by this test"),
        }
    }

    fn finish(self) {
        self.runtime.block_on(async {
            self.endpoint.shutdown().await;
            self.desk.shutdown().await.expect("shut down the desk");
        });
    }
}

fn enabled(case: &Value, implemented: &BTreeSet<&str>) -> bool {
    let mut used: Vec<String> = names(&case["expect_tools"]);
    for key in ["expect_no_param", "expect_param_enum"] {
        if let Some(map) = case.get(key).and_then(Value::as_mapping) {
            used.extend(map.keys().map(|key| key.as_str().expect("tool key").split('.').next().expect("tool").to_string()));
        }
    }
    if let Some(tool) = case.get("call").and_then(|call| call["tool"].as_str()) {
        used.push(tool.to_string());
    }
    used.iter().all(|tool| implemented.contains(tool.as_str()))
}

fn run_case(plane: &Plane, id: &str, case: &Value) {
    let (token, cwd) = plane.token(id, case);
    let mut shim = Shim::start(plane.endpoint.addr(), &token);
    if let Some(request) = case.get("request").and_then(Value::as_str) {
        let answer = shim.request(request, json!({}));
        let want = &case["expect"]["protocol_error"];
        assert_eq!(answer["error"]["code"], json(&want["code"]), "{id}: {answer}");
        let needle = want["message_contains"].as_str().expect("needle");
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(needle), "{id}: {answer}");
        return;
    }
    let listed = shim.tools();
    if let Some(expected) = case.get("expect_tools") {
        let got: BTreeSet<String> = listed.iter().map(|tool| tool["name"].as_str().expect("tool name").to_string()).collect();
        let want: BTreeSet<String> = names(expected).into_iter().collect();
        assert_eq!(got, want, "{id}: tools/list");
    }
    for (tool, param) in case.get("expect_no_param").and_then(Value::as_mapping).into_iter().flatten() {
        let (tool, param) = (tool.as_str().expect("tool"), param.as_str().expect("param"));
        let entry = listed.iter().find(|entry| entry["name"] == tool).unwrap_or_else(|| panic!("{id}: {tool} not listed"));
        assert!(entry["inputSchema"]["properties"].get(param).is_none(), "{id}: {tool} has {param}: {entry}");
    }
    for (key, values) in case.get("expect_param_enum").and_then(Value::as_mapping).into_iter().flatten() {
        let (tool, param) = key.as_str().expect("tool.param").split_once('.').expect("a tool.param key");
        let entry = listed.iter().find(|entry| entry["name"] == tool).unwrap_or_else(|| panic!("{id}: {tool} not listed"));
        assert_eq!(entry["inputSchema"]["properties"][param]["enum"], json(values), "{id}: {tool}.{param}: {entry}");
    }
    let Some(call) = case.get("call") else { return };
    let other = format!("{id}-other");
    let mut args = json(&call["args"]);
    if args["target"] == "{other_session_id}" {
        args["target"] = json!(other);
    }
    let result = shim.call(call["tool"].as_str().expect("tool"), args);
    let expect = &case["expect"];
    if let Some(prefix) = expect.get("tool_error_prefix").and_then(Value::as_str) {
        assert_eq!(result["isError"], true, "{id}: {result}");
        assert!(text(&result).starts_with(prefix), "{id}: {result}");
    } else {
        assert_eq!(result["isError"], false, "{id}: {result}");
    }
    if expect.get("connection").and_then(Value::as_str) == Some("kept") {
        assert!(shim.alive(), "{id}: the shim exited");
        assert_eq!(shim.tools().len(), listed.len(), "{id}: the session still lists its tools");
    }
    if let Some(file) = expect.get("file_absent").and_then(Value::as_str) {
        assert!(!cwd.join(file).exists(), "{id}: {file} was written");
    }
    if let Some(keys) = expect.get("json_contains_keys") {
        let shown: Json = serde_json::from_str(text(&result)).unwrap_or_else(|e| panic!("{id}: not JSON ({e}): {result}"));
        for key in names(keys) {
            assert!(shown.get(&key).is_some(), "{id}: {key} missing from {shown}");
        }
        assert_eq!(shown["session_id"], json!(id), "{id}: {shown}");
    }
    if let Some(content) = expect.get("file_bytes_equal_utf8").and_then(Value::as_str) {
        let path = cwd.join(json(&call["args"])["path"].as_str().expect("path"));
        assert_eq!(fs::read(&path).expect("read the written file"), content.as_bytes(), "{id}");
    }
}

#[test]
fn contract_mcp_cases_through_the_shim() {
    let doc = contract_yaml("mcp/tools.yaml");
    let implemented = registered();
    let plane = Plane::start();
    let mut ran = Vec::new();
    for case in doc["cases"].as_sequence().expect("cases list") {
        let id = case["id"].as_str().expect("case id");
        if !enabled(case, &implemented) {
            continue;
        }
        run_case(&plane, id, case);
        ran.push(id.to_string());
    }
    plane.finish();
    for id in [
        "list-empty-permissions",
        "list-read-single-host",
        "list-write-multi-host",
        "list-write-single-host-hides-copy",
        "spec-write-never-listed",
        "call-invisible-tool",
        "call-host-outside-machine-set",
        "missing-token",
        "wrong-token",
        "token-dead-after-session-end",
        "inspect-self",
        "inspect-other-without-permission",
        "args-byte-exact",
    ] {
        assert!(ran.iter().any(|ran| ran == id), "case {id} did not run: {ran:?}");
    }
}
