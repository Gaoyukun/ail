mod support;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::iter;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ail_daemon::DAEMON_RESTARTED;
use ail_engine::zones::clients::{ClientsCommand, ClientsReply, SwitchEnding};
use ail_engine::zones::sessions::{NewSession, Owner, SessionsCommand, SessionsReply, Settings};
use ail_engine::{Actor, Command, Reply};
use ail_proto::post_json;
use ail_testkit::{
    FakeAil, LogCapture, assert_event_contract, capture, commit_files, http_get, http_put, init_repo, temp_dir,
};
use serde_json::{Value, json};
use tokio::net::TcpStream;

use support::switching::{
    CLIENT, SWITCH_WAIT, Stage, VERSION, daemon_events, fake_program, make_executable, patched_build, wait_row,
};
use support::world::{CHAT_HARNESS, World, mock_agent};
use support::{WAIT, control};

const WIRE_LOG: &str = "mock-agent.wire.jsonl";
const HOME_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
const SWITCH_DEADLINE: Duration = Duration::from_secs(600);
const QUIET: Duration = Duration::from_millis(500);
const LONG_JOB: &str = if cfg!(windows) { "Start-Sleep -Seconds 600" } else { "sleep 600" };
const DESK_RESTARTED: &str = "DESK_RESTARTED";

fn hold(marker: &str) -> Value {
    json!([{ "agent_message_chunk": marker }, { "on_cancel": { "end": "cancelled" } }])
}

fn reply(marker: &str) -> Value {
    json!([{ "agent_message_chunk": marker }, { "end": "end_turn" }])
}

fn start_job() -> Value {
    json!([
        { "mcp_call": { "name": "run", "arguments": { "command": LONG_JOB, "wait_s": 0 } } },
        { "end": "end_turn" }
    ])
}

fn mock_harness(root: &Path, agents: &Path) -> Vec<(&'static str, OsString)> {
    let bin = agents.join("bin");
    let home = root.join("home");
    for dir in [&bin, &home] {
        fs::create_dir_all(dir).unwrap_or_else(|e| panic!("create {}: {e}", dir.display()));
    }
    let scenario = agents.join("mock-agent.json");
    let body = json!({
        "wire_log": agents.join(WIRE_LOG),
        "prompt_steps": true,
        "config_options": [
            {"id": "mode", "category": "mode", "values": ["bypassPermissions", "default"]},
            {"id": "model", "category": "model", "values": ["m1", "m2"]},
            {"id": "effort", "category": "thought_level", "values": ["low", "high"]}
        ]
    });
    fs::write(&scenario, body.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", scenario.display()));
    let agent = mock_agent();
    let (shim, text) = if cfg!(windows) {
        (
            bin.join("npx.cmd"),
            format!(
                "@echo off\r\nif \"%~1\"==\"--version\" (\r\n  echo 10.9.0\r\n  exit /b 0\r\n)\r\n\"{}\" %*\r\n",
                agent.display()
            ),
        )
    } else {
        (
            bin.join("npx"),
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 10.9.0; exit 0; fi\nexec '{}' \"$@\"\n",
                agent.display()
            ),
        )
    };
    fs::write(&shim, text).unwrap_or_else(|e| panic!("write {}: {e}", shim.display()));
    make_executable(&shim);
    let inherited = env::var_os("PATH").unwrap_or_default();
    let path = env::join_paths(iter::once(bin).chain(env::split_paths(&inherited))).expect("join PATH");
    vec![("PATH", path), ("MOCK_ACP_SCENARIO", scenario.into_os_string()), (HOME_VAR, home.into_os_string())]
}

fn prompts(agents: &Path, marker: &str) -> Vec<String> {
    let log = agents.join(WIRE_LOG);
    fs::read_to_string(&log)
        .unwrap_or_else(|e| panic!("read {}: {e}", log.display()))
        .lines()
        .filter(|line| line.contains("\"session/prompt\"") && line.contains(marker))
        .map(str::to_string)
        .collect()
}

async fn prompted(agents: &Path, marker: &str, count: usize) -> Vec<String> {
    let deadline = Instant::now() + WAIT;
    while prompts(agents, marker).len() < count {
        assert!(Instant::now() < deadline, "the agent got no prompt {count} with {marker} within {WAIT:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let seen = prompts(agents, marker);
    assert_eq!(seen.len(), count, "{marker}: {seen:#?}");
    seen
}

fn turns(detail: &Value) -> &Vec<Value> {
    detail["turns"].as_array().unwrap_or_else(|| panic!("no turns in {detail}"))
}

fn turn<'a>(detail: &'a Value, id: &str) -> &'a Value {
    turns(detail)
        .iter()
        .find(|turn| turn["id"] == json!(id))
        .unwrap_or_else(|| panic!("no turn {id} in {detail}"))
}

fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock is after 1970");
    i64::try_from(since.as_millis()).expect("ms fit in i64")
}

async fn draining_after(logs: &LogCapture, instance: &str, id: i64, since: Instant) -> Duration {
    let deadline = Instant::now() + SWITCH_WAIT;
    loop {
        let draining = logs
            .named(instance, "clients.switch_changed")
            .iter()
            .any(|record| record.get("switch_id") == Some(&json!(id)) && record.get("phase") == Some(&json!("draining")));
        if draining {
            return since.elapsed();
        }
        assert!(Instant::now() < deadline, "switch {id} logged no draining within {SWITCH_WAIT:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn resumed_sessions(logs: &LogCapture, instance: &str, id: i64) -> Vec<String> {
    let records = logs.named(instance, "switch.resumed_sessions");
    let record = records
        .iter()
        .find(|record| record.get("switch_id") == Some(&json!(id)))
        .unwrap_or_else(|| panic!("no switch.resumed_sessions for {id}: {records:?}"));
    assert_event_contract(record, "switch.resumed_sessions");
    assert_eq!(record["client"], json!(CLIENT), "{record:?}");
    let mut resumed: Vec<String> =
        serde_json::from_str(record["sessions"].as_str().expect("sessions text")).expect("sessions JSON");
    resumed.sort();
    resumed
}

struct Api(SocketAddr);

impl Api {
    async fn get(&self, path: &str) -> (u16, Value) {
        let response = http_get(self.0, path).await;
        (response.status, response.json())
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let tcp = TcpStream::connect(self.0)
            .await
            .unwrap_or_else(|e| panic!("connect control {}: {e}", self.0));
        let response = post_json(tcp, &self.0.to_string(), path, &body)
            .await
            .unwrap_or_else(|e| panic!("POST {path}: {e}"));
        assert_eq!(response.status, 200, "POST {path}: {}", response.body);
        response.body
    }

    async fn wait_get(&self, path: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let (status, body) = self.get(path).await;
            if status == 200 && done(&body) {
                return body;
            }
            assert!(Instant::now() < deadline, "{what}: GET {path} answered {status} {body}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn session(&self, id: &str) -> Value {
        let (status, body) = self.get(&format!("/api/sessions/{id}")).await;
        assert_eq!(status, 200, "{body}");
        body
    }

    async fn ready(&self, id: &str) {
        self.wait_get(&format!("/api/sessions/{id}"), "the session opens", |body| body["status"] == json!("ready"))
            .await;
    }

    async fn configure(&self, root: &Path) {
        let bindings = json!({ "items": [{ "scope": "tier", "key": "default", "harness": CHAT_HARNESS }] });
        let bound = http_put(self.0, "/api/cfg/harness-bindings", &bindings).await;
        assert_eq!(bound.status, 200, "{}", bound.json());
        let main = root.join(format!("projects-{CLIENT}")).join("main");
        init_repo(&main);
        commit_files(&main, &[(".ail/main.yaml", "version: 1\nprojects:\n  - {name: main, kind: main}\n")], "main config");
        let registered = http_put(self.0, "/api/main-repo", &json!({ "client": CLIENT, "name": "main" })).await;
        assert_eq!(registered.status, 200, "{}", registered.json());
        let main_repo = self
            .wait_get("/api/main-repo", "the main client pushes its configuration", |body| {
                !(body["snapshot"].is_null() && body["rejected"].is_null())
            })
            .await;
        assert!(main_repo["rejected"].is_null(), "the configuration is accepted: {main_repo}");
    }

    async fn chat(&self) -> String {
        let created = self
            .post(
                "/api/sessions",
                json!({ "client": CLIENT, "harness": CHAT_HARNESS, "permissions": ["workspace_read", "workspace_write"] }),
            )
            .await;
        let id = created["session_id"].as_str().expect("session id").to_string();
        self.ready(&id).await;
        id
    }

    async fn taken_over_router(&self, stage: &Stage) -> String {
        let reply = stage
            .desk
            .apply(
                Actor::Engine,
                Command::Sessions(SessionsCommand::Create(NewSession {
                    owner: Owner::Server,
                    role: "official/router".to_string(),
                    permissions: ["goal_manage", "workflow_dispatch", "workflow_control"].map(str::to_string).to_vec(),
                    harness: CHAT_HARNESS.to_string(),
                    settings: Settings::default(),
                    client: CLIENT.to_string(),
                    project: None,
                    cwd: None,
                    machines: None,
                })),
            )
            .await
            .unwrap_or_else(|e| panic!("open the Router session: {e}"));
        let Reply::Sessions(SessionsReply::Applied { session_id, .. }) = reply else {
            panic!("not a session reply: {reply:?}");
        };
        self.ready(&session_id).await;
        self.post(&format!("/api/sessions/{session_id}/takeover"), json!({})).await;
        assert_eq!(self.session(&session_id).await["schedulable"], json!(false));
        session_id
    }

    async fn send(&self, session: &str, text: String) -> Value {
        self.post(&format!("/api/sessions/{session}/messages"), json!({ "text": text })).await
    }

    async fn say(&self, session: &str, steps: Value) -> String {
        let sent = self.send(session, steps.to_string()).await;
        sent["turn_id"].as_str().unwrap_or_else(|| panic!("no turn started: {sent}")).to_string()
    }

    async fn ended(&self, session: &str, turn_id: &str) -> Value {
        let detail = self
            .wait_get(&format!("/api/sessions/{session}"), &format!("turn {turn_id} ends"), |body| {
                body["status"] == json!("ready")
                    && turns(body).iter().any(|t| t["id"] == json!(turn_id) && !t["outcome"].is_null())
            })
            .await;
        turn(&detail, turn_id).clone()
    }

    async fn job(&self, session: &str, state: &str) -> Value {
        let listed = self
            .wait_get(&format!("/api/jobs?session_id={session}"), &format!("the job of {session} is {state}"), |body| {
                body["items"].as_array().is_some_and(|items| items.len() == 1 && items[0]["state"] == json!(state))
            })
            .await;
        listed["items"][0].clone()
    }

    async fn rerun(&self, session: &str, cut: &str) -> String {
        let detail = self
            .wait_get(&format!("/api/sessions/{session}"), "the interrupted turn runs again", |body| {
                body["open_turn"].is_string() && body["open_turn"] != json!(cut)
            })
            .await;
        assert_eq!(turn(&detail, cut)["outcome"], json!("interrupted_restart"), "{detail}");
        detail["open_turn"].as_str().expect("the resumed turn").to_string()
    }

    async fn cancel(&self, session: &str, turn_id: &str) -> Value {
        self.post(&format!("/api/sessions/{session}/cancel"), json!({})).await;
        let ended = self.ended(session, turn_id).await;
        assert_eq!(ended["outcome"], json!("cancelled"), "{ended}");
        self.session(session).await
    }
}

async fn switch_mid_turn(instance: &'static str, rolled_back: bool) {
    let logs = capture();
    let stage = Stage::open(instance).await;
    let agents = stage.root.join("agents");
    let launcher = stage.launch_with(&mock_harness(&stage.root, &agents));
    launcher.daemon(0).await;
    stage.wait_online(VERSION).await;
    let api = Api(control(&stage.desk));
    api.configure(&stage.root).await;

    let busy = api.chat().await;
    let held = api.taken_over_router(&stage).await;
    let idle = api.chat().await;
    let quiet = api.chat().await;
    let first = api.say(&idle, reply("idle-first")).await;
    assert_eq!(api.ended(&idle, &first).await["outcome"], json!("completed"));
    let launched = api.say(&busy, start_job()).await;
    assert_eq!(api.ended(&busy, &launched).await["outcome"], json!("completed"));
    let job_id = api.job(&busy, "running").await["id"].as_str().expect("job id").to_string();
    let cut = api.say(&busy, hold("busy-turn")).await;
    let cut_held = api.say(&held, hold("held-turn")).await;
    prompted(&agents, "busy-turn", 1).await;
    prompted(&agents, "held-turn", 1).await;

    let (program, to_version, phase, back_on) = if rolled_back {
        let fake = FakeAil::Crash;
        (fake_program(fake), fake.version().to_string(), "rolled_back", VERSION.to_string())
    } else {
        let (patched, version) = patched_build(&stage.root);
        (patched, version.clone(), "done", version)
    };
    let sha = stage.upload(&program, &to_version).await;
    let posted = Instant::now();
    let id = stage.switch(&sha).await;
    let late = api.send(&idle, reply("idle-late").to_string()).await;
    assert_eq!(late["turn_id"], Value::Null, "the idle chat starts no turn during the switch: {late}");
    let extra = api.send(&busy, "busy-extra".to_string()).await;
    assert_eq!(extra["turn_id"], Value::Null, "{extra}");
    let preflight = draining_after(&logs, instance, id, posted).await;

    let row = stage.wait_row(id, phase, &launcher).await;
    let ended_at = row["ended_at"].as_i64().unwrap_or_else(|| panic!("no ended_at in {row}"));
    let started_at = row["started_at"].as_i64().unwrap_or_else(|| panic!("no started_at in {row}"));
    eprintln!(
        "{instance}: switch {id} held inputs {} ms in preflight (POST to draining), {} ms in all (started_at to ended_at)",
        preflight.as_millis(),
        ended_at - started_at
    );
    stage.wait_online(&back_on).await;

    let job = api.job(&busy, "lost").await;
    assert!(
        job["ended_at"].as_i64().is_some_and(|at| at <= ended_at),
        "the drain stops the job before the switch ends: {job} {row}"
    );
    let again = api.rerun(&busy, &cut).await;
    let resent = prompted(&agents, "busy-turn", 2).await;
    assert!(
        resent[1].contains("busy-extra")
            && resent[1].contains(DAEMON_RESTARTED)
            && resent[1].contains(&cut)
            && resent[1].contains(&job_id),
        "the original input, the restart hint about {cut}, the message sent during the switch and the end of job \
         {job_id}: {}",
        resent[1]
    );
    let detail = api.cancel(&busy, &again).await;
    assert_eq!(turns(&detail).len(), 3, "the user chat resumes that one turn only: {detail}");
    assert_eq!(turn(&detail, &again)["trigger"], json!("user_message"), "{detail}");
    assert!(turn(&detail, &again)["started_at"].as_i64() >= Some(ended_at), "{detail} {row}");

    let again_held = api.rerun(&held, &cut_held).await;
    let resent = prompted(&agents, "held-turn", 2).await;
    assert!(resent[1].contains(DAEMON_RESTARTED) && resent[1].contains(&cut_held), "{}", resent[1]);
    let detail = api.cancel(&held, &again_held).await;
    assert_eq!(turns(&detail).len(), 2, "the held Router resumes that one turn only: {detail}");
    assert_eq!(detail["schedulable"], json!(false), "{detail}");

    let detail = api
        .wait_get(&format!("/api/sessions/{idle}"), "the message sent during the switch is delivered", |body| {
            body["status"] == json!("ready") && turns(body).len() == 2 && turns(body)[1]["outcome"] == json!("completed")
        })
        .await;
    assert!(turns(&detail)[1]["started_at"].as_i64() >= Some(ended_at), "{detail} {row}");
    let delivered = prompted(&agents, "idle-late", 1).await;
    assert!(!delivered[0].contains(DAEMON_RESTARTED), "an idle chat gets no resume: {}", delivered[0]);

    let detail = api.session(&quiet).await;
    assert_eq!(
        (&detail["status"], &detail["process_alive"], &detail["open_turn"], turns(&detail).len()),
        (&json!("ready"), &json!(false), &Value::Null, 0),
        "an idle chat without input stays put: {detail}"
    );

    let draining = daemon_events(&stage.state_dir, "switch.draining");
    let draining = draining
        .iter()
        .find(|record| record["switch_id"] == json!(id.to_string()))
        .unwrap_or_else(|| panic!("no switch.draining for {id}: {draining:?}"));
    let mut terminated: Vec<String> =
        serde_json::from_str(draining["terminated_sessions"].as_str().expect("terminated_sessions text")).expect("JSON");
    terminated.sort();
    let mut all = vec![busy.clone(), held.clone(), idle.clone(), quiet.clone()];
    all.sort();
    assert_eq!(terminated, all, "{draining:?}");
    let jobs: Vec<String> =
        serde_json::from_str(draining["terminated_jobs"].as_str().expect("terminated_jobs text")).expect("JSON");
    assert_eq!(jobs, [job_id], "{draining:?}");

    let mut expected = vec![busy, held];
    expected.sort();
    assert_eq!(resumed_sessions(&logs, instance, id), expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_3_switch_without_a_result_delivers_the_held_inputs_when_its_deadline_ends_it() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e023-deadline";
    let agents = root.path().join(format!("agents-{CLIENT}"));
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    let busy = world.chat(CLIENT, &["workspace_read"]).await;
    let idle = world.chat(CLIENT, &["workspace_read"]).await;
    let first = world.say(&idle, reply("deadline-first")).await;
    assert_eq!(world.turn_ended(&idle, &first).await["outcome"], json!("completed"));
    let cut = world.say(&busy, hold("deadline-cut")).await;
    prompted(&agents, "deadline-cut", 1).await;

    let late = i64::try_from(SWITCH_DEADLINE.as_millis()).expect("ms") + 60_000;
    let db = world.desk_db();
    db.execute(
        "INSERT INTO version_switches (client, from_version, to_version, artifact_sha256, phase, started_at) \
         VALUES (?1, ?2, 'next', 'ab12', 'preflight', ?3)",
        rusqlite::params![CLIENT, VERSION, now_ms() - late],
    )
    .expect("write a switch row that never gets a result");
    let id = db.last_insert_rowid();
    db.execute("UPDATE clients SET state = 'switching' WHERE name = ?1", [CLIENT])
        .expect("mark the client switching");
    drop(db);

    let (status, sent) = world
        .post(&format!("/api/sessions/{idle}/messages"), json!({ "text": reply("deadline-late").to_string() }))
        .await;
    assert_eq!((status, &sent["turn_id"]), (200, &Value::Null), "the open switch holds the message: {sent}");
    tokio::time::sleep(QUIET).await;
    let (_, held) = world.get(&format!("/api/sessions/{idle}")).await;
    assert_eq!(
        (&held["open_turn"], turns(&held).len()),
        (&Value::Null, 1),
        "nothing runs while the switch is open: {held}"
    );
    assert!(prompts(&agents, "deadline-late").is_empty(), "the agent got the held message early");

    let world = world.restart_desk().await;
    let row = wait_row(world.control(), id, "failed", String::new).await;
    let error = format!("no version.result within {} s of the start", SWITCH_DEADLINE.as_secs());
    assert_eq!(row["error"], json!(error), "{row}");
    let ended_at = row["ended_at"].as_i64().unwrap_or_else(|| panic!("no ended_at in {row}"));
    let timed_out = logs.named(instance, "clients.switch_timed_out");
    assert!(timed_out.iter().any(|record| record.get("switch_id") == Some(&json!(id))), "{timed_out:?}");

    let again = world
        .wait_get(&format!("/api/sessions/{busy}"), "the cut turn runs again", |status, body| {
            status == 200 && body["open_turn"].is_string() && body["open_turn"] != json!(cut)
        })
        .await;
    assert_eq!(turn(&again, &cut)["outcome"], json!("interrupted_restart"), "{again}");
    let resumed = again["open_turn"].as_str().expect("the resumed turn").to_string();
    assert!(turn(&again, &resumed)["started_at"].as_i64() >= Some(ended_at), "{again} {row}");
    prompted(&agents, "deadline-cut", 2).await;

    let detail = world
        .wait_get(&format!("/api/sessions/{idle}"), "the held message is delivered", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && turns(body).len() == 2
                && turns(body)[1]["outcome"] == json!("completed")
        })
        .await;
    assert!(turns(&detail)[1]["started_at"].as_i64() >= Some(ended_at), "{detail} {row}");
    prompted(&agents, "deadline-late", 1).await;
    assert_eq!(resumed_sessions(&logs, instance, id), [busy.clone()]);

    let (status, stopped) = world.post(&format!("/api/sessions/{busy}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(world.turn_ended(&busy, &resumed).await["outcome"], json!("cancelled"));
    world.close().await;
}

async fn held_by_a_switch(root: &Path, instance: &str, started_at: i64) -> (World, String, String, String, i64) {
    let agents = root.join(format!("agents-{CLIENT}"));
    let world = World::open(root, instance, &[CLIENT]).await;
    let busy = world.chat(CLIENT, &["workspace_read"]).await;
    let idle = world.chat(CLIENT, &["workspace_read"]).await;
    let first = world.say(&idle, reply("held-first")).await;
    assert_eq!(world.turn_ended(&idle, &first).await["outcome"], json!("completed"));
    let cut = world.say(&busy, hold("held-cut")).await;
    prompted(&agents, "held-cut", 1).await;

    let db = world.desk_db();
    db.execute(
        "INSERT INTO version_switches (client, from_version, to_version, artifact_sha256, phase, started_at) \
         VALUES (?1, ?2, 'next', 'ab12', 'preflight', ?3)",
        rusqlite::params![CLIENT, VERSION, started_at],
    )
    .expect("write a switch row that never gets a result");
    let id = db.last_insert_rowid();
    db.execute("UPDATE clients SET state = 'switching' WHERE name = ?1", [CLIENT])
        .expect("mark the client switching");
    drop(db);
    let (status, sent) = world
        .post(&format!("/api/sessions/{idle}/messages"), json!({ "text": reply("held-late").to_string() }))
        .await;
    assert_eq!((status, &sent["turn_id"]), (200, &Value::Null), "the open switch holds the message: {sent}");
    (world, busy, idle, cut, id)
}

async fn resumed_once(world: &World, agents: &Path, busy: &str, cut: &str) -> String {
    let again = world
        .wait_get(&format!("/api/sessions/{busy}"), "the cut turn runs again", |status, body| {
            status == 200 && body["open_turn"].is_string() && body["open_turn"] != json!(cut)
        })
        .await;
    assert_eq!(turn(&again, cut)["outcome"], json!("interrupted_restart"), "{again}");
    let resent = prompted(agents, "held-cut", 2).await;
    assert!(resent[1].contains(DESK_RESTARTED) && resent[1].contains(cut), "{}", resent[1]);
    again["open_turn"].as_str().expect("the resumed turn").to_string()
}

async fn delivered_once(world: &World, agents: &Path, idle: &str) {
    world
        .wait_get(&format!("/api/sessions/{idle}"), "the held message is delivered", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && turns(body).len() >= 2
                && turns(body).last().is_some_and(|turn| turn["outcome"] == json!("completed"))
        })
        .await;
    prompted(agents, "held-late", 1).await;
}

fn switch_state(world: &World, id: i64) -> (Option<i64>, String, i64) {
    world
        .desk_db()
        .query_row(
            "SELECT v.ended_at, c.state, (SELECT COUNT(*) FROM session_inbox WHERE kind = 'user_message') \
             FROM version_switches v JOIN clients c ON c.name = v.client WHERE v.id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read the switch")
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_3_a_switch_end_that_fails_rolls_back_whole_and_the_deadline_watcher_ends_it_later() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e023-end-failed";
    let agents = root.path().join(format!("agents-{CLIENT}"));
    let late = i64::try_from(SWITCH_DEADLINE.as_millis()).expect("ms") + 60_000;
    let (world, busy, idle, cut, id) = held_by_a_switch(root.path(), instance, now_ms() - late).await;
    let db = world.desk_db();
    let body: String = db
        .query_row(
            "SELECT body FROM session_inbox WHERE session_id = ?1 AND kind = 'user_message'",
            [&idle],
            |row| row.get(0),
        )
        .expect("the held message");
    db.execute(
        "UPDATE session_inbox SET body = 'not json' WHERE session_id = ?1 AND kind = 'user_message'",
        [&idle],
    )
    .expect("break the held message");
    drop(db);

    let world = world.restart_desk_unwaited().await;
    let failed = logs.wait_for(instance, "clients.switch_end_failed", WAIT);
    assert_eq!((&failed["switch_id"], &failed["step"]), (&json!(id), &json!("deadline")), "{failed:?}");
    assert!(
        failed["detail"].as_str().is_some_and(|detail| detail.contains("is not JSON")),
        "{failed:?}"
    );
    assert_eq!(switch_state(&world, id), (None, "switching".to_string(), 1), "the failed end rolls back whole");
    tokio::time::sleep(QUIET).await;
    assert!(prompts(&agents, "held-late").is_empty(), "nothing is delivered from a switch that did not end");
    assert_eq!(prompts(&agents, "held-cut").len(), 1, "nothing is resumed from a switch that did not end");
    world
        .desk_db()
        .execute(
            "UPDATE session_inbox SET body = ?2 WHERE session_id = ?1 AND kind = 'user_message'",
            rusqlite::params![idle, body],
        )
        .expect("mend the held message");

    let world = world.restart_desk().await;
    let row = wait_row(world.control(), id, "failed", String::new).await;
    assert_eq!(
        row["error"],
        json!(format!("no version.result within {} s of the start", SWITCH_DEADLINE.as_secs())),
        "{row}"
    );
    let timed_out = logs.named(instance, "clients.switch_timed_out");
    assert!(timed_out.iter().any(|record| record.get("switch_id") == Some(&json!(id))), "{timed_out:?}");
    let resumed = resumed_once(&world, &agents, &busy, &cut).await;
    delivered_once(&world, &agents, &idle).await;
    assert_eq!(resumed_sessions(&logs, instance, id), [busy.clone()]);

    let (status, stopped) = world.post(&format!("/api/sessions/{busy}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(world.turn_ended(&busy, &resumed).await["outcome"], json!("cancelled"));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_3_a_desk_restart_right_after_the_switch_end_commits_still_delivers_inbox_and_resume_once() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e023-end-restart";
    let agents = root.path().join(format!("agents-{CLIENT}"));
    let (world, busy, idle, cut, id) = held_by_a_switch(root.path(), instance, now_ms()).await;
    let world = world.restart_desk_unwaited().await;
    world
        .wait_get(&format!("/api/sessions/{busy}"), "the restart interrupts the cut turn", |status, body| {
            status == 200
                && turns(body)
                    .iter()
                    .any(|t| t["id"] == json!(cut) && t["outcome"] == json!("interrupted_restart"))
        })
        .await;
    assert_eq!(switch_state(&world, id), (None, "switching".to_string(), 1));

    world.sever(CLIENT).await;
    let ended = world
        .desk
        .apply(
            Actor::Engine,
            Command::Clients(ClientsCommand::SwitchEnded {
                client: CLIENT.to_string(),
                switch_id: id,
                ending: SwitchEnding::Done,
                online: false,
            }),
        )
        .await
        .expect("end the switch");
    let Reply::Clients(ClientsReply::Released { phase, resumed, .. }) = ended else {
        panic!("the end releases the held inputs: {ended:?}");
    };
    assert_eq!((phase.as_str(), resumed), ("done", vec![busy.clone()]));
    let (ended_at, state, inbox) = switch_state(&world, id);
    assert_eq!((ended_at.is_some(), state.as_str(), inbox), (true, "offline", 0), "the end and the release commit together");
    assert!(prompts(&agents, "held-late").is_empty(), "nothing reaches a severed client");
    assert_eq!(prompts(&agents, "held-cut").len(), 1, "nothing reaches a severed client");

    let world = world.restart_desk().await;
    let resumed = world
        .wait_get(&format!("/api/sessions/{busy}"), "the cut turn runs again", |status, body| {
            status == 200 && body["open_turn"].is_string() && body["open_turn"] != json!(cut)
        })
        .await["open_turn"]
        .as_str()
        .expect("the resumed turn")
        .to_string();
    prompted(&agents, "held-cut", 2).await;
    delivered_once(&world, &agents, &idle).await;
    tokio::time::sleep(QUIET).await;
    assert_eq!(prompts(&agents, "held-cut").len(), 2, "the resume is delivered once");
    assert_eq!(prompts(&agents, "held-late").len(), 1, "the held message is delivered once");
    assert!(logs.named(instance, "clients.switch_end_failed").is_empty());

    let (status, stopped) = world.post(&format!("/api/sessions/{busy}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(world.turn_ended(&busy, &resumed).await["outcome"], json!("cancelled"));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_3_switch_mid_turn_resumes_the_cut_turns_on_the_new_build() {
    switch_mid_turn("dev-e023-switched", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_3_switch_mid_turn_resumes_the_cut_turns_after_a_rollback() {
    switch_mid_turn("dev-e023-rolled-back", true).await;
}
