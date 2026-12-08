use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{AdapterSelect, BuiltinAdapters, Daemon, DaemonConfig, DaemonHandle};
use ail_desk::{Desk, DeskConfig, DeskHandle, Plane};
use ail_engine::zones::sessions::{NewSession, Owner, SessionsCommand, SessionsReply, Settings};
use ail_engine::{Actor, Command, Reply};
use ail_harness::{
    AcpAdapter, AdapterKind, HarnessAdapter, HarnessDef, HarnessError, HarnessSession, OpenSessionRequest,
    OsProcessTree, ProcessTree,
};
use ail_proto::post_json;
use ail_testkit::{
    FaultProcessTree, ManualClock, commit_files, http_get, http_put, init_repo, script_fixture, set_identity,
    write_desk_toml,
};
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

use super::{FaultDialer, WAIT, issue_code, join, start_desk_with, wait_client};

pub const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
pub const CHAT_HARNESS: &str = "claude";
const SCENARIO_ENV: &str = "MOCK_ACP_SCENARIO";

pub fn ail_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ail"))
}

pub fn mock_agent() -> PathBuf {
    let ail = ail_exe();
    let agent = ail.with_file_name(format!("mock-acp-agent{}", std::env::consts::EXE_SUFFIX));
    assert!(
        agent.is_file(),
        "{} is not built: run `cargo build -p ail-testkit --bin mock-acp-agent` (or `cargo test --workspace`) first; expected next to {}",
        agent.display(),
        ail.display()
    );
    agent
}

pub fn script_plugin(marker: &str, sleep_ms: u64) -> String {
    format!(
        "version: 1
roles:
  - name: checker
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--stdout', '{marker}', '--sleep-ms', '{sleep_ms}', '--write-report', '{{\"state\":\"done\",\"summary\":\"{marker}\"}}']
      timeout_s: 120
    permissions: [workspace_read]
workflows:
  - {{name: check-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: check, role: checker}}]}}
goals:
  - name: check
    input_schema: {{type: object}}
    nodes: [{{id: run, workflow: check-flow}}]
"
    )
}

pub struct MockAgents {
    instance: String,
    agent: PathBuf,
    scenario: PathBuf,
    tree: Arc<dyn ProcessTree>,
    builtin: BuiltinAdapters,
}

fn wire_log(dir: &Path) -> PathBuf {
    dir.join("mock-agent.wire.jsonl")
}

pub fn session_opens(dir: &Path) -> Vec<String> {
    let path = wire_log(dir);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("a wire log frame {line}: {e}")))
        .filter_map(|frame| frame["method"].as_str().map(str::to_string))
        .filter(|method| ["session/new", "session/resume", "session/load"].contains(&method.as_str()))
        .collect()
}

impl MockAgents {
    pub fn new(dir: &Path, instance: &str) -> MockAgents {
        MockAgents::with(dir, instance, json!({}), Arc::new(OsProcessTree::new()))
    }

    pub fn surviving_close(dir: &Path, instance: &str) -> MockAgents {
        MockAgents::with(dir, instance, json!({ "linger_on_eof": true }), Arc::new(FaultProcessTree))
    }

    pub fn with(dir: &Path, instance: &str, extra: Value, tree: Arc<dyn ProcessTree>) -> MockAgents {
        let agent = mock_agent();
        fs::create_dir_all(dir).unwrap_or_else(|e| panic!("create {}: {e}", dir.display()));
        let scenario = dir.join("mock-agent.json");
        let mut body = json!({
            "wire_log": wire_log(dir),
            "prompt_steps": true,
            "envelope_steps": [{ "end": "end_turn" }],
            "config_options": [
                {"id": "mode", "category": "mode", "values": ["bypassPermissions", "default"]},
                {"id": "model", "category": "model", "values": ["m1", "m2"]},
                {"id": "effort", "category": "thought_level", "values": ["low", "high"]}
            ]
        });
        for (key, value) in extra.as_object().expect("the extra scenario keys are an object") {
            body[key] = value.clone();
        }
        fs::write(&scenario, body.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", scenario.display()));
        MockAgents {
            instance: instance.to_string(),
            agent,
            scenario,
            tree,
            builtin: BuiltinAdapters::new(instance),
        }
    }
}

impl AdapterSelect for MockAgents {
    fn select(&self, def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
        if def.kind == AdapterKind::Script {
            return self.builtin.select(def);
        }
        let mut def = def.clone();
        def.spec.insert("program".to_string(), json!(&self.agent));
        def.spec.insert("args".to_string(), json!([]));
        let mut env = def.spec.get("env").cloned().unwrap_or_else(|| json!({}));
        env[SCENARIO_ENV] = json!(self.scenario);
        def.spec.insert("env".to_string(), env);
        let adapter = AcpAdapter::new(&def, self.tree.clone(), &self.instance)?;
        Ok(Arc::new(RealShim(adapter)))
    }
}

struct RealShim(AcpAdapter);

impl HarnessAdapter for RealShim {
    fn harness_id(&self) -> &str {
        self.0.harness_id()
    }

    fn interactive(&self) -> bool {
        self.0.interactive()
    }

    fn open_session(
        &self,
        mut request: OpenSessionRequest,
    ) -> BoxFuture<'_, Result<Box<dyn HarnessSession>, HarnessError>> {
        request.mcp.program = ail_exe();
        self.0.open_session(request)
    }
}

pub struct World {
    pub root: PathBuf,
    pub instance: String,
    pub desk: DeskHandle,
    pub daemons: Vec<DaemonHandle>,
    links: BTreeMap<String, Arc<FaultDialer>>,
    homes: BTreeMap<String, PathBuf>,
}

pub fn checkout_ok(body: &Value, name: &str) -> bool {
    body["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|p| p["name"] == json!(name) && p["checkout"]["state"] == json!("ok")))
}

pub fn slashed(dir: &Path) -> String {
    dir.to_string_lossy().replace('\\', "/")
}

impl World {
    pub async fn open(root: &Path, instance: &str, clients: &[&str]) -> World {
        World::open_with(root, instance, clients, |_| {}).await
    }

    pub async fn open_with(
        root: &Path,
        instance: &str,
        clients: &[&str],
        configure: impl Fn(&mut DaemonConfig),
    ) -> World {
        let desk = start_desk_with(&root.join("desk"), instance, DESK_TOML).await;
        World::attach(root, instance, clients, desk, configure).await
    }

    pub async fn open_clocked(
        root: &Path,
        instance: &str,
        clients: &[&str],
        clock: Arc<ManualClock>,
        configure: impl Fn(&mut DaemonConfig),
    ) -> World {
        let data_dir = root.join("desk");
        write_desk_toml(&data_dir, DESK_TOML);
        let mut config = DeskConfig::load(&data_dir, instance)
            .unwrap_or_else(|e| panic!("load desk.toml in {}: {e}", data_dir.display()));
        config.clock = clock;
        let desk = Desk::start(config)
            .await
            .unwrap_or_else(|e| panic!("start desk {instance}: {e}"));
        World::attach(root, instance, clients, desk, configure).await
    }

    async fn attach(
        root: &Path,
        instance: &str,
        clients: &[&str],
        desk: DeskHandle,
        configure: impl Fn(&mut DaemonConfig),
    ) -> World {
        let mut daemons = Vec::new();
        let mut links = BTreeMap::new();
        let mut homes = BTreeMap::new();
        for client in clients {
            let code = issue_code(&desk).await;
            let state_dir = join(&desk, &code, client, root, instance)
                .await
                .unwrap_or_else(|e| panic!("join {client} to {instance}: {e}"));
            let home = root.join(format!("home-{client}"));
            fs::create_dir_all(&home).unwrap_or_else(|e| panic!("create {}: {e}", home.display()));
            let link = FaultDialer::new(Arc::new(desk.mem_dialer()));
            let mut config = DaemonConfig::new(&state_dir, instance);
            config.dialer = link.clone();
            config.adapters = Arc::new(MockAgents::new(&root.join(format!("agents-{client}")), instance));
            config.reconnect_min = Duration::from_millis(50);
            config.reconnect_max = Duration::from_millis(400);
            config.config_poll = Duration::from_millis(300);
            config.home = Some(home.clone());
            configure(&mut config);
            daemons.push(Daemon::start(config).await.unwrap_or_else(|e| panic!("start {client} of {instance}: {e}")));
            wait_client(&desk, client, true).await;
            links.insert(client.to_string(), link);
            homes.insert(client.to_string(), home);
        }
        World {
            root: root.to_path_buf(),
            instance: instance.to_string(),
            desk,
            daemons,
            links,
            homes,
        }
    }

    pub fn home(&self, client: &str) -> &Path {
        self.homes
            .get(client)
            .unwrap_or_else(|| panic!("{}: no client {client} in this world", self.instance))
    }

    pub async fn sever(&self, client: &str) {
        self.link(client).sever();
        wait_client(&self.desk, client, false).await;
    }

    pub async fn restore(&self, client: &str) {
        self.link(client).restore();
        wait_client(&self.desk, client, true).await;
    }

    fn link(&self, client: &str) -> &FaultDialer {
        self.links
            .get(client)
            .unwrap_or_else(|| panic!("{}: no client {client} in this world", self.instance))
    }

    pub async fn set_capacity(&self, items: &[(&str, &str, i64)]) {
        let items: Vec<Value> = items
            .iter()
            .map(|(resource, client, capacity)| json!({ "resource": resource, "client_name": client, "capacity": capacity }))
            .collect();
        let (status, body) = self.put("/api/cfg/resource-capacity", json!({ "items": items })).await;
        assert_eq!(status, 200, "{}: PUT /api/cfg/resource-capacity: {body}", self.instance);
    }

    pub fn desk_db(&self) -> rusqlite::Connection {
        let path = self.root.join("desk").join("desk.db");
        let db = rusqlite::Connection::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
        db.busy_timeout(Duration::from_secs(10)).expect("set busy_timeout");
        db
    }

    pub fn control(&self) -> SocketAddr {
        self.desk.addrs(Plane::Control)[0]
    }

    pub fn readonly(&self) -> SocketAddr {
        self.desk.addrs(Plane::Readonly)[0]
    }

    pub fn projects(&self, client: &str) -> PathBuf {
        self.root.join(format!("projects-{client}"))
    }

    pub async fn get(&self, path: &str) -> (u16, Value) {
        let response = http_get(self.control(), path).await;
        (response.status, response.json())
    }

    pub async fn get_readonly(&self, path: &str) -> (u16, Value) {
        let response = http_get(self.readonly(), path).await;
        (response.status, response.json())
    }

    pub async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        let response = http_put(self.control(), path, &body).await;
        (response.status, response.json())
    }

    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let addr = self.control();
        let tcp = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let response = post_json(tcp, &addr.to_string(), path, &body)
            .await
            .unwrap_or_else(|e| panic!("POST {path} on {}: {e}", self.instance));
        (response.status, response.body)
    }

    pub async fn verify(&self, workflow_id: &str) -> Value {
        let (status, receipt) = self.post(&format!("/api/workflows/{workflow_id}/verify"), json!({})).await;
        assert_eq!((status, &receipt["verified"]), (200, &json!(true)), "a person approves {workflow_id}: {receipt}");
        receipt
    }

    pub async fn wait_get(&self, path: &str, what: &str, done: impl Fn(u16, &Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let (status, body) = self.get(path).await;
            if done(status, &body) {
                return body;
            }
            assert!(
                Instant::now() < deadline,
                "{}: {what}: GET {path} answered {status} {body}",
                self.instance
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn configure(&self, main_client: &str, app_client: &str, plugin_yaml: &str) {
        self.configure_with(main_client, app_client, plugin_yaml, "").await
    }

    pub async fn configure_with(&self, main_client: &str, app_client: &str, plugin_yaml: &str, main_extra: &str) {
        self.configure_files(main_client, app_client, plugin_yaml, main_extra, &[]).await
    }

    pub async fn configure_files(
        &self,
        main_client: &str,
        app_client: &str,
        plugin_yaml: &str,
        main_extra: &str,
        plugin_files: &[(&str, &str)],
    ) {
        let (status, body) = self
            .put(
                "/api/cfg/harness-bindings",
                json!({ "items": [{ "scope": "tier", "key": "default", "harness": CHAT_HARNESS }] }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        self.prepare_main(main_client, app_client, plugin_yaml, main_extra, plugin_files);
        self.register_main(main_client, app_client).await;
    }

    pub fn prepare_main(
        &self,
        main_client: &str,
        app_client: &str,
        plugin_yaml: &str,
        main_extra: &str,
        plugin_files: &[(&str, &str)],
    ) {
        let remotes = self.root.join("remotes");
        let tools = remotes.join("tools");
        init_repo(&tools);
        let plugin_yaml = plugin_yaml.replace("FIXTURE", &slashed(&script_fixture()));
        let mut files = vec![(".ail/plugin.yaml", plugin_yaml.as_str()), (".ail/scripts/probe.txt", "probe")];
        files.extend_from_slice(plugin_files);
        commit_files(&tools, &files, "tools");
        let app = remotes.join("app");
        init_repo(&app);
        commit_files(
            &app,
            &[("README.md", "app\n"), (".gitignore", "target/\n"), (".gitattributes", "* -text\n")],
            "app",
        );
        let main_yaml = format!(
            "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: tools, kind: plugin, remote: '{}'}}\n  - {{name: app, kind: repo, client: {app_client}, remote: '{}'}}\n{}",
            slashed(&tools),
            slashed(&app),
            main_extra.replace("FIXTURE", &slashed(&script_fixture()))
        );
        let main_dir = self.projects(main_client).join("main");
        init_repo(&main_dir);
        commit_files(&main_dir, &[(".ail/main.yaml", main_yaml.as_str())], "main config");
    }

    pub async fn register_main(&self, main_client: &str, app_client: &str) {
        let (status, body) = self.put("/api/main-repo", json!({ "client": main_client, "name": "main" })).await;
        assert_eq!(status, 200, "{body}");
        let main_repo = self
            .wait_get("/api/main-repo", "the main client pushes its configuration", |status, body| {
                status == 200 && !(body["snapshot"].is_null() && body["rejected"].is_null())
            })
            .await;
        assert!(main_repo["rejected"].is_null(), "the configuration is accepted: {main_repo}");
        self.wait_get("/api/projects", "app and tools are checked out", |status, body| {
            status == 200 && checkout_ok(body, "app") && checkout_ok(body, "tools")
        })
        .await;
        set_identity(&self.projects(app_client).join("app"));
    }

    pub async fn goal(&self, template: &str, inputs: Value) -> Value {
        let (status, created) = self
            .post("/api/goals", json!({ "kind": "Playbook", "title": template, "template": template, "project": "app", "inputs": inputs }))
            .await;
        assert_eq!(status, 200, "{}: {created}", self.instance);
        created
    }

    pub async fn settled_goal(&self, goal_id: &str, state: &str) -> Value {
        self.wait_get(&format!("/api/goals/{goal_id}"), &format!("goal {goal_id} becomes {state}"), |status, body| {
            status == 200 && body["state"] == json!(state)
        })
        .await
    }

    pub async fn chat(&self, client: &str, permissions: &[&str]) -> String {
        self.open_chat(json!({ "client": client, "harness": CHAT_HARNESS, "permissions": permissions }))
            .await
    }

    pub async fn project_chat(&self, client: &str, project: &str, permissions: &[&str]) -> String {
        self.open_chat(json!({ "client": client, "harness": CHAT_HARNESS, "permissions": permissions, "project": project }))
            .await
    }

    async fn open_chat(&self, body: Value) -> String {
        let (status, created) = self.post("/api/sessions", body).await;
        assert_eq!(status, 200, "{}: {created}", self.instance);
        let id = created["session_id"].as_str().expect("session id").to_string();
        self.wait_get(&format!("/api/sessions/{id}"), "the chat opens", |status, body| {
            status == 200 && body["status"] == json!("ready")
        })
        .await;
        id
    }

    pub async fn router(&self, client: &str) -> String {
        let reply = self
            .desk
            .apply(
                Actor::Engine,
                Command::Sessions(SessionsCommand::Create(NewSession {
                    owner: Owner::Server,
                    role: "official/router".to_string(),
                    permissions: ["goal_manage", "workflow_dispatch", "workflow_control"].map(str::to_string).to_vec(),
                    harness: CHAT_HARNESS.to_string(),
                    settings: Settings::default(),
                    client: client.to_string(),
                    project: None,
                    cwd: None,
                    machines: None,
                })),
            )
            .await
            .unwrap_or_else(|e| panic!("{}: open the Router session: {e}", self.instance));
        let Reply::Sessions(SessionsReply::Applied { session_id, .. }) = reply else {
            panic!("{}: not a session reply: {reply:?}", self.instance);
        };
        session_id
    }

    pub async fn say(&self, session: &str, steps: Value) -> String {
        let (status, sent) = self
            .post(&format!("/api/sessions/{session}/messages"), json!({ "text": steps.to_string() }))
            .await;
        assert_eq!(status, 200, "{}: {sent}", self.instance);
        sent["turn_id"].as_str().expect("turn id").to_string()
    }

    pub async fn turn_ended(&self, session: &str, turn: &str) -> Value {
        let detail = self
            .wait_get(&format!("/api/sessions/{session}"), &format!("turn {turn} ends"), |status, body| {
                status == 200
                    && body["status"] == json!("ready")
                    && body["turns"]
                        .as_array()
                        .is_some_and(|turns| turns.iter().any(|t| t["id"] == json!(turn) && !t["outcome"].is_null()))
            })
            .await;
        detail["turns"]
            .as_array()
            .and_then(|turns| turns.iter().find(|t| t["id"] == json!(turn)).cloned())
            .expect("the ended turn")
    }

    pub async fn blocks(&self, session: &str) -> Vec<Value> {
        let mut items = Vec::new();
        let mut after = 0;
        loop {
            let (status, page) = self
                .get_readonly(&format!("/api/sessions/{session}/blocks?after_seq={after}"))
                .await;
            assert_eq!(status, 200, "{page}");
            let found = page["items"].as_array().expect("blocks").clone();
            if let Some(last) = found.last() {
                after = last["seq"].as_i64().expect("seq");
            }
            items.extend(found);
            if page["has_more"] == json!(false) {
                return items;
            }
        }
    }

    pub async fn turn_blocks(&self, session: &str, turn: &str) -> Vec<Value> {
        let deadline = Instant::now() + WAIT;
        loop {
            let blocks: Vec<Value> = self
                .blocks(session)
                .await
                .into_iter()
                .filter(|block| block["turn_id"] == json!(turn))
                .collect();
            if !blocks.is_empty() {
                return blocks;
            }
            assert!(Instant::now() < deadline, "{}: turn {turn} of {session} records no blocks", self.instance);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn tool_answer(&self, session: &str, turn: &str) -> Value {
        let outcome = self.turn_ended(session, turn).await;
        assert_eq!(outcome["outcome"], json!("completed"), "{}: {outcome}", self.instance);
        let blocks = self.turn_blocks(session, turn).await;
        let text = blocks
            .iter()
            .find(|block| block["kind"] == json!("assistant_message"))
            .and_then(|block| block["content"]["text"].as_str())
            .unwrap_or_else(|| panic!("turn {turn} has no assistant text: {blocks:?}"));
        let answer: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("not an MCP answer ({e}): {text}"));
        answer["result"].clone()
    }

    pub async fn call(&self, session: &str, tool: &str, arguments: Value) -> Value {
        let turn = self
            .say(session, json!([{ "mcp_call": { "name": tool, "arguments": arguments } }, { "end": "end_turn" }]))
            .await;
        self.tool_answer(session, &turn).await
    }

    pub async fn restart_desk(self) -> World {
        let world = self.restart_desk_unwaited().await;
        for client in world.links.keys() {
            wait_client(&world.desk, client, true).await;
        }
        world
    }

    pub async fn restart_desk_unwaited(self) -> World {
        let World {
            root,
            instance,
            desk,
            daemons,
            links,
            homes,
        } = self;
        for link in links.values() {
            link.sever();
        }
        desk.shutdown().await.unwrap_or_else(|e| panic!("shut down the desk of {instance}: {e}"));
        let desk = start_desk_with(&root.join("desk"), &instance, DESK_TOML).await;
        for link in links.values() {
            link.retarget(Arc::new(desk.mem_dialer()));
            link.restore();
        }
        World {
            root,
            instance,
            desk,
            daemons,
            links,
            homes,
        }
    }

    pub async fn close(self) {
        for daemon in self.daemons {
            daemon.shutdown().await.expect("shut down the daemon");
        }
        self.desk.shutdown().await.expect("shut down the desk");
    }
}

pub fn result_text(result: &Value) -> &str {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text block in {result}"))
}

pub async fn live_blocks(addr: SocketAddr, session: &str) -> Vec<Value> {
    let url = format!("ws://{addr}/api/live");
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect readonly {addr}: {e}"));
    let (mut socket, _) = tokio_tungstenite::client_async(url.as_str(), tcp)
        .await
        .unwrap_or_else(|e| panic!("open {url}: {e}"));
    let watch = json!({ "t": "watch", "watch_id": 1, "session_id": session, "after_seq": 0 });
    socket
        .send(Message::Text(watch.to_string().into()))
        .await
        .unwrap_or_else(|e| panic!("watch {session} on {url}: {e}"));
    let mut blocks = Vec::new();
    let deadline = Instant::now() + WAIT;
    loop {
        let next = tokio::time::timeout_at(deadline.into(), socket.next())
            .await
            .unwrap_or_else(|_| panic!("{url} sent no caught_up for {session} within {WAIT:?}"));
        let frame = next
            .unwrap_or_else(|| panic!("{url} closed before caught_up"))
            .unwrap_or_else(|e| panic!("read {url}: {e}"));
        let Message::Text(text) = frame else { continue };
        let message: Value = serde_json::from_str(text.as_str()).unwrap_or_else(|e| panic!("{url} sent no JSON ({e}): {text}"));
        match message["t"].as_str() {
            Some("blocks") => blocks.extend(message["blocks"].as_array().expect("a blocks list").iter().cloned()),
            Some("caught_up") => return blocks,
            _ => {}
        }
    }
}
