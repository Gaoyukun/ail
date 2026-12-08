use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{DaemonConfig, IDENTITY_DIR};
use ail_proto::{Identity, cert_from_pem, client_config, key_from_pem, server_name};
use ail_testkit::{FaultGit, Scratch, TarEntry, UI_MANIFEST, http_send, tar_gz, temp_dir, ui_manifest};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::jobs::{field, gated, run};
use super::mcp::{machine, tool_ctx};
use super::world::World;
use super::{WAIT, contains, issue_code, join, join_addr};

pub const C1: &str = "c1";
pub const C2: &str = "c2";
pub const RUST_TEST: &str = "plugin:tools:rust-test";
pub const STEPPER: [&str; 5] = ["workspace_read", "workspace_write", "report_review", "report_present", "event_emit"];
pub const PLANNER: [&str; 4] = ["workspace_read", "workflow_dispatch", "module_dispatch", "workflow_control"];
pub const OWNER: [&str; 2] = ["workspace_read", "workflow_dispatch"];
pub const CALLER: [&str; 2] = ["workspace_read", "assistant_call"];
pub const SHORTCUTS: &str = "shortcuts:\n  - {name: hello, project: app, argv: ['FIXTURE', '--stdout', 'hello'], timeout_s: 30}\n";
const HOLD_MS: u64 = 300_000;
const PROMPT: (&str, &str) = (".ail/prompts/stepper.md", "Do the step you are given.");
const SETTLE_QUIET: Duration = Duration::from_millis(500);
const SETTLE_MAX: Duration = Duration::from_secs(20);
const SDK: &str = r#"<script src="/plugins/shell/static/sdk.js"></script>"#;
const PRESENT_CSS: &str = r#"<link rel="stylesheet" href="/plugins/shell/static/kit/present.css">"#;
const PRESENT_KIT: &str = r#"<script src="/plugins/shell/static/kit/present.js"></script>"#;

pub fn plugin_yaml() -> String {
    let report = |value: Value| value.to_string();
    let held = report(json!({ "state": "done", "summary": "held" }));
    let planned = report(json!({ "state": "done", "summary": "planned" }));
    let owned = report(json!({ "state": "done", "summary": "owned" }));
    let quick = report(json!({ "state": "done", "summary": "quick" }));
    let told = report(json!({ "state": "done", "summary": "told", "next": "tidy the rest as well" }));
    let built = report(json!({ "state": "done", "summary": "built" }));
    let passed = report(json!({ "state": "done", "summary": "looks right", "verdict": "pass" }));
    let revise = report(json!({ "state": "done", "summary": "needs work", "verdict": "revise", "reason": "tighten it" }));
    format!(
        "version: 1
roles:
  - {{name: stepper, prompt: prompts/stepper.md, permissions: [{stepper}]}}
  - {{name: caller, prompt: prompts/stepper.md, permissions: [{caller}]}}
  - {{name: helper, prompt: prompts/stepper.md, permissions: [workspace_read]}}
  - name: holder
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--sleep-ms', '{HOLD_MS}', '--write-report', '{held}'], timeout_s: 600}}
    permissions: [workspace_read]
  - name: planner
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--sleep-ms', '{HOLD_MS}', '--write-report', '{planned}'], timeout_s: 600}}
    permissions: [{planner}]
  - name: owner
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--sleep-ms', '{HOLD_MS}', '--write-report', '{owned}'], timeout_s: 600}}
    permissions: [{owner}]
  - name: quick
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--write-report', '{quick}'], timeout_s: 120}}
    permissions: [workspace_read]
  - name: teller
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--write-report', '{told}'], timeout_s: 120}}
    permissions: [workspace_read]
  - name: builder
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--commit', 'src/login.txt', 'login page', '--write-report', '{built}'], timeout_s: 120}}
    permissions: [workspace_read]
  - name: reviewer
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--write-report', '{passed}'], timeout_s: 120}}
    permissions: [workspace_read]
  - name: reviser
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--write-report', '{revise}'], timeout_s: 120}}
    permissions: [workspace_read]
workflows:
  - {{name: step-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: step, role: stepper}}]}}
  - {{name: hold-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: hold, role: holder}}]}}
  - {{name: quick-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: quick, role: quick}}]}}
  - {{name: tell-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: tell, role: teller}}]}}
  - {{name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{{node: plan, role: planner}}]}}
  - {{name: own-flow, role_class: module_owner, graph: execute, closing_mode: none, chain: [{{node: own, role: owner}}]}}
  - name: ship
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {{node: implement, role: builder}}
      - {{node: review, role: reviewer, rollback_to: implement, max_rounds: 2}}
  - name: strict
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {{node: implement, role: quick}}
      - {{node: review, role: reviser, rollback_to: implement, max_rounds: 1}}
goals:
  - name: two-step
    input_schema: {{type: object}}
    nodes: [{{id: n1, workflow: step-flow}}, {{id: n2, workflow: step-flow, depends_on: [n1]}}]
  - name: quick-two
    input_schema: {{type: object}}
    nodes: [{{id: q1, workflow: quick-flow}}, {{id: q2, workflow: quick-flow, depends_on: [q1]}}]
resources:
  - {{name: rust-test, match: ['cargo\\s+test'], capacity: 1}}
",
        stepper = STEPPER.join(", "),
        caller = CALLER.join(", "),
        planner = PLANNER.join(", "),
        owner = OWNER.join(", "),
    )
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

pub struct Live {
    ws: WebSocketStream<TcpStream>,
}

impl Live {
    pub async fn open(addr: SocketAddr) -> Live {
        let tcp = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("connect {addr}: {e}"));
        let (ws, _) = tokio_tungstenite::client_async(format!("ws://{addr}/api/live"), tcp)
            .await
            .unwrap_or_else(|e| panic!("open /api/live on {addr}: {e}"));
        let mut live = Live { ws };
        let hello = live
            .next(Instant::now() + WAIT)
            .await
            .unwrap_or_else(|| panic!("/api/live on {addr} sent no hello"));
        assert_eq!(hello["t"], json!("hello"), "{hello}");
        live
    }

    pub async fn next(&mut self, deadline: Instant) -> Option<Value> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let frame = tokio::time::timeout(left, self.ws.next()).await.ok()?;
            match frame {
                Some(Ok(Message::Text(text))) => {
                    let message: Value = serde_json::from_str(text.as_str())
                        .unwrap_or_else(|e| panic!("/api/live sent non-JSON ({e}): {text}"));
                    if message["t"] != json!("ping") {
                        return Some(message);
                    }
                }
                Some(Ok(_)) => {}
                other => panic!("/api/live ended: {other:?}"),
            }
        }
    }

    pub async fn frames(&mut self, within: Duration) -> Vec<Value> {
        let deadline = Instant::now() + within;
        let mut seen = Vec::new();
        while let Some(message) = self.next(deadline).await {
            seen.push(message);
        }
        seen
    }

    pub async fn settle(&mut self) {
        let deadline = Instant::now() + SETTLE_MAX;
        let mut seen = Vec::new();
        while let Some(message) = self.next(Instant::now() + SETTLE_QUIET).await {
            seen.push(message);
            assert!(Instant::now() < deadline, "/api/live never went quiet within {SETTLE_MAX:?}: {seen:?}");
        }
    }

    pub async fn changed(&mut self, wanted: &[(String, Option<String>)], within: Duration) -> Vec<Value> {
        let deadline = Instant::now() + within;
        let mut missing = wanted.to_vec();
        let mut seen = Vec::new();
        while !missing.is_empty() {
            let Some(message) = self.next(deadline).await else {
                panic!("changed {missing:?} did not come within {within:?}; the page saw {seen:?}");
            };
            if message["t"] == json!("changed") {
                let kind = text(&message["kind"]);
                let id = message["id"].as_str().map(str::to_string);
                missing.retain(|(want_kind, want_id)| !(*want_kind == kind && *want_id == id));
            }
            seen.push(message);
        }
        seen
    }

    pub async fn interaction(&mut self, expected: &Value) -> Value {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        loop {
            let Some(message) = self.next(deadline).await else {
                panic!("no interaction like {expected} within {WAIT:?}; the page saw {seen:?}");
            };
            if message["t"] == json!("interaction") && contains(&message, expected) {
                assert!(message["seq"].is_u64() && message["at"].is_u64(), "seq and at: {message}");
                return message;
            }
            seen.push(message);
        }
    }
}

pub async fn send(addr: SocketAddr, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    let bytes = body.map(|body| body.to_string()).unwrap_or_default();
    let headers = [("Content-Type", "application/json")];
    let response = http_send(tcp, &addr.to_string(), method, path, &headers, bytes.as_bytes()).await;
    let parsed = match response.body.trim() {
        "" => Value::Null,
        text => serde_json::from_str(text).unwrap_or_else(|e| panic!("{method} {path} answered non-JSON ({e}): {text}")),
    };
    (response.status, parsed)
}

pub struct Scene {
    pub root: Scratch,
    pub world: World,
    names: BTreeMap<String, String>,
}

impl Scene {
    pub async fn bare(instance: &str, clients: &[&str], configure: impl Fn(&mut DaemonConfig)) -> Scene {
        let root = temp_dir();
        let world = World::open_with(root.path(), instance, clients, configure).await;
        Scene {
            root,
            world,
            names: BTreeMap::new(),
        }
    }

    pub async fn base(instance: &str, clients: &[&str]) -> Scene {
        Scene::base_with(instance, clients, |_| {}).await
    }

    pub async fn base_with(instance: &str, clients: &[&str], configure: impl Fn(&mut DaemonConfig)) -> Scene {
        let scene = Scene::bare(instance, clients, configure).await;
        scene.world.configure_files(C1, C1, &plugin_yaml(), SHORTCUTS, &[PROMPT]).await;
        scene.script_nodes();
        scene
    }

    pub async fn prepare_main(&self) {
        self.ok(
            "PUT",
            "/api/cfg/harness-bindings",
            Some(json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] })),
        )
        .await;
        self.world.prepare_main(C1, C1, &plugin_yaml(), SHORTCUTS, &[PROMPT]);
    }

    pub fn script_nodes(&self) {
        let report = json!({ "state": "progress", "summary": "working on it", "wake_after_s": 1800 });
        self.envelope(json!([
            { "agent_message_chunk": format!("Working.\n```ail-report\n{report}\n```") },
            { "end": "end_turn" }
        ]));
    }

    pub fn envelope(&self, steps: Value) {
        let path = self.world.root.join(format!("agents-{C1}")).join("mock-agent.json");
        let scenario = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let mut scenario: Value =
            serde_json::from_str(&scenario).unwrap_or_else(|e| panic!("{} is not JSON ({e})", path.display()));
        scenario["envelope_steps"] = steps;
        fs::write(&path, scenario.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    }

    pub fn name(&self, key: &str) -> String {
        self.names
            .get(key)
            .unwrap_or_else(|| panic!("{}: the scene has no {key}; it has {:?}", self.world.instance, self.names))
            .clone()
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.names.insert(key.to_string(), value.into());
    }

    pub fn resolve(&self, id: &Value) -> Option<String> {
        let id = id.as_str()?;
        Some(match id.starts_with('<') {
            true => self.name(id),
            false => id.to_string(),
        })
    }

    pub fn control(&self) -> SocketAddr {
        self.world.control()
    }

    pub async fn http(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        send(self.control(), method, path, body).await
    }

    pub async fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, answer) = self.http(method, path, body).await;
        assert!((200..300).contains(&status), "{}: {method} {path} answered {status} {answer}", self.world.instance);
        answer
    }

    pub fn row(&self, sql: &str, id: &str) -> String {
        self.world
            .desk_db()
            .query_row(sql, [id], |row| row.get(0))
            .unwrap_or_else(|e| panic!("{sql} with {id}: {e}"))
    }

    pub async fn cwd(&self, session: &str) -> PathBuf {
        let detail = self
            .world
            .wait_get(&format!("/api/sessions/{session}"), "the session has its working directory", |status, body| {
                status == 200 && body["cwd"].as_str().is_some_and(|cwd| Path::new(cwd).is_absolute())
            })
            .await;
        PathBuf::from(text(&detail["cwd"]))
    }

    pub async fn tool(&self, session: &str, permissions: &[&str], name: &str, args: Value) -> String {
        let cwd = self.cwd(session).await;
        self.tool_at(session, &cwd, permissions, name, args).await
    }

    pub async fn tool_at(&self, session: &str, cwd: &Path, permissions: &[&str], name: &str, args: Value) -> String {
        let permissions: Vec<String> = permissions.iter().map(|p| p.to_string()).collect();
        let ctx = tool_ctx(session, machine(C1, cwd), Vec::new(), &permissions);
        let Value::Object(args) = args else {
            panic!("tool arguments are an object: {args}");
        };
        let output = self
            .world
            .desk
            .call_tool(&ctx, name, args)
            .await
            .unwrap_or_else(|e| panic!("{}: {name} as {session}: {e}", self.world.instance));
        let output = serde_json::to_value(output).expect("tool output is JSON");
        text(&output["content"][0]["text"])
    }

    pub async fn tool_json(&self, session: &str, permissions: &[&str], name: &str, args: Value) -> Value {
        let answer = self.tool(session, permissions, name, args).await;
        serde_json::from_str(&answer).unwrap_or_else(|e| panic!("{name} answered non-JSON ({e}): {answer}"))
    }

    pub async fn settled(&self, session: &str) -> Value {
        self.world
            .wait_get(&format!("/api/sessions/{session}"), "every turn ends", |status, body| {
                status == 200
                    && body["status"] == json!("ready")
                    && body["turns"]
                        .as_array()
                        .is_some_and(|turns| !turns.is_empty() && turns.iter().all(|turn| !turn["outcome"].is_null()))
            })
            .await
    }

    pub async fn goal(&mut self, kind: &str, template: &str) -> (String, String, Option<String>) {
        let created = self
            .ok(
                "POST",
                "/api/goals",
                Some(json!({ "kind": kind, "title": format!("a {kind}"), "template": template, "project": "app" })),
            )
            .await;
        let session = created["session_ids"][0].as_str().map(str::to_string);
        (text(&created["goal_id"]), text(&created["workflow_ids"][0]), session)
    }

    pub async fn playbook(&mut self) {
        let created = self
            .ok(
                "POST",
                "/api/goals",
                Some(json!({ "kind": "Playbook", "title": "two steps", "template": "tools/two-step", "project": "app", "inputs": {} })),
            )
            .await;
        let goal = text(&created["goal_id"]);
        let s1 = text(&created["session_ids"][0]);
        let w1 = self.row("SELECT workflow_id FROM sessions WHERE id = ?1", &s1);
        let w2 = self
            .world
            .desk_db()
            .query_row(
                "SELECT id FROM workflows WHERE goal_id = ?1 AND id <> ?2",
                [&goal, &w1],
                |row| row.get::<_, String>(0),
            )
            .expect("the second node's workflow");
        self.settled(&s1).await;
        self.set("<g>", goal);
        self.set("<w1>", w1);
        self.set("<w2>", w2);
        self.set("<s1>", s1);
    }

    pub async fn queued_job(&mut self) {
        self.world.set_capacity(&[(RUST_TEST, C1, 0)]).await;
        let s1 = self.name("<s1>");
        let job = self.run(&s1, &gated("cargo test", "queued", 0)).await;
        self.wait_job(&job, "queued").await;
        self.set("<j>", job);
    }

    pub async fn run(&self, session: &str, command: &str) -> String {
        let started = run(&self.world, session, command, 0).await;
        field(&started, "job_id: ").to_string()
    }

    pub async fn wait_job(&self, job: &str, state: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let now: String = self.row("SELECT state FROM background_jobs WHERE id = ?1", job);
            if now == state {
                return;
            }
            assert!(Instant::now() < deadline, "job {job} is {now}, not {state}, after {WAIT:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn epic(&mut self) {
        let (goal, architect, session) = self.goal("Epic", "tools/plan-flow").await;
        let session = session.expect("the architect's session");
        self.world
            .wait_get(&format!("/api/sessions/{session}"), "the architect turn starts", |status, body| {
                status == 200 && body["turns"].as_array().is_some_and(|turns| !turns.is_empty())
            })
            .await;
        self.set("<g>", goal);
        self.set("<arch>", architect);
        self.set("<arch session>", session);
    }

    pub async fn dispatch(&self, template: &str, depends_on: &[String], task_id: Option<&str>) -> String {
        self.dispatch_by(&self.name("<arch session>"), &PLANNER, template, depends_on, task_id).await
    }

    pub async fn module(&self) -> (String, String) {
        let args = json!({
            "project": "app",
            "module_name": "ledger",
            "title": "the ledger module",
            "request": "own the ledger",
            "template": "tools/own-flow",
        });
        let receipt = self
            .tool_json(&self.name("<arch session>"), &PLANNER, "module_dispatch", args)
            .await;
        let workflow = text(&receipt["workflow_id"]);
        let verified = self.ok("POST", &format!("/api/workflows/{workflow}/verify"), Some(json!({}))).await;
        (workflow, text(&verified["session_id"]))
    }

    pub async fn dispatch_by(
        &self,
        session: &str,
        permissions: &[&str],
        template: &str,
        depends_on: &[String],
        task_id: Option<&str>,
    ) -> String {
        let mut args = json!({
            "project": "app",
            "template": template,
            "title": format!("a {template} worker"),
            "request": "do the work",
            "depends_on": depends_on,
        });
        if let Some(task_id) = task_id {
            args["task_id"] = json!(task_id);
        }
        let receipt = self.tool_json(session, permissions, "workflow_dispatch", args).await;
        text(&receipt["workflow_id"])
    }

    pub async fn workflow_state(&self, workflow: &str, state: &str) {
        let goal = self.name("<g>");
        self.world
            .wait_get(&format!("/api/goals/{goal}"), &format!("workflow {workflow} becomes {state}"), |status, body| {
                status == 200
                    && body["workflows"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|w| w["id"] == json!(workflow) && w["state"] == json!(state)))
            })
            .await;
    }

    pub async fn chat(&self) -> String {
        self.world.chat(C1, &["workspace_read"]).await
    }

    pub async fn router(&mut self) -> String {
        let router = self.world.router(C1).await;
        self.world
            .wait_get(&format!("/api/sessions/{router}"), "the Router opens", |status, body| {
                status == 200 && body["status"] == json!("ready")
            })
            .await;
        self.set("<router>", router.clone());
        router
    }

    pub async fn upload_artifact(&self) -> String {
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let sha: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        let path = format!(
            "/api/artifacts?version=9.9.9&os={}&arch={}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let addr = self.control();
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect {addr}: {e}"));
        let headers = [("Content-Type", "application/octet-stream")];
        let response = http_send(tcp, &addr.to_string(), "POST", &path, &headers, &bytes).await;
        assert_eq!(response.status, 200, "{}", response.body);
        sha
    }

    pub async fn switch_ended(&self, client: &str) -> Value {
        let path = format!("/api/clients/{client}/switches");
        let listed = self
            .world
            .wait_get(&path, "the version switch ends", |status, body| {
                status == 200 && body["items"][0]["ended_at"].is_i64()
            })
            .await;
        listed["items"][0].clone()
    }

    pub async fn pair(&self, name: &str) {
        let code = issue_code(&self.world.desk).await;
        join(&self.world.desk, &code, name, &self.world.root, &self.world.instance)
            .await
            .unwrap_or_else(|e| panic!("pair {name}: {e}"));
    }

    pub async fn upload_ui(&self, plugin: &str) -> (u16, String) {
        let dir = self.world.root.join(format!("state-{C1}")).join(IDENTITY_DIR);
        let read = |name: &str| {
            let path = dir.join(name);
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        };
        let identity = Identity {
            cert: cert_from_pem(&read("client.pem")).expect("client cert"),
            key: key_from_pem(&read("client.key")).expect("client key"),
            ca: cert_from_pem(&read("ca.pem")).expect("desk CA"),
        };
        let connector = TlsConnector::from(client_config(&identity).expect("client TLS config"));
        let addr = join_addr(&self.world.desk);
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect {addr}: {e}"));
        let tls = connector
            .connect(server_name(), tcp)
            .await
            .unwrap_or_else(|e| panic!("TLS to {addr}: {e}"));
        let entry: &[u8] = b"export function register() { return {}; }\n";
        let files = BTreeMap::from([("entry.js".to_string(), entry.to_vec())]);
        let manifest = ui_manifest(plugin, &json!({}), &files).to_string();
        let archive = tar_gz(&[TarEntry::File(UI_MANIFEST, manifest.as_bytes()), TarEntry::File("entry.js", entry)]);
        let sha: String = Sha256::digest(&archive).iter().map(|byte| format!("{byte:02x}")).collect();
        let headers = [
            ("X-Bundle-Sha256", sha.as_str()),
            ("X-Bundle-Source", "prebuilt"),
            ("Content-Type", "application/gzip"),
        ];
        let response = http_send(tls, "ail-desk", "PUT", &format!("/ui-bundles/{plugin}"), &headers, &archive).await;
        (response.status, response.body)
    }

    pub fn put_file(&self, path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("a file has a parent")).expect("create the parent directory");
        fs::write(path, text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    }

    pub async fn present(&self, session: &str) -> Value {
        let cwd = self.cwd(session).await;
        let page = format!("{PRESENT_CSS}{SDK}{PRESENT_KIT}<main class=deck><section class=slide data-feedback></section></main>");
        self.put_file(&cwd.join("deck").join("index.html"), &page);
        self.tool_json(session, &STEPPER, "report_present", json!({ "path": "deck", "title": "Deck" }))
            .await
    }

    pub async fn review(&self, session: &str) -> Value {
        let question = json!({ "title": "pick one", "ask": "Pick the export format.", "question": "Which format?" });
        self.tool_json(session, &STEPPER, "report_review", json!({ "question": question }))
            .await
    }

    pub async fn close(self) {
        self.world.close().await;
    }
}

pub fn hold_app_checkout() -> Arc<FaultGit> {
    Arc::new(FaultGit::hold_in("ensure_clone", "app"))
}
