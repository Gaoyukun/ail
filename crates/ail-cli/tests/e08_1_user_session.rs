mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{AdapterSelect, BuiltinAdapters, Daemon, DaemonConfig, DaemonHandle};
use ail_desk::{DeskHandle, Plane};
use ail_harness::{AdapterKind, HarnessAdapter, HarnessDef, HarnessError, InputBlock, TurnEventKind, TurnOutcome};
use ail_proto::fam::session::{ChatBlock, ChatBlockKind, StopReason, Usage};
use ail_proto::post_json;
use ail_testkit::{FakeHarness, FakeTurn, LogCapture, assert_event_contract, capture, http_get, temp_dir};
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;

use support::{WAIT, control, issue_code, join, start_desk_with, wait_client};

const CLIENT: &str = "c1";
const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";

struct Adapters(FakeHarness, BuiltinAdapters);

impl AdapterSelect for Adapters {
    fn select(&self, def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
        match def.kind {
            AdapterKind::Acp => Ok(Arc::new(self.0.clone())),
            AdapterKind::Script => self.1.select(def),
        }
    }
}

struct Stage {
    desk: DeskHandle,
    daemon: DaemonHandle,
    fake: FakeHarness,
    state_dir: PathBuf,
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        let desk = start_desk_with(&root.join("desk"), instance, DESK_TOML).await;
        let code = issue_code(&desk).await;
        let state_dir = join(&desk, &code, CLIENT, root, instance)
            .await
            .expect("join the desk");
        let fake = FakeHarness::new("claude", true);
        let mut config = DaemonConfig::new(&state_dir, instance);
        config.dialer = Arc::new(desk.mem_dialer());
        config.adapters = Arc::new(Adapters(fake.clone(), BuiltinAdapters::new(instance)));
        let daemon = Daemon::start(config).await.expect("start the daemon");
        wait_client(&desk, CLIENT, true).await;
        Stage {
            desk,
            daemon,
            fake,
            state_dir,
        }
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let response = http_get(control(&self.desk), path).await;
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

    async fn create(&self, permissions: &[&str]) -> (u16, Value) {
        self.post(
            "/api/sessions",
            json!({ "client": CLIENT, "harness": "claude", "permissions": permissions }),
        )
        .await
    }

    async fn session(&self, id: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let path = format!("/api/sessions/{id}");
        let deadline = Instant::now() + WAIT;
        loop {
            let (status, body) = self.get(&path).await;
            if status == 200 && done(&body) {
                return body;
            }
            assert!(Instant::now() < deadline, "{what}: GET {path} answered {status} {body}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn send(&self, id: &str, text: &str) -> Value {
        let (status, sent) = self.post(&format!("/api/sessions/{id}/messages"), json!({ "text": text })).await;
        assert_eq!(status, 200, "{sent}");
        sent
    }

    async fn wait_inputs(&self, count: usize) {
        let deadline = Instant::now() + WAIT;
        while self.fake.inputs().len() < count {
            assert!(Instant::now() < deadline, "the fake harness never got turn {count}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn close(self) {
        self.daemon.shutdown().await.expect("shut down the daemon");
        self.desk.shutdown().await.expect("shut down the desk");
    }
}

fn answer(text: &str) -> FakeTurn {
    FakeTurn::outcome(
        vec![TurnEventKind::TextDelta { text: text.to_string() }],
        TurnOutcome {
            stop_reason: StopReason::EndTurn,
            blocks: vec![ChatBlock {
                kind: ChatBlockKind::AssistantMessage,
                summary: text.to_string(),
                content: json!({ "text": text }),
            }],
            raw: text.to_string(),
            usage: Some(Usage {
                input_tokens: Some(10),
                output_tokens: Some(3),
                ..Usage::default()
            }),
            context: None,
            tool_spans: Vec::new(),
            report: None,
            prompt_resumes: 0,
        },
    )
}

fn session_id(created: &(u16, Value)) -> String {
    let (status, body) = created;
    assert_eq!(*status, 200, "{body}");
    body["session_id"].as_str().expect("session id").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_1_user_session_chats_cancels_and_closes_without_scheduling() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e08-1-user-session").await;
    let id = session_id(&stage.create(&["workspace_read", "observe_board"]).await);
    let opened = stage.session(&id, "the session opens", |s| s["status"] == json!("ready")).await;
    assert_eq!(opened["owner"], json!("user"));
    assert_eq!(opened["schedulable"], json!(false), "a user session is never scheduled");
    assert_eq!(opened["interactive"], json!(true));
    assert_eq!(opened["process_alive"], json!(true));
    assert_eq!(opened["task_state"], Value::Null);
    assert_eq!(opened["permissions"], json!(["workspace_read", "observe_board"]));
    let cwd = stage.state_dir.join("sessions").join(&id);
    assert!(cwd.is_dir(), "a session without a project gets its own directory");
    assert_eq!(
        PathBuf::from(opened["cwd"].as_str().expect("cwd")).canonicalize().expect("cwd exists"),
        cwd.canonicalize().expect("session dir exists")
    );
    let requests = stage.fake.opened();
    let env: Vec<&String> = requests[0].mcp.env.keys().collect();
    assert_eq!(env, ["AIL_MCP_ENDPOINT", "AIL_SESSION_AUTH"], "the interactive open carries an MCP token");

    stage.fake.push_turn(answer("hi there"));
    let (status, sent) = stage.post(&format!("/api/sessions/{id}/messages"), json!({ "text": "hello" })).await;
    assert_eq!(status, 200, "{sent}");
    let turn = sent["turn_id"].as_str().expect("turn id").to_string();
    let answered = stage
        .session(&id, "the first turn ends", |s| s["turns"][0]["outcome"] == json!("completed") && s["status"] == json!("ready"))
        .await;
    assert_eq!(answered["turns"][0]["id"], json!(turn));
    assert_eq!(answered["turns"][0]["trigger"], json!("user_message"));
    let readonly = stage.desk.addrs(Plane::Readonly)[0];
    let blocks = http_get(readonly, &format!("/api/sessions/{id}/blocks")).await.json();
    let items = blocks["items"].as_array().expect("blocks");
    let kinds: Vec<(&Value, &Value)> = items.iter().map(|b| (&b["kind"], &b["origin_kind"])).collect();
    assert_eq!(
        kinds,
        [
            (&json!("context_injection"), &json!("engine")),
            (&json!("user_message"), &json!("human")),
            (&json!("assistant_message"), &Value::Null)
        ],
        "{blocks}"
    );
    assert_eq!(items[1]["content"], json!({ "text": "hello" }));
    assert_eq!(items[2]["content"], json!({ "text": "hi there" }));
    assert_eq!(blocks["has_more"], json!(false), "{blocks}");
    let after = items[2]["seq"].as_i64().expect("seq");
    let rest = http_get(readonly, &format!("/api/sessions/{id}/blocks?after_seq={after}")).await.json();
    assert_eq!((&rest["items"], &rest["has_more"]), (&json!([]), &json!(false)), "{rest}");
    let raw = http_get(readonly, &format!("/api/sessions/{id}/turns/{turn}/raw")).await.json();
    assert_eq!(raw["raw"], json!("hi there"), "{raw}");

    stage.fake.push_turn(FakeTurn::until_cancelled(Vec::new()));
    let (status, sent) = stage.post(&format!("/api/sessions/{id}/messages"), json!({ "text": "keep going" })).await;
    assert_eq!(status, 200, "{sent}");
    let long = sent["turn_id"].as_str().expect("turn id").to_string();
    stage.wait_inputs(2).await;
    stage.fake.push_turn(answer("got it"));
    let (status, queued) = stage.post(&format!("/api/sessions/{id}/messages"), json!({ "text": "again" })).await;
    assert_eq!(status, 200, "{queued}");
    assert_eq!(queued["turn_id"], Value::Null, "a message sent mid-turn waits in the inbox");
    let (status, cancelled) = stage.post(&format!("/api/sessions/{id}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{cancelled}");
    assert_eq!(cancelled["turn_id"], json!(long));
    let stopped = stage
        .session(&id, "the long turn is cancelled and the queued message runs", |s| {
            s["turns"][1]["outcome"] == json!("cancelled")
                && s["turns"][2]["outcome"] == json!("completed")
                && s["status"] == json!("ready")
        })
        .await;
    assert_eq!(stopped["turns"][2]["trigger"], json!("user_message"));
    assert_eq!(stopped["open_turn"], Value::Null);

    let (status, closed) = stage.post(&format!("/api/sessions/{id}/close"), json!({})).await;
    assert_eq!(status, 200, "{closed}");
    let released = stage.session(&id, "the session closes", |s| s["process_alive"] == json!(false)).await;
    assert_eq!(released["status"], json!("ready"), "a manual release keeps the status");
    stage.fake.push_turn(answer("welcome back"));
    let late = stage.send(&id, "late").await;
    assert_eq!(late["turn_id"], Value::Null, "the message waits for the cold start: {late}");
    let resumed = stage
        .session(&id, "the message cold-starts the session and runs", |s| {
            s["turns"][3]["outcome"] == json!("completed") && s["status"] == json!("ready")
        })
        .await;
    assert_eq!(resumed["process_alive"], json!(true));
    let requests = stage.fake.opened();
    assert_eq!(requests.len(), 2, "one open, one cold start");
    assert_eq!(requests[0].resume, None);
    assert_eq!(requests[1].resume, Some(format!("fake-{id}")), "the cold start resumes the harness session");

    let (status, listed) = stage.get("/api/sessions").await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1), "{listed}");
    assert_eq!(stage.fake.inputs().len(), 4, "nothing but the four messages ran a turn");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_1_user_session_refuses_forbidden_permissions() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e08-1-forbidden").await;
    let (status, refused) = stage.create(&["workspace_read", "goal_manage"]).await;
    assert_eq!((status, &refused["code"]), (403, &json!("PERMISSION_FORBIDDEN")), "{refused}");
    assert_eq!(refused["details"]["column"], json!("user"));
    assert_eq!(refused["details"]["permission"], json!("goal_manage"));
    let (status, listed) = stage.get("/api/sessions").await;
    assert_eq!((status, &listed["items"]), (200, &json!([])), "{listed}");
    assert!(stage.fake.opened().is_empty(), "a refused session never reaches a harness");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_inbox_merges_mid_turn_messages_and_logs_every_op() {
    let logs: LogCapture = capture();
    let instance = "dev-e08-5-inbox";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    let id = session_id(&stage.create(&["workspace_read"]).await);
    stage.session(&id, "the session opens", |s| s["status"] == json!("ready")).await;

    stage.fake.push_turn(FakeTurn::until_cancelled(Vec::new()));
    let first = stage.send(&id, "one").await;
    assert!(first["turn_id"].is_string(), "{first}");
    stage.wait_inputs(1).await;
    stage.fake.push_turn(answer("both"));
    for text in ["two", "three"] {
        let queued = stage.send(&id, text).await;
        assert_eq!(queued["turn_id"], Value::Null, "{text} waits for the running turn: {queued}");
    }
    let (status, cancelled) = stage.post(&format!("/api/sessions/{id}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{cancelled}");
    let merged = stage
        .session(&id, "the queued messages run as one turn", |s| {
            s["turns"][1]["outcome"] == json!("completed") && s["status"] == json!("ready")
        })
        .await;
    assert_eq!(merged["turns"][0]["outcome"], json!("cancelled"));
    assert_eq!(merged["turns"][1]["trigger"], json!("user_message"));
    let inputs = stage.fake.inputs();
    assert_eq!(inputs.len(), 2, "two queued messages make one turn");
    assert!(inputs[1].human);
    assert_eq!(
        inputs[1].blocks,
        [
            InputBlock::Text { text: "two".to_string() },
            InputBlock::Text { text: "three".to_string() },
        ],
        "each human message reaches the harness as its own block, verbatim"
    );
    let blocks = http_get(stage.desk.addrs(Plane::Readonly)[0], &format!("/api/sessions/{id}/blocks")).await.json();
    let humans: Vec<(&Value, &Value)> = blocks["items"]
        .as_array()
        .expect("blocks")
        .iter()
        .filter(|b| b["kind"] == json!("user_message"))
        .map(|b| (&b["origin_kind"], &b["content"]["text"]))
        .collect();
    let human = json!("human");
    assert_eq!(
        humans,
        [(&human, &json!("one")), (&human, &json!("two")), (&human, &json!("three"))],
        "{blocks}"
    );

    stage.fake.push_turn(FakeTurn::until_cancelled(Vec::new()));
    stage.send(&id, "four").await;
    stage.wait_inputs(3).await;
    let queued = stage.send(&id, "five").await;
    assert_eq!(queued["turn_id"], Value::Null, "{queued}");
    stage.fake.push_turn(answer("five"));
    let (status, cancelled) = stage.post(&format!("/api/sessions/{id}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{cancelled}");
    stage
        .session(&id, "the queued message runs after the cancel", |s| {
            s["turns"][3]["outcome"] == json!("completed") && s["status"] == json!("ready")
        })
        .await;
    stage.close().await;

    let records = logs.named(instance, "session.inbox");
    for record in &records {
        assert_event_contract(record, "session.inbox");
    }
    let seen: Vec<(&Value, &Value)> = records
        .iter()
        .filter(|record| record["session_id"] == json!(id))
        .map(|record| (&record["op"], &record["count"]))
        .collect();
    let (enqueue, deliver) = (json!("enqueue"), json!("deliver"));
    let (one, two) = (json!(1), json!(2));
    assert_eq!(
        seen,
        [
            (&enqueue, &one),
            (&deliver, &one),
            (&enqueue, &one),
            (&enqueue, &one),
            (&deliver, &two),
            (&enqueue, &one),
            (&deliver, &one),
            (&enqueue, &one),
            (&deliver, &one),
        ]
    );
}

fn event<'a>(records: &'a [Map<String, Value>], name: &str, field: &str, value: &Value) -> &'a Map<String, Value> {
    records
        .iter()
        .find(|record| record.get(field) == Some(value))
        .unwrap_or_else(|| panic!("no {name} with {field} = {value}: {records:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_user_session_events_are_logged() {
    let logs: LogCapture = capture();
    let instance = "dev-x2-session-events";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    let (status, refused) = stage.create(&["spec_write", "module_dispatch"]).await;
    assert_eq!(status, 403, "{refused}");
    let id = session_id(&stage.create(&["workspace_read"]).await);
    stage.session(&id, "the session opens", |s| s["status"] == json!("ready")).await;
    stage.fake.push_turn(answer("ok"));
    let (status, sent) = stage.post(&format!("/api/sessions/{id}/messages"), json!({ "text": "hello" })).await;
    assert_eq!(status, 200, "{sent}");
    stage.session(&id, "the turn ends", |s| s["turns"][0]["outcome"] == json!("completed")).await;
    stage.fake.fail_next_close(vec![4242]);
    let (status, closed) = stage.post(&format!("/api/sessions/{id}/close"), json!({})).await;
    assert_eq!(status, 200, "{closed}");
    stage.session(&id, "the close fails", |s| s["close_failed"] == json!(true)).await;
    stage.close().await;
    let id = json!(id);

    let record = event(&logs.named(instance, "session.created"), "session.created", "session_id", &id).clone();
    assert_event_contract(&record, "session.created");
    assert_eq!(record["owner"], json!("user"));
    assert_eq!(record["schedulable"], json!(false));
    assert_eq!(record["role_class"], json!("null"));

    let rejected = logs.named(instance, "session.rejected");
    let record = rejected.first().unwrap_or_else(|| panic!("the forbidden session is logged"));
    assert_event_contract(record, "session.rejected");
    assert_eq!(record["code"], json!("PERMISSION_FORBIDDEN"));
    assert_eq!(record["permission"], json!("\"module_dispatch\""));

    let states = logs.named(instance, "session.state");
    let record = states
        .iter()
        .find(|r| r["session_id"] == id && r["field"] == json!("status") && r["to"] == json!("ready"))
        .unwrap_or_else(|| panic!("the session becomes ready: {states:?}"));
    assert_event_contract(record, "session.state");

    let record = event(&logs.named(instance, "session.turn_ended"), "session.turn_ended", "session_id", &id).clone();
    assert_event_contract(&record, "session.turn_ended");
    assert_eq!(record["stop"], json!("end_turn"));

    let failed = logs.named(instance, "session.close_failed");
    let record = event(&failed, "session.close_failed", "session_id", &id);
    assert_event_contract(record, "session.close_failed");
    assert_eq!(record["surviving_pids"], json!("[4242]"));
}
