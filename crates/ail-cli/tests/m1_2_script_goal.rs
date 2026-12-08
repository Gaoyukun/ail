mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{Daemon, DaemonConfig, DaemonHandle};
use ail_desk::{DeskHandle, Plane};
use ail_proto::post_json;
use ail_store::{LogKind, ShardScope, Store, StoreConfig, StoreError};
use ail_testkit::{
    LogCapture, assert_event_contract, capture, commit_files, http_get, http_put, init_repo, script_fixture, temp_dir,
};
use rusqlite::params;
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;

use support::{WAIT, control, issue_code, join, start_desk_with, wait_client};

const MAIN: &str = "c1";
const PROJECT: &str = "c2";
const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";

const PLUGIN_YAML: &str = "version: 1
roles:
  - name: checker
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--stdout', '{plugin}/scripts/probe.txt', '--write-report', '{\"state\":\"done\",\"summary\":\"checked\"}']
      timeout_s: 60
    permissions: [workspace_read]
  - name: sloppy
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{\"state\":\"progress\",\"summary\":\"half\"}']
      timeout_s: 60
    permissions: [workspace_read]
  - name: napper
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{\"state\":\"progress\",\"summary\":\"later\",\"wake_after_s\":1}']
      timeout_s: 60
    permissions: [workspace_read]
workflows:
  - {name: check-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: check, role: checker}]}
  - {name: sloppy-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: check, role: sloppy}]}
  - {name: nap-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: check, role: napper}]}
goals:
  - name: check
    input_schema: {type: object, required: [target], properties: {target: {type: string}}, additionalProperties: false}
    nodes: [{id: run, workflow: check-flow}]
  - name: sloppy
    input_schema: {type: object}
    nodes: [{id: run, workflow: sloppy-flow}]
  - name: nap
    input_schema: {type: object}
    nodes: [{id: run, workflow: nap-flow}]
";

struct Stage {
    root: PathBuf,
    instance: String,
    desk: DeskHandle,
    daemons: Vec<DaemonHandle>,
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        let desk = start_desk_with(&root.join("desk"), instance, DESK_TOML).await;
        let mut daemons = Vec::new();
        for client in [MAIN, PROJECT] {
            let code = issue_code(&desk).await;
            let state_dir = join(&desk, &code, client, root, instance)
                .await
                .unwrap_or_else(|e| panic!("join {client}: {e}"));
            let mut config = DaemonConfig::new(&state_dir, instance);
            config.dialer = Arc::new(desk.mem_dialer());
            config.reconnect_min = Duration::from_millis(50);
            config.reconnect_max = Duration::from_millis(400);
            config.config_poll = Duration::from_millis(300);
            daemons.push(Daemon::start(config).await.expect("start the daemon"));
            wait_client(&desk, client, true).await;
        }
        Stage {
            root: root.to_path_buf(),
            instance: instance.to_string(),
            desk,
            daemons,
        }
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let response = http_get(control(&self.desk), path).await;
        (response.status, response.json())
    }

    async fn get_readonly(&self, path: &str) -> (u16, Value) {
        let response = http_get(self.desk.addrs(Plane::Readonly)[0], path).await;
        (response.status, response.json())
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        let response = http_put(control(&self.desk), path, &body).await;
        (response.status, response.json())
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let addr = control(&self.desk);
        let tcp = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let response = post_json(tcp, &addr.to_string(), path, &body)
            .await
            .unwrap_or_else(|e| panic!("POST {path}: {e}"));
        (response.status, response.body)
    }

    async fn wait_get(&self, path: &str, what: &str, done: impl Fn(u16, &Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let (status, body) = self.get(path).await;
            if done(status, &body) {
                return body;
            }
            assert!(Instant::now() < deadline, "{what}: GET {path} answered {status} {body}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn close(self) -> (PathBuf, String) {
        for daemon in self.daemons {
            daemon.shutdown().await.expect("shut down the daemon");
        }
        self.desk.shutdown().await.expect("shut down the desk");
        (self.root.join("desk"), self.instance)
    }
}

struct Seen {
    invalid: (u16, Value),
    created: Value,
    goal: Value,
    workflow: Value,
    detail: Value,
    blocks: Value,
    raw: Value,
    script_message: (u16, Value),
    sloppy_goal: Value,
    plugin_root: PathBuf,
}

fn checkout_ok(body: &Value, name: &str) -> bool {
    body["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|p| p["name"] == json!(name) && p["checkout"]["state"] == json!("ok")))
}

async fn create_goal(stage: &Stage, template: &str, inputs: Value) -> Value {
    let (status, created) = stage
        .post("/api/goals", json!({ "kind": "Playbook", "title": template, "template": template, "project": "app", "inputs": inputs }))
        .await;
    assert_eq!(status, 200, "{created}");
    created
}

async fn settled_goal(stage: &Stage, goal_id: &str, state: &str) -> Value {
    stage
        .wait_get(&format!("/api/goals/{goal_id}"), &format!("goal {goal_id} becomes {state}"), |status, body| {
            status == 200 && body["state"] == json!(state)
        })
        .await
}

async fn configure(stage: &Stage) {
    let (status, body) = stage
        .put(
            "/api/cfg/harness-bindings",
            json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let fixture = script_fixture().to_string_lossy().into_owned();
    let remotes = stage.root.join("remotes");
    let tools = remotes.join("tools");
    init_repo(&tools);
    let plugin_yaml = PLUGIN_YAML.replace("FIXTURE", &fixture);
    commit_files(
        &tools,
        &[(".ail/plugin.yaml", plugin_yaml.as_str()), (".ail/scripts/probe.txt", "probe")],
        "tools",
    );
    let app = remotes.join("app");
    init_repo(&app);
    commit_files(&app, &[("README.md", "app")], "app");
    let path = |dir: &Path| dir.to_string_lossy().replace('\\', "/");
    let main_yaml = format!(
        "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: tools, kind: plugin, remote: '{}'}}\n  - {{name: app, kind: repo, client: {PROJECT}, remote: '{}'}}\n",
        path(&tools),
        path(&app)
    );
    let main_dir = stage.root.join(format!("projects-{MAIN}")).join("main");
    init_repo(&main_dir);
    commit_files(&main_dir, &[(".ail/main.yaml", main_yaml.as_str())], "main config");
    let (status, body) = stage.put("/api/main-repo", json!({ "client": MAIN, "name": "main" })).await;
    assert_eq!(status, 200, "{body}");
    let main_repo = stage
        .wait_get("/api/main-repo", "the main client pushes its configuration", |status, body| {
            status == 200 && !(body["snapshot"].is_null() && body["rejected"].is_null())
        })
        .await;
    assert!(main_repo["rejected"].is_null(), "the configuration is accepted: {main_repo}");
    stage
        .wait_get("/api/projects", "app is checked out on the project client", |status, body| {
            status == 200 && checkout_ok(body, "app") && checkout_ok(body, "tools")
        })
        .await;
}

async fn scenario(stage: &Stage) -> Seen {
    configure(stage).await;
    let invalid = stage
        .post(
            "/api/goals",
            json!({ "kind": "Playbook", "title": "tools/check", "template": "tools/check", "project": "app", "inputs": { "target": 3 } }),
        )
        .await;
    let created = create_goal(stage, "tools/check", json!({ "target": "src" })).await;
    let goal_id = created["goal_id"].as_str().expect("goal id");
    let goal = settled_goal(stage, goal_id, "completed").await;
    let workflow_id = created["workflow_ids"][0].as_str().expect("workflow id");
    let (status, workflow) = stage.get(&format!("/api/workflows/{workflow_id}")).await;
    assert_eq!(status, 200, "{workflow}");
    let session_id = created["session_ids"][0].as_str().expect("session id");
    let (status, detail) = stage.get_readonly(&format!("/api/sessions/{session_id}")).await;
    assert_eq!(status, 200, "{detail}");
    let (status, blocks) = stage.get_readonly(&format!("/api/sessions/{session_id}/blocks")).await;
    assert_eq!(status, 200, "{blocks}");
    let turn_id = detail["turns"][0]["id"].as_str().expect("turn id");
    let (status, raw) = stage
        .get_readonly(&format!("/api/sessions/{session_id}/turns/{turn_id}/raw"))
        .await;
    assert_eq!(status, 200, "{raw}");
    let script_message = stage
        .post(&format!("/api/sessions/{session_id}/messages"), json!({ "text": "hello" }))
        .await;

    let sloppy = create_goal(stage, "tools/sloppy", json!({})).await;
    let sloppy_goal = settled_goal(stage, sloppy["goal_id"].as_str().expect("goal id"), "failed").await;

    Seen {
        invalid,
        created,
        goal,
        workflow,
        detail,
        blocks,
        raw,
        script_message,
        sloppy_goal,
        plugin_root: stage.root.join(format!("state-{PROJECT}")).join("plugins").join("tools"),
    }
}

fn readonly_tree(dir: &Path) -> Vec<(String, bool)> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).unwrap_or_else(|e| panic!("list {}: {e}", next.display())) {
            let entry = entry.expect("directory entry");
            let kind = entry.file_type().expect("file type");
            if kind.is_dir() {
                pending.push(entry.path());
            } else {
                let relative = entry
                    .path()
                    .strip_prefix(dir)
                    .expect("inside the tree")
                    .to_string_lossy()
                    .replace('\\', "/");
                let readonly = entry.metadata().expect("metadata").permissions().readonly();
                found.push((relative, readonly));
            }
        }
    }
    found.sort();
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_2_script_goal_runs_on_the_project_client() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-m1-2-script-goal").await;
    let seen = scenario(&stage).await;

    let (status, invalid) = &seen.invalid;
    assert_eq!((*status, &invalid["code"]), (422, &json!("INVALID_PLAYBOOK_INPUT")), "{invalid}");

    let goal = &seen.goal;
    assert_eq!(goal["kind"], json!("Playbook"));
    assert_eq!(goal["template"], json!("tools/check"));
    assert_eq!(goal["inputs"], json!({ "target": "src" }));
    assert!(goal["finished_at"].is_i64(), "{goal}");
    let workflow = &seen.workflow;
    assert_eq!(workflow["state"], json!("done"), "{workflow}");
    assert_eq!(workflow["closing_state"], json!("done"), "{workflow}");
    assert_eq!(goal["workflows"][0]["id"], workflow["id"]);
    let session = &workflow["sessions"][0];
    assert_eq!(session["id"], seen.created["session_ids"][0]);
    assert_eq!(session["client"], json!(PROJECT), "the node runs on the project's client");
    assert_eq!(session["harness"], json!("script-engine"));
    assert_eq!(session["owner"], json!("workflow"));
    assert_eq!(session["task_state"], json!("done"));
    assert_eq!(session["status"], json!("ready"));

    let detail = &seen.detail;
    let app_dir = root.path().join(format!("projects-{PROJECT}")).join("app");
    assert_eq!(
        PathBuf::from(detail["cwd"].as_str().expect("cwd")).canonicalize().expect("cwd exists"),
        app_dir.canonicalize().expect("app checkout exists"),
        "the script runs in the project checkout"
    );
    let turn = &detail["turns"][0];
    assert_eq!(turn["outcome"], json!("completed"), "{detail}");
    assert_eq!(turn["report"], json!({ "state": "done", "summary": "checked" }));

    let kinds: Vec<&Value> = seen.blocks["items"].as_array().expect("blocks").iter().map(|b| &b["kind"]).collect();
    assert_eq!(kinds, [&json!("context_injection"), &json!("assistant_message")], "{}", seen.blocks);
    let input = &seen.blocks["items"][0]["content"];
    assert_eq!(input["inputs"], json!({ "target": "src" }));
    assert_eq!(input["node_id"], json!("check"));

    let snapshots: Vec<PathBuf> = fs::read_dir(&seen.plugin_root)
        .expect("the plugin is materialized on the project client")
        .map(|entry| entry.expect("directory entry").path())
        .collect();
    let [snapshot] = snapshots.as_slice() else {
        panic!("one materialized snapshot and no staging leftovers: {snapshots:?}");
    };
    assert_eq!(
        readonly_tree(snapshot),
        [("plugin.yaml".to_string(), true), ("scripts/probe.txt".to_string(), true)],
        "the materialized plugin files are read-only"
    );
    let raw = seen.raw["raw"].as_str().expect("raw text");
    assert_eq!(
        raw,
        format!("{}/scripts/probe.txt", snapshot.display()),
        "argv {{plugin}} names the materialized directory"
    );
    assert_eq!(seen.raw["truncated"], json!(false));

    assert_eq!(seen.sloppy_goal["workflows"][0]["state"], json!("failed"), "{}", seen.sloppy_goal);

    let session_id = seen.created["session_ids"][0].as_str().expect("session id").to_string();
    let (desk_dir, instance) = stage.close().await;
    let store = Store::open(StoreConfig::new(&desk_dir, &instance)).expect("reopen the desk store");
    let key = session_id.clone();
    let transcripts = store
        .read_log(LogKind::Transcripts, ShardScope::Session(session_id.clone()), move |shards| {
            let mut counts = (0, 0);
            for shard in shards {
                counts.0 += shard
                    .conn
                    .query_row("SELECT COUNT(*) FROM chat_blocks WHERE session_id = ?1", params![key], |row| row.get::<_, i64>(0))?;
                counts.1 += shard
                    .conn
                    .query_row("SELECT COUNT(*) FROM turn_raw WHERE session_id = ?1", params![key], |row| row.get::<_, i64>(0))?;
            }
            Ok::<_, StoreError>(counts)
        })
        .await
        .expect("read the transcripts log");
    assert_eq!(transcripts, (2, 1), "the turn's blocks and raw are in the transcripts log");
    let key = session_id.clone();
    let spans = store
        .read_log(LogKind::Telemetry, ShardScope::Session(session_id.clone()), move |shards| {
            let mut kinds = Vec::new();
            for shard in shards {
                let mut statement = shard.conn.prepare("SELECT kind FROM spans WHERE session_id = ?1 ORDER BY seq")?;
                for kind in statement.query_map(params![key], |row| row.get::<_, String>(0))? {
                    kinds.push(kind?);
                }
            }
            Ok::<_, StoreError>(kinds)
        })
        .await
        .expect("read the telemetry log");
    assert_eq!(spans, ["harness_boot", "script_exec"], "the boot and the turn are in the telemetry log");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_1_script_session_refuses_messages() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e08-1-script-message").await;
    let seen = scenario(&stage).await;
    let (status, refused) = &seen.script_message;
    assert_eq!(*status, 409, "{refused}");
    assert_eq!(refused["code"], json!("NON_INTERACTIVE_SESSION"), "{refused}");
    assert_eq!(seen.detail["interactive"], json!(false));
    stage.close().await;
}

fn event<'a>(records: &'a [Map<String, Value>], name: &str, field: &str, value: &Value) -> &'a Map<String, Value> {
    records
        .iter()
        .find(|record| record.get(field) == Some(value))
        .unwrap_or_else(|| panic!("no {name} with {field} = {value}: {records:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_goal_workflow_and_script_session_events_are_logged() {
    let logs: LogCapture = capture();
    let instance = "dev-x2-goal-events";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    let seen = scenario(&stage).await;
    stage.close().await;
    let goal_id = seen.created["goal_id"].clone();
    let workflow_id = seen.created["workflow_ids"][0].clone();
    let session_id = seen.created["session_ids"][0].clone();

    let record = event(&logs.named(instance, "goal.created"), "goal.created", "goal_id", &goal_id).clone();
    assert_event_contract(&record, "goal.created");
    assert_eq!(record["template"], json!("tools/check"));
    assert_eq!(record["input_valid"], json!(true));

    let transitions = logs.named(instance, "goal.transition");
    let record = transitions
        .iter()
        .find(|r| r["goal_id"] == goal_id && r["to"] == json!("completed"))
        .unwrap_or_else(|| panic!("goal completes: {transitions:?}"));
    assert_event_contract(record, "goal.transition");

    let record = event(&logs.named(instance, "workflow.created"), "workflow.created", "workflow_id", &workflow_id).clone();
    assert_event_contract(&record, "workflow.created");
    assert_eq!(record["module_name"], json!("null"));

    let transitions = logs.named(instance, "workflow.transition");
    let record = transitions
        .iter()
        .find(|r| r["workflow_id"] == workflow_id && r["to"] == json!("done"))
        .unwrap_or_else(|| panic!("workflow finishes: {transitions:?}"));
    assert_event_contract(record, "workflow.transition");
    assert_eq!(record["trigger"], json!("report"));

    let rejected = logs.named(instance, "workflow.report_rejected");
    let record = rejected.first().unwrap_or_else(|| panic!("the sloppy report is rejected"));
    assert_event_contract(record, "workflow.report_rejected");
    assert_eq!(record["code"], json!("INVALID_REPORT"));

    let record = event(&logs.named(instance, "session.created"), "session.created", "session_id", &session_id).clone();
    assert_event_contract(&record, "session.created");
    assert_eq!(record["owner"], json!("workflow"));
    assert_eq!(record["task_state"], json!("\"active\""));

    let states = logs.named(instance, "session.state");
    let record = states
        .iter()
        .find(|r| r["session_id"] == session_id && r["field"] == json!("task_state") && r["to"] == json!("done"))
        .unwrap_or_else(|| panic!("the node session reports done: {states:?}"));
    assert_event_contract(record, "session.state");
    assert_eq!(record["trigger"], json!("TurnEnd(done)"));

    let record = event(&logs.named(instance, "session.turn_ended"), "session.turn_ended", "session_id", &session_id).clone();
    assert_event_contract(&record, "session.turn_ended");
    assert_eq!(record["stop"], json!("end_turn"));
    assert_eq!(record["ttft_ms"], json!("null"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_wake_desk_ticks_a_due_wake_by_itself() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e08-8-desk-wake").await;
    configure(&stage).await;
    let created = create_goal(&stage, "tools/nap", json!({})).await;
    let session_id = created["session_ids"][0].as_str().expect("session id");
    let detail = stage
        .wait_get(&format!("/api/sessions/{session_id}"), "the due wake runs a second turn", |status, body| {
            status == 200 && body["turns"][1]["outcome"] == json!("completed")
        })
        .await;
    assert_eq!(detail["turns"][0]["trigger"], json!("instruction"), "{detail}");
    assert_eq!(detail["turns"][1]["trigger"], json!("wake"), "{detail}");
    let workflow_id = created["workflow_ids"][0].as_str().expect("workflow id");
    let (status, workflow) = stage.get(&format!("/api/workflows/{workflow_id}")).await;
    assert_eq!((status, &workflow["state"]), (200, &json!("running")), "a waking node keeps its workflow running: {workflow}");
    let (status, blocks) = stage.get_readonly(&format!("/api/sessions/{session_id}/blocks")).await;
    assert_eq!(status, 200, "{blocks}");
    let wake = blocks["items"]
        .as_array()
        .expect("blocks")
        .iter()
        .find(|b| b["kind"] == json!("system_info"))
        .unwrap_or_else(|| panic!("the wake shows as a system_info block: {blocks}"));
    assert_eq!(wake["origin_kind"], json!("engine"), "{wake}");
    assert!(wake["content"]["wake_at"].is_i64(), "{wake}");
    stage.close().await;
}
