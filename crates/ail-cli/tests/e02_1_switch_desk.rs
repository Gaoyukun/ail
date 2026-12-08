mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ail_desk::{ChangeKind, DeskHandle, Push, PushSubscription, Received};
use ail_proto::fam::version::{Phase, Switch, SwitchOutcome, SwitchPhase, SwitchResult};
use ail_proto::{ErrBody, Inbound, Link, Msg, post_json};
use ail_testkit::{LogCapture, Scratch, capture, http_get, http_send, temp_dir};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use support::mcp::{hello, link_hello};
use support::{WAIT, clients, control, issue_code, join, start_desk};

const CLIENT: &str = "c1";
const OLD: &str = "1.0.0";
const NEW: &str = "9.9.9";
const QUIET: Duration = Duration::from_millis(300);
const DEADLINE: Duration = Duration::from_secs(600);

struct Daemon {
    link: Link,
    received: mpsc::UnboundedReceiver<Msg>,
}

impl Daemon {
    fn send(&self, t: &str, body: Value) {
        let msg = Msg::new("version", t, body).unwrap_or_else(|e| panic!("build version.{t}: {e}"));
        self.link.send(msg).unwrap_or_else(|e| panic!("send version.{t}: {e}"));
    }

    fn phase(&self, switch_id: i64, phase: SwitchPhase) {
        let body = Phase {
            switch_id: switch_id.to_string(),
            phase,
            at: 1,
        };
        self.send("phase", serde_json::to_value(body).expect("phase JSON"));
    }

    fn result(&self, switch_id: i64, outcome: SwitchOutcome, version: &str, reason: Option<&str>) {
        let body = SwitchResult {
            switch_id: switch_id.to_string(),
            outcome,
            version: version.to_string(),
            reason: reason.map(str::to_string),
        };
        self.send("result", serde_json::to_value(body).expect("result JSON"));
    }

    async fn switch(&mut self) -> Switch {
        let msg = tokio::time::timeout(WAIT, self.received.recv())
            .await
            .expect("the desk sends version.switch in time")
            .expect("the daemon link is open");
        assert_eq!((msg.fam(), msg.t()), ("version", "switch"), "{msg:?}");
        msg.parse().expect("a version.switch body")
    }
}

struct Stage {
    _scratch: Scratch,
    root: PathBuf,
    instance: &'static str,
    desk: Option<DeskHandle>,
    state_dir: PathBuf,
    changes: PushSubscription,
}

impl Stage {
    async fn open(instance: &'static str) -> Stage {
        let scratch = temp_dir();
        let root = scratch.path().to_path_buf();
        let desk = start_desk(&root.join("desk"), instance).await;
        let code = issue_code(&desk).await;
        let state_dir = join(&desk, &code, CLIENT, &root, instance).await.expect("join the desk");
        let changes = desk.push_port().subscribe();
        Stage {
            _scratch: scratch,
            root,
            instance,
            desk: Some(desk),
            state_dir,
            changes,
        }
    }

    fn desk(&self) -> &DeskHandle {
        self.desk.as_ref().expect("the desk is running")
    }

    fn desk_dir(&self) -> PathBuf {
        self.root.join("desk")
    }

    async fn stop(&mut self) {
        let desk = self.desk.take().expect("the desk is running");
        desk.shutdown().await.expect("stop the desk");
    }

    async fn start(&mut self) {
        let desk = start_desk(&self.desk_dir(), self.instance).await;
        self.changes = desk.push_port().subscribe();
        self.desk = Some(desk);
    }

    async fn upload(&self, version: &str, seed: u8) -> String {
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i as u8) ^ seed).collect();
        let sha: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        let addr = control(self.desk());
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let path = format!("/api/artifacts?version={version}&os=linux&arch=x86_64");
        let headers = [("Content-Type", "application/octet-stream")];
        let response = http_send(tcp, &addr.to_string(), "POST", &path, &headers, &bytes).await;
        assert_eq!(response.status, 200, "{}", response.body);
        sha
    }

    async fn daemon(&self, binary: &str, switch_id: Option<i64>, refusal: Option<ErrBody>) -> Daemon {
        let mut hello = hello(CLIENT);
        hello.binary = binary.to_string();
        hello.switch_id = switch_id.map(|id| id.to_string());
        let link = link_hello(self.desk(), &self.state_dir, hello, self.instance).await;
        let (forward, received) = mpsc::unbounded_channel();
        let mut incoming = link.incoming();
        tokio::spawn(async move {
            while let Some(inbound) = incoming.next().await {
                let Inbound::Request(request) = inbound else {
                    continue;
                };
                let is_switch = (request.msg.fam(), request.msg.t()) == ("version", "switch");
                if forward.send(request.msg.clone()).is_err() {
                    return;
                }
                let replied = match (is_switch, &refusal) {
                    (true, None) => request.reply(Msg::ok("version").expect("version.ok")),
                    (true, Some(refusal)) => request.fail(refusal.clone()),
                    (false, _) => request.fail(ErrBody::new("NOT_IMPLEMENTED", "the fake daemon only answers version.switch")),
                };
                replied.expect("answer the desk");
            }
        });
        Daemon { link, received }
    }

    async fn post(&self, client: &str, body: Value) -> (u16, Value) {
        let addr = control(self.desk());
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let path = format!("/api/clients/{client}/switch-version");
        let response = post_json(tcp, &addr.to_string(), &path, &body).await.unwrap_or_else(|e| panic!("POST {path}: {e}"));
        (response.status, response.body)
    }

    async fn switch(&self, sha: &str) -> Value {
        let (status, body) = self.post(CLIENT, json!({ "sha256": sha })).await;
        assert_eq!(status, 200, "{body}");
        body
    }

    async fn listing(&self, client: &str, query: &str) -> (u16, Value) {
        let response = http_get(control(self.desk()), &format!("/api/clients/{client}/switches{query}")).await;
        (response.status, response.json())
    }

    async fn rows(&self) -> Vec<Value> {
        let (status, body) = self.listing(CLIENT, "").await;
        assert_eq!(status, 200, "{body}");
        body["items"].as_array().expect("items list").clone()
    }

    async fn row(&self, id: i64) -> Value {
        let rows = self.rows().await;
        rows.into_iter()
            .find(|row| row["id"] == json!(id))
            .unwrap_or_else(|| panic!("switch {id} is not listed"))
    }

    async fn wait_row(&self, id: i64, phase: &str) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let row = self.row(id).await;
            if row["phase"] == json!(phase) {
                return row;
            }
            assert!(Instant::now() < deadline, "switch {id} did not reach {phase} within {WAIT:?}: {row}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn client(&self) -> Value {
        clients(self.desk())
            .await
            .into_iter()
            .find(|item| item["name"] == json!(CLIENT))
            .expect("the client is listed")
    }

    async fn wait_state(&self, state: &str) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let client = self.client().await;
            if client["state"] == json!(state) {
                return client;
            }
            assert!(Instant::now() < deadline, "{CLIENT} not {state} within {WAIT:?}: {client}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn next_switches(&mut self, within: Duration) -> Option<()> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let next = match tokio::time::timeout_at(deadline, self.changes.next()).await {
                Err(_elapsed) => return None,
                Ok(next) => next,
            };
            match next.expect("the push port stays open") {
                Received::Push(Push::Changed {
                    kind: ChangeKind::Switches,
                    id: Some(id),
                }) => {
                    assert_eq!(id, CLIENT, "changed{{switches}} names the client");
                    return Some(());
                }
                Received::Missed(missed) => panic!("the test fell {missed} pushes behind"),
                Received::Push(_) => {}
            }
        }
    }

    async fn changed(&mut self) {
        assert!(
            self.next_switches(WAIT).await.is_some(),
            "no changed{{kind: switches, id: {CLIENT}}} within {WAIT:?}"
        );
    }

    async fn quiet(&mut self) {
        assert!(
            self.next_switches(QUIET).await.is_none(),
            "a changed{{kind: switches}} came although nothing changed"
        );
    }
}

fn id(row: &Value) -> i64 {
    row["id"].as_i64().unwrap_or_else(|| panic!("no id in {row}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_desk_switch_walks_preflight_draining_swapping_handshake_to_done() {
    let logs: LogCapture = capture();
    let mut stage = Stage::open("dev-e021-switch-walk").await;
    let sha = stage.upload(NEW, 1).await;
    let mut old = stage.daemon(OLD, None, None).await;
    stage.wait_state("online").await;

    let started = stage.switch(&sha).await;
    let switch_id = id(&started);
    assert_eq!(started["client"], json!(CLIENT), "{started}");
    assert_eq!(started["from_version"], json!(OLD), "{started}");
    assert_eq!(started["to_version"], json!(NEW), "{started}");
    assert_eq!(started["artifact_sha256"], json!(sha), "{started}");
    assert_eq!(started["phase"], json!("preflight"), "{started}");
    assert_eq!(started["error"], Value::Null, "{started}");
    assert_eq!(started["ended_at"], Value::Null, "{started}");
    assert!(started["started_at"].as_i64().is_some_and(|at| at > 0), "{started}");
    let sent = old.switch().await;
    assert_eq!(sent.switch_id, switch_id.to_string());
    assert_eq!(sent.version, NEW);
    assert_eq!(sent.sha256, sha);
    assert_eq!(stage.client().await["state"], json!("switching"));
    stage.changed().await;

    old.phase(switch_id, SwitchPhase::Preflight);
    old.phase(switch_id, SwitchPhase::Draining);
    stage.wait_row(switch_id, "draining").await;
    stage.changed().await;

    old.link.close("the old version exits to be swapped").await;
    stage.wait_row(switch_id, "swapping").await;
    stage.changed().await;
    assert_eq!(stage.client().await["state"], json!("switching"));

    let new = stage.daemon(NEW, Some(switch_id), None).await;
    stage.wait_row(switch_id, "handshake").await;
    stage.changed().await;
    assert_eq!(stage.client().await["state"], json!("switching"), "the switch is still open after the handshake");

    new.result(switch_id, SwitchOutcome::Switched, NEW, None);
    let done = stage.wait_row(switch_id, "done").await;
    stage.changed().await;
    assert_eq!(done["error"], Value::Null, "{done}");
    assert!(done["ended_at"].as_i64().is_some_and(|at| at >= started["started_at"].as_i64().unwrap()), "{done}");
    let client = stage.wait_state("online").await;
    assert_eq!(client["version"], json!(NEW), "{client}");

    new.result(switch_id, SwitchOutcome::Switched, NEW, None);
    logs.wait_for(stage.instance, "clients.switch_already_ended", WAIT);
    assert_eq!(stage.row(switch_id).await, done, "a repeated result changes nothing");
    stage.quiet().await;
    assert_eq!(stage.client().await["state"], json!("online"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_desk_daemon_err_is_422_with_its_code_and_the_switch_fails() {
    let mut stage = Stage::open("dev-e021-switch-refused").await;
    let sha = stage.upload(NEW, 2).await;
    let refusal = ErrBody::new("SWITCH_NOT_SUPERVISED", "this daemon was not started by the launcher");
    let mut daemon = stage.daemon(OLD, None, Some(refusal)).await;
    stage.wait_state("online").await;

    let (status, body) = stage.post(CLIENT, json!({ "sha256": sha })).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], json!("SWITCH_NOT_SUPERVISED"), "{body}");
    assert_eq!(body["message"], json!("this daemon was not started by the launcher"), "{body}");
    let sent = daemon.switch().await;

    let rows = stage.rows().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(row["id"], json!(sent.switch_id.parse::<i64>().expect("a numeric switch id")), "{row}");
    assert_eq!(row["phase"], json!("failed"), "{row}");
    assert_eq!(row["error"], json!("SWITCH_NOT_SUPERVISED: this daemon was not started by the launcher"), "{row}");
    assert!(row["ended_at"].as_i64().is_some(), "{row}");
    assert_eq!(stage.client().await["state"], json!("online"), "the client state is restored");
    stage.changed().await;
    stage.changed().await;
    stage.quiet().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_desk_rolled_back_switch_is_rolled_back_and_a_preflight_failure_is_failed() {
    let mut stage = Stage::open("dev-e021-switch-rollback").await;
    let sha = stage.upload(NEW, 3).await;
    let mut daemon = stage.daemon(OLD, None, None).await;
    stage.wait_state("online").await;

    let first = id(&stage.switch(&sha).await);
    daemon.switch().await;
    stage.changed().await;
    daemon.phase(first, SwitchPhase::Draining);
    stage.wait_row(first, "draining").await;
    stage.changed().await;
    daemon.result(first, SwitchOutcome::RolledBack, OLD, Some("handshake_timeout"));
    let rolled_back = stage.wait_row(first, "rolled_back").await;
    stage.changed().await;
    assert_eq!(rolled_back["error"], json!("handshake_timeout"), "{rolled_back}");
    assert!(rolled_back["ended_at"].as_i64().is_some(), "{rolled_back}");
    stage.wait_state("online").await;

    let second = id(&stage.switch(&sha).await);
    assert!(second > first, "{second} after {first}");
    daemon.switch().await;
    stage.changed().await;
    let reason = format!("sha256_mismatch {}", "é".repeat(3000));
    daemon.result(second, SwitchOutcome::RolledBack, OLD, Some(&reason));
    let failed = stage.wait_row(second, "failed").await;
    stage.changed().await;
    let error = failed["error"].as_str().unwrap_or_else(|| panic!("error text in {failed}"));
    assert!(error.len() <= 4096, "{} bytes stored", error.len());
    assert!(error.starts_with("sha256_mismatch é"), "{error}");
    assert!(error.ends_with(" more bytes]"), "{error}");
    stage.wait_state("online").await;

    let phases: Vec<Value> = stage.rows().await.iter().map(|row| row["phase"].clone()).collect();
    assert_eq!(phases, vec![json!("failed"), json!("rolled_back")], "newest first");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_desk_refuses_an_open_switch_an_offline_or_unknown_client_and_an_unknown_artifact() {
    let mut stage = Stage::open("dev-e021-switch-refusals").await;
    let sha = stage.upload(NEW, 4).await;
    let unknown_sha = "0".repeat(64);

    let (status, body) = stage.post(CLIENT, json!({ "sha256": sha })).await;
    assert_eq!((status, body["code"].clone()), (409, json!("CLIENT_OFFLINE")), "{body}");

    let mut daemon = stage.daemon(OLD, None, None).await;
    stage.wait_state("online").await;
    let (status, body) = stage.post("ghost", json!({ "sha256": sha })).await;
    assert_eq!((status, body["code"].clone()), (404, json!("CLIENT_UNKNOWN")), "{body}");
    let (status, body) = stage.post(CLIENT, json!({ "sha256": unknown_sha })).await;
    assert_eq!((status, body["code"].clone()), (404, json!("NOT_FOUND")), "{body}");
    let (status, body) = stage.post(CLIENT, json!({ "sha256": "not-a-sha" })).await;
    assert_eq!((status, body["code"].clone()), (400, json!("INVALID_ARGUMENT")), "{body}");
    let (status, body) = stage.post(CLIENT, json!({ "artifact": sha })).await;
    assert_eq!((status, body["code"].clone()), (400, json!("INVALID_ARGUMENT")), "{body}");
    assert!(stage.rows().await.is_empty(), "refused requests leave no switch");
    stage.quiet().await;

    let open = id(&stage.switch(&sha).await);
    daemon.switch().await;
    stage.changed().await;
    let (status, body) = stage.post(CLIENT, json!({ "sha256": sha })).await;
    assert_eq!((status, body["code"].clone()), (409, json!("CONSTRAINT")), "{body}");
    assert!(body["message"].as_str().is_some_and(|text| text.contains("version_switches_single_open")), "{body}");
    let rows = stage.rows().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["id"], json!(open));
    assert_eq!(rows[0]["phase"], json!("preflight"));
    stage.quiet().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_desk_switches_page_newest_first() {
    let stage = Stage::open("dev-e021-switch-pages").await;
    let sha = stage.upload(NEW, 5).await;
    let refusal = ErrBody::new("SWITCH_NOT_SUPERVISED", "foreground daemon");
    let _daemon = stage.daemon(OLD, None, Some(refusal)).await;
    stage.wait_state("online").await;
    for _ in 0..5 {
        let (status, body) = stage.post(CLIENT, json!({ "sha256": sha })).await;
        assert_eq!(status, 422, "{body}");
    }
    let ids = |body: &Value| -> Vec<i64> {
        body["items"].as_array().expect("items list").iter().map(id).collect()
    };
    let (status, all) = stage.listing(CLIENT, "").await;
    assert_eq!(status, 200, "{all}");
    let all = ids(&all);
    assert_eq!(all.len(), 5, "{all:?}");
    assert!(all.windows(2).all(|pair| pair[0] > pair[1]), "newest first: {all:?}");

    let (_, first) = stage.listing(CLIENT, "?limit=2").await;
    assert_eq!((ids(&first), &first["has_more"]), (all[..2].to_vec(), &json!(true)));
    let (_, second) = stage.listing(CLIENT, &format!("?limit=2&before={}", all[1])).await;
    assert_eq!((ids(&second), &second["has_more"]), (all[2..4].to_vec(), &json!(true)));
    let (_, last) = stage.listing(CLIENT, &format!("?limit=2&before={}", all[3])).await;
    assert_eq!((ids(&last), &last["has_more"]), (all[4..].to_vec(), &json!(false)));
    let (status, body) = stage.listing(CLIENT, "?before_seq=1").await;
    assert_eq!((status, body["code"].clone()), (400, json!("INVALID_ARGUMENT")), "{body}");

    let (status, body) = stage.listing(CLIENT, "?limit=201").await;
    assert_eq!((status, body["code"].clone()), (400, json!("PAGE_LIMIT_EXCEEDED")), "{body}");
    let (status, body) = stage.listing(CLIENT, "?limit=0").await;
    assert_eq!((status, body["code"].clone()), (400, json!("INVALID_ARGUMENT")), "{body}");
    let (status, body) = stage.listing(CLIENT, "?after=1").await;
    assert_eq!((status, body["code"].clone()), (400, json!("INVALID_ARGUMENT")), "{body}");
    let (status, body) = stage.listing("ghost", "").await;
    assert_eq!((status, body["code"].clone()), (404, json!("CLIENT_UNKNOWN")), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_desk_switch_without_a_result_fails_at_its_deadline_even_across_a_restart() {
    let mut stage = Stage::open("dev-e021-switch-deadline").await;
    let sha = stage.upload(NEW, 6).await;
    let mut daemon = stage.daemon(OLD, None, None).await;
    stage.wait_state("online").await;
    let switch_id = id(&stage.switch(&sha).await);
    daemon.switch().await;

    stage.stop().await;
    let db = rusqlite::Connection::open(stage.desk_dir().join("desk.db")).expect("open desk.db");
    let (phase, state): (String, String) = db
        .query_row(
            "SELECT s.phase, c.state FROM version_switches s JOIN clients c ON c.name = s.client WHERE s.id = ?1",
            [switch_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read the open switch");
    assert_eq!((phase.as_str(), state.as_str()), ("preflight", "switching"), "stopping the desk is not a swap");
    let late = i64::try_from(DEADLINE.as_millis()).expect("ms") + 60_000;
    db.execute("UPDATE version_switches SET started_at = started_at - ?2 WHERE id = ?1", [switch_id, late])
        .expect("move the start past the deadline");
    drop(db);

    stage.start().await;
    let failed = stage.wait_row(switch_id, "failed").await;
    assert_eq!(failed["error"], json!("no version.result within 600 s of the start"), "{failed}");
    stage.wait_state("offline").await;

    let mut daemon = stage.daemon(OLD, None, None).await;
    stage.wait_state("online").await;
    let next = id(&stage.switch(&sha).await);
    assert!(next > switch_id, "the deadline frees the client for a new switch");
    daemon.switch().await;
}
