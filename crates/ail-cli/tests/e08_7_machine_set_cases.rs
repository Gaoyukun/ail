mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ail_testkit::{contract_yaml, temp_dir};
use serde_json::{Value, json};

use support::world::{CHAT_HARNESS, World, ail_exe, result_text, slashed};
use support::{WAIT, clients};

const PERMISSIONS: [&str; 2] = ["workspace_read", "workspace_write"];

fn probe_plugin(answer: &Path) -> String {
    format!(
        "version: 1
roles:
  - name: prober
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--mcp-inspect', '{}', '{}', '--write-report', '{{\"state\":\"done\",\"summary\":\"probed\"}}']
      timeout_s: 120
    permissions: [workspace_read]
workflows:
  - {{name: probe-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: probe, role: prober}}]}}
",
        slashed(&ail_exe()),
        slashed(answer)
    )
}

fn contract_cases(key: &str) -> Vec<Value> {
    let doc = serde_json::to_value(contract_yaml("mcp/tools.yaml")).expect("mcp/tools.yaml maps to JSON");
    doc[key].as_array().unwrap_or_else(|| panic!("mcp/tools.yaml has no {key} list")).clone()
}

fn text_of(path: &Path) -> String {
    path.to_str().unwrap_or_else(|| panic!("{} is not UTF-8", path.display())).to_string()
}

struct Places {
    dirs: PathBuf,
    homes: BTreeMap<String, String>,
    session_cwd: Option<String>,
}

impl Places {
    fn new(world: &World, names: &[&str]) -> Places {
        Places {
            dirs: world.root.join("dirs"),
            homes: names.iter().map(|name| (name.to_string(), text_of(world.home(name)))).collect(),
            session_cwd: None,
        }
    }

    fn text(&self, text: &str) -> String {
        let mut out = text.to_string();
        while let Some(start) = out.find('{') {
            let end = start + out[start..].find('}').unwrap_or_else(|| panic!("an unclosed placeholder in {text}"));
            let key = out[start + 1..end].to_string();
            let value = match key.split_once(':') {
                Some(("home", client)) => self.homes.get(client).unwrap_or_else(|| panic!("no home for {client}")).clone(),
                Some(("dir", name)) => {
                    let dir = self.dirs.join(name);
                    fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("create {}: {e}", dir.display()));
                    text_of(&dir)
                }
                None if key == "session_cwd" => self.session_cwd.clone().unwrap_or_else(|| panic!("{text}: the session cwd is not known yet")),
                _ => panic!("unknown placeholder {{{key}}} in {text}"),
            };
            out.replace_range(start..=end, &value);
        }
        out
    }

    fn fill(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => json!(self.text(text)),
            Value::Array(items) => Value::Array(items.iter().map(|item| self.fill(item)).collect()),
            Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (self.text(key), self.fill(value))).collect()),
            other => other.clone(),
        }
    }

    fn write_files(&self, files: &Value) {
        for per_client in files.as_object().into_iter().flat_map(|files| files.values()) {
            for (path, content) in per_client.as_object().expect("files per client is a mapping") {
                let path = PathBuf::from(self.text(path));
                let parent = path.parent().expect("a file has a parent");
                fs::create_dir_all(parent).unwrap_or_else(|e| panic!("create {}: {e}", parent.display()));
                fs::write(&path, content.as_str().expect("file content is text"))
                    .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
            }
        }
    }
}

fn client_names(case: &Value) -> Vec<&str> {
    case["clients"]
        .as_array()
        .expect("clients list")
        .iter()
        .map(|client| client["name"].as_str().expect("client name"))
        .collect()
}

async fn sever_offline(world: &World, case: &Value) {
    for client in case["clients"].as_array().expect("clients list") {
        if client["online"] == json!(false) {
            world.sever(client["name"].as_str().expect("client name")).await;
        }
    }
}

fn sessions_count(world: &World) -> i64 {
    world
        .desk_db()
        .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .expect("count sessions")
}

async fn create_user_session(world: &World, body: Value) -> String {
    let (status, created) = world.post("/api/sessions", body).await;
    assert_eq!(status, 200, "{created}");
    let session = created["session_id"].as_str().expect("session id").to_string();
    world
        .wait_get(&format!("/api/sessions/{session}"), "the session opens", |status, body| {
            status == 200 && body["status"] == json!("ready")
        })
        .await;
    session
}

fn shown(result: &Value) -> Value {
    assert_eq!(result["isError"], json!(false), "{result}");
    serde_json::from_str(result_text(result)).unwrap_or_else(|e| panic!("inspect answers no JSON ({e}): {result}"))
}

async fn inspected_by_script(answer: &Path) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let written = fs::read_to_string(answer).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if let Some(written) = written {
            return written["result"].clone();
        }
        assert!(Instant::now() < deadline, "the script wrote no inspect answer to {} within {WAIT:?}", answer.display());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn engine_session(world: &World, answer: &Path) -> (String, Value) {
    let (status, created) = world
        .post(
            "/api/goals",
            json!({ "kind": "Story", "project": "app", "title": "probe the machine set", "template": "tools/probe-flow" }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let session = created["session_ids"][0].as_str().unwrap_or_else(|| panic!("no session in {created}")).to_string();
    (session, shown(&inspected_by_script(answer).await))
}

async fn listed_tools(world: &World, session: &str) -> Vec<Value> {
    let turn = world.say(session, json!([{ "mcp_list": {} }, { "end": "end_turn" }])).await;
    let listed = world.tool_answer(session, &turn).await;
    listed["tools"].as_array().unwrap_or_else(|| panic!("tools/list answered {listed}")).clone()
}

async fn machine_set_case(index: usize, case: &Value) {
    let id = case["id"].as_str().expect("case id");
    let root = temp_dir();
    let names = client_names(case);
    let create = &case["create"];
    let expect = &case["expect"];
    let by_engine = create["by"] == json!("engine");
    let world = World::open(root.path(), &format!("dev-e08-7-ms-{index}"), &names).await;
    let mut places = Places::new(&world, &names);
    let answer = root.path().join("inspect-answer.json");
    if by_engine {
        let client = create["client"].as_str().expect("the engine session's client");
        world.configure(client, client, &probe_plugin(&answer)).await;
    }
    sever_offline(&world, case).await;
    places.write_files(&case["files"]);

    let (session, first) = if by_engine {
        let (session, first) = engine_session(&world, &answer).await;
        (session, Some(first))
    } else {
        let mut body = places.fill(&create["body"]);
        body["harness"] = json!(CHAT_HARNESS);
        body["permissions"] = json!(PERMISSIONS);
        if let Some(want) = expect.get("http_status") {
            let (status, refused) = world.post("/api/sessions", body).await;
            assert_eq!(json!(status), *want, "{id}: {refused}");
            if let Some(code) = expect.get("code") {
                assert_eq!(refused["code"], *code, "{id}: {refused}");
            }
            if expect["session_created"] == json!(false) {
                assert_eq!(sessions_count(&world), 0, "{id}: a refused request leaves no session");
            }
            world.close().await;
            return;
        }
        (create_user_session(&world, body).await, None)
    };

    for step in case["after"].as_array().into_iter().flatten() {
        if let Some(client) = step["offline"].as_str() {
            world.sever(client).await;
        }
        if let Some(client) = step["online"].as_str() {
            world.restore(client).await;
        }
    }
    if let Some(call) = case.get("call") {
        let tool = call["tool"].as_str().expect("tool name");
        let result = world.call(&session, tool, places.fill(&call["args"])).await;
        if let Some(prefix) = expect["tool_error_prefix"].as_str() {
            assert_eq!(result["isError"], json!(true), "{id}: {result}");
            assert!(result_text(&result).starts_with(prefix), "{id}: {result}");
        }
        if let Some(needle) = expect["text_contains"].as_str() {
            assert_eq!(result["isError"], json!(false), "{id}: {result}");
            assert!(result_text(&result).contains(needle), "{id}: {result}");
        }
        if expect["connection"] == json!("kept") {
            shown(&world.call(&session, "inspect", json!({ "target": "self" })).await);
        }
    }
    if let Some(want) = expect.get("machine_set") {
        let summary = match first {
            Some(first) => first,
            None => shown(&world.call(&session, "inspect", json!({ "target": "self" })).await),
        };
        places.session_cwd = Some(summary["cwd"].as_str().unwrap_or_else(|| panic!("{id}: no cwd in {summary}")).to_string());
        assert_eq!(summary["machine_set"], places.fill(want), "{id}: {summary}");
    }
    if let Some(hidden) = expect.get("expect_no_param").and_then(Value::as_object) {
        let tools = listed_tools(&world, &session).await;
        for (tool, param) in hidden {
            let listed = tools
                .iter()
                .find(|listed| listed["name"] == json!(tool))
                .unwrap_or_else(|| panic!("{id}: {tool} is not listed: {tools:?}"));
            let param = param.as_str().expect("param name");
            assert!(listed["inputSchema"]["properties"].get(param).is_none(), "{id}: {tool} shows {param}: {listed}");
        }
    }
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_machine_set_cases_from_the_contract() {
    let cases = contract_cases("machine_set_cases");
    assert_eq!(cases.len(), 10, "machine_set_cases");
    for (index, case) in cases.iter().enumerate() {
        machine_set_case(index, case).await;
    }
}

async fn human_view_case(index: usize, case: &Value) {
    let id = case["id"].as_str().expect("case id");
    let root = temp_dir();
    let names = client_names(case);
    let world = World::open(root.path(), &format!("dev-e08-7-hv-{index}"), &names).await;
    let places = Places::new(&world, &names);
    sever_offline(&world, case).await;
    places.write_files(&case["files"]);
    let expect = &case["expect"];

    let (status, answer) = world.post("/api/tools/call", places.fill(&case["body"])).await;
    assert_eq!(json!(status), expect["http_status"], "{id}: {answer}");
    if let Some(code) = expect.get("code") {
        assert_eq!(answer["code"], *code, "{id}: {answer}");
    }
    if let Some(is_error) = expect.get("is_error") {
        assert_eq!(answer["is_error"], *is_error, "{id}: {answer}");
    }
    if let Some(needle) = expect["text_contains"].as_str() {
        let text = answer["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{id}: no text in {answer}"));
        assert!(text.contains(needle), "{id}: {answer}");
    }
    if let Some(file) = expect["file_absent"].as_str() {
        let file = places.text(file);
        assert!(!Path::new(&file).exists(), "{id}: {file} was written");
    }
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_human_view_cases_from_the_contract() {
    let cases = contract_cases("human_view_cases");
    assert_eq!(cases.len(), 3, "human_view_cases");
    for (index, case) in cases.iter().enumerate() {
        human_view_case(index, case).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_host_outside_the_machine_set_is_denied_in_a_multi_machine_session() {
    let case = contract_cases("cases")
        .into_iter()
        .find(|case| case["id"] == json!("call-host-outside-machine-set"))
        .expect("call-host-outside-machine-set in cases");
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-outside", &["m1", "m2", "m3"]).await;
    let set: Vec<&str> = case["machine_set"].as_array().expect("machine_set").iter().map(|m| m.as_str().expect("name")).collect();
    let machines: Vec<Value> = set[1..]
        .iter()
        .map(|name| json!({ "name": name, "cwd": text_of(world.home(name)) }))
        .collect();
    let session = create_user_session(
        &world,
        json!({ "client": set[0], "harness": CHAT_HARNESS, "permissions": case["permissions"], "machines": machines }),
    )
    .await;
    let call = &case["call"];
    let result = world.call(&session, call["tool"].as_str().expect("tool"), call["args"].clone()).await;
    let prefix = case["expect"]["tool_error_prefix"].as_str().expect("prefix");
    assert_eq!(result["isError"], json!(true), "{result}");
    assert!(result_text(&result).starts_with(prefix), "{result}");
    assert_eq!(case["expect"]["connection"], json!("kept"));
    shown(&world.call(&session, "inspect", json!({ "target": "self" })).await);
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_workspace_tools_on_another_machine_use_its_dir_and_follow_its_link() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-remote", &["m1", "m2"]).await;
    let dir = root.path().join("w-m2");
    fs::create_dir_all(dir.join("sub")).expect("create the m2 dir");
    fs::write(dir.join("a.txt"), "on-m2\nline2\n").expect("write a.txt");
    fs::write(dir.join("sub").join("b.txt"), "nested").expect("write b.txt");
    let session = create_user_session(
        &world,
        json!({
            "client": "m1",
            "harness": CHAT_HARNESS,
            "permissions": PERMISSIONS,
            "machines": [{ "name": "m2", "cwd": text_of(&dir) }],
        }),
    )
    .await;
    let ok = |result: &Value| {
        assert_eq!(result["isError"], json!(false), "{result}");
        result_text(result).to_string()
    };

    let viewed = ok(&world.call(&session, "view", json!({ "path": "a.txt", "host": "m2" })).await);
    assert!(viewed.contains("on-m2"), "{viewed}");
    let grepped = ok(&world.call(&session, "grep", json!({ "pattern": "on-m2", "mode": "files", "host": "m2" })).await);
    assert!(grepped.contains("a.txt"), "{grepped}");
    let globbed = ok(&world.call(&session, "glob", json!({ "pattern": "**/*.txt", "host": "m2" })).await);
    assert!(globbed.contains("b.txt") && globbed.contains("a.txt"), "{globbed}");
    ok(&world.call(&session, "edit", json!({ "path": "a.txt", "old_text": "on-m2", "new_text": "edited", "host": "m2" })).await);
    assert_eq!(fs::read_to_string(dir.join("a.txt")).expect("read a.txt"), "edited\nline2\n");
    ok(&world.call(&session, "write", json!({ "path": "out/new.txt", "content": "written", "host": "m2" })).await);
    assert_eq!(fs::read_to_string(dir.join("out").join("new.txt")).expect("read new.txt"), "written");

    world.sever("m2").await;
    let offline = world.call(&session, "view", json!({ "path": "a.txt", "host": "m2" })).await;
    assert_eq!(offline["isError"], json!(true), "{offline}");
    assert!(result_text(&offline).starts_with("CLIENT_OFFLINE:"), "{offline}");

    world.restore("m2").await;
    let back = ok(&world.call(&session, "view", json!({ "path": "a.txt", "host": "m2" })).await);
    assert!(back.contains("edited"), "{back}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_clients_report_home_while_online() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-home", &["m1", "m2"]).await;
    let home_of = |listed: &[Value], name: &str| {
        listed
            .iter()
            .find(|item| item["name"] == json!(name))
            .unwrap_or_else(|| panic!("{name} is listed: {listed:?}"))["home"]
            .clone()
    };
    let listed = clients(&world.desk).await;
    for name in ["m1", "m2"] {
        assert_eq!(home_of(&listed, name), json!(text_of(world.home(name))), "{listed:?}");
    }
    world.sever("m2").await;
    let listed = clients(&world.desk).await;
    assert_eq!(home_of(&listed, "m2"), Value::Null, "{listed:?}");
    assert_eq!(home_of(&listed, "m1"), json!(text_of(world.home("m1"))), "{listed:?}");
    world.restore("m2").await;
    let listed = clients(&world.desk).await;
    assert_eq!(home_of(&listed, "m2"), json!(text_of(world.home("m2"))), "{listed:?}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_create_session_refuses_bad_placements() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e08-7-refuse", &["m1", "m2", "m3"]).await;
    world.sever("m3").await;
    let dir = root.path().join("w");
    fs::create_dir_all(&dir).expect("create w");
    let dir = text_of(&dir);
    let base = json!({ "client": "m1", "harness": CHAT_HARNESS, "permissions": PERMISSIONS });
    let refusals = [
        (json!({ "cwd": "rel/dir" }), 400, "INVALID_ARGUMENT"),
        (json!({ "cwd": dir, "project": "app" }), 400, "INVALID_ARGUMENT"),
        (json!({ "machines": [{ "name": "m2", "cwd": dir }, { "name": "m2", "cwd": dir }] }), 400, "INVALID_ARGUMENT"),
        (json!({ "machines": [{ "name": "m1", "cwd": dir }] }), 400, "INVALID_ARGUMENT"),
        (json!({ "machines": [{ "name": "m2", "cwd": "rel/dir" }] }), 400, "INVALID_ARGUMENT"),
        (json!({ "machines": [{ "name": "m2" }] }), 400, "INVALID_ARGUMENT"),
        (json!({ "machines": [{ "name": "mx", "cwd": dir }] }), 422, "UNKNOWN_CLIENT"),
        (json!({ "machines": [{ "name": "m3", "cwd": dir }] }), 422, "CLIENT_OFFLINE"),
    ];
    for (extra, status, code) in refusals {
        let mut body = base.clone();
        for (key, value) in extra.as_object().expect("extra keys") {
            body[key] = value.clone();
        }
        let (got, refused) = world.post("/api/sessions", body.clone()).await;
        assert_eq!((got, refused["code"].as_str()), (status, Some(code)), "{body}: {refused}");
    }
    assert_eq!(sessions_count(&world), 0, "refused requests leave no session");
    world.close().await;
}
