mod support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use ail_daemon::{DaemonExit, LAUNCHER_ENV, SWITCH_NOT_SUPERVISED};
use ail_testkit::{ChildGuard, FakeAil, LogCapture, assert_event_contract, capture, process_alive, temp_dir};
use serde_json::{Map, Value, json};

use support::launcher::{assert_in_order, prepare, started};
use support::switching::{
    CLIENT, SWITCH_WAIT, Stage, VERSION, bin_file, bin_listing, bin_name, daemon_events, fake_program, file_sha256,
    patched_build, post_switch, switch_records, upload, wait_row,
};
use support::wait_client;
use support::world::{MockAgents, World};

fn assert_switched(row: &Value, from: &str, to: &str, sha: &str) {
    assert_eq!(row["client"], json!(CLIENT), "{row}");
    assert_eq!(row["from_version"], json!(from), "{row}");
    assert_eq!(row["to_version"], json!(to), "{row}");
    assert_eq!(row["artifact_sha256"], json!(sha), "{row}");
    assert_eq!(row["phase"], json!("done"), "{row}");
    assert_eq!(row["error"], Value::Null, "{row}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_resident_daemon_switches_to_a_new_build_and_back() {
    let stage = Stage::open("dev-e021-daemon-switch").await;
    let launcher = stage.launch();
    let first = launcher.daemon(0).await;
    stage.wait_online(VERSION).await;
    let old_sha = file_sha256(&stage.installed());
    let (patched, new_version) = patched_build(&stage.root);
    let new_sha = stage.upload(&patched, &new_version).await;
    assert_eq!(stage.upload(&stage.installed(), VERSION).await, old_sha);

    let forward = stage.switch(&new_sha).await;
    let row = stage.wait_row(forward, "done", &launcher).await;
    assert_switched(&row, VERSION, &new_version, &new_sha);
    let second = launcher.daemon(1).await;
    let client = stage.wait_online(&new_version).await;
    assert_eq!(client["version"], json!(new_version), "{client}");
    assert_eq!(
        bin_listing(&stage.state_dir),
        vec![(bin_name(""), new_sha.clone()), (bin_name(".prev"), old_sha.clone())]
    );

    let backward = stage.switch(&old_sha).await;
    let row = stage.wait_row(backward, "done", &launcher).await;
    assert_switched(&row, &new_version, VERSION, &old_sha);
    let third = launcher.daemon(2).await;
    stage.wait_online(VERSION).await;
    assert_eq!(
        bin_listing(&stage.state_dir),
        vec![(bin_name(""), old_sha.clone()), (bin_name(".prev"), new_sha.clone())]
    );
    assert_eq!(switch_records(&stage.state_dir), Vec::<String>::new());

    let rows = stage.rows().await;
    let phases: Vec<(&Value, &Value)> = rows.iter().map(|row| (&row["id"], &row["phase"])).collect();
    assert_eq!(phases.len(), 2, "{rows:?}");
    assert!(
        phases.contains(&(&json!(forward), &json!("done"))) && phases.contains(&(&json!(backward), &json!("done"))),
        "{rows:?}"
    );

    let lines = launcher.lines();
    let ail = bin_name("");
    assert_eq!(started(&lines), vec![first, second, third], "{lines:#?}");
    assert_in_order(
        &lines,
        &[
            format!("started daemon pid={first}"),
            format!("daemon pid={first} exited code=75 after "),
            format!("switch {forward}: swapped bin/{ail} from {VERSION} to {new_version}"),
            format!("started daemon pid={second}"),
            format!("switch {forward} committed by daemon pid={second}"),
            format!("daemon pid={second} exited code=75 after "),
            format!("switch {backward}: swapped bin/{ail} from {new_version} to {VERSION}"),
            format!("started daemon pid={third}"),
            format!("switch {backward} committed by daemon pid={third}"),
        ],
    );
    assert!(!lines.iter().any(|line| line.contains("rolled back")), "{lines:#?}");

    let received = daemon_events(&stage.state_dir, "switch.received");
    let draining = daemon_events(&stage.state_dir, "switch.draining");
    for (id, version, sha) in [(forward, &new_version, &new_sha), (backward, &VERSION.to_string(), &old_sha)] {
        let id = json!(id.to_string());
        let record = received
            .iter()
            .find(|record| record["switch_id"] == id)
            .unwrap_or_else(|| panic!("no switch.received for {id}: {received:?}"));
        assert_eq!(record["client"], json!(CLIENT), "{record:?}");
        assert_eq!(record["version"], json!(version), "{record:?}");
        assert_eq!(record["sha256"], json!(sha), "{record:?}");
        assert_eq!(record["sha256_ok"], json!(true), "{record:?}");
        let probe = record["version_probe"].as_str().expect("version_probe text");
        assert!(probe.starts_with(&format!("ail {version} ")), "{record:?}");
        assert_eq!(record["failure"], json!(""), "{record:?}");
        let record = draining
            .iter()
            .find(|record| record["switch_id"] == id)
            .unwrap_or_else(|| panic!("no switch.draining for {id}: {draining:?}"));
        assert_eq!(record["phase"], json!("draining"), "{record:?}");
        assert_eq!(record["terminated_sessions"], json!("[]"), "{record:?}");
    }
}

fn foreground(program: &Path, state_dir: &Path, instance: &str, inherited: bool) -> ChildGuard {
    let mut command = Command::new(program);
    command
        .args(["daemon", "run", "--state-dir"])
        .arg(state_dir)
        .args(["--instance", instance]);
    match inherited {
        true => command.env(LAUNCHER_ENV, "1"),
        false => command.env_remove(LAUNCHER_ENV),
    };
    ChildGuard::spawn(&mut command)
}

async fn refused(stage: &Stage, sha: &str) -> i64 {
    let (status, body) = stage.post_switch(sha).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], json!(SWITCH_NOT_SUPERVISED), "{body}");
    let rows = stage.rows().await;
    let row = rows.first().unwrap_or_else(|| panic!("no switch rows: {rows:?}"));
    assert_eq!(row["phase"], json!("failed"), "{row}");
    let error = row["error"].as_str().unwrap_or_else(|| panic!("no error in {row}"));
    assert!(error.starts_with(&format!("{SWITCH_NOT_SUPERVISED}: ")), "{row}");
    row["id"].as_i64().unwrap_or_else(|| panic!("no id in {row}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_foreground_daemon_refuses_to_switch_and_keeps_its_link() {
    let stage = Stage::open("dev-e021-foreground").await;
    prepare(&stage.state_dir);
    let (patched, new_version) = patched_build(&stage.root);
    let sha = stage.upload(&patched, &new_version).await;
    let before = bin_listing(&stage.state_dir);

    let mut typed = foreground(&stage.installed(), &stage.state_dir, stage.instance, false);
    stage.wait_online(VERSION).await;
    let first = refused(&stage, &sha).await;
    assert!(typed.try_wait().is_none(), "the foreground daemon exited");
    stage.wait_online(VERSION).await;
    typed.stop();
    wait_client(&stage.desk, CLIENT, false).await;

    let mut inherited = foreground(Path::new(env!("CARGO_BIN_EXE_ail")), &stage.state_dir, stage.instance, true);
    stage.wait_online(VERSION).await;
    let second = refused(&stage, &sha).await;
    assert!(inherited.try_wait().is_none(), "the foreground daemon exited");
    let client = stage.wait_online(VERSION).await;
    assert_eq!(client["version"], json!(VERSION), "{client}");

    assert_eq!(bin_listing(&stage.state_dir), before);
    assert!(!bin_file(&stage.state_dir, ".staged").exists());
    assert_eq!(switch_records(&stage.state_dir), Vec::<String>::new());
    let refusals = daemon_events(&stage.state_dir, "switch.refused");
    for id in [first, second] {
        let record = refusals
            .iter()
            .find(|record| record["switch_id"] == json!(id.to_string()))
            .unwrap_or_else(|| panic!("no switch.refused for {id}: {refusals:?}"));
        assert_eq!(record["client"], json!(CLIENT), "{record:?}");
        assert_eq!(record["code"], json!(SWITCH_NOT_SUPERVISED), "{record:?}");
    }
    assert!(daemon_events(&stage.state_dir, "switch.received").is_empty());
    inherited.stop();
}

fn named(logs: &LogCapture, instance: &str, event: &str, key: &str, value: &str) -> Map<String, Value> {
    let records = logs.named(instance, event);
    records
        .iter()
        .find(|record| record.get(key) == Some(&json!(value)))
        .unwrap_or_else(|| panic!("no {event} with {key}={value} for {instance}: {records:?}"))
        .clone()
}

async fn open_session_and_switch(world: &World) -> (String, String, i64) {
    let session = world.chat(CLIENT, &["workspace_read"]).await;
    let fake = FakeAil::Crash;
    let sha = upload(world.control(), &fake_program(fake), fake.version()).await;
    let (status, started) = post_switch(world.control(), &sha).await;
    assert_eq!(status, 200, "{started}");
    let id = started["id"].as_i64().unwrap_or_else(|| panic!("no id in {started}"));
    (session, sha, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_switch_drain_closes_open_sessions_and_kills_their_processes_before_the_daemon_exits() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e021-drain";
    let mut world = World::open_with(root.path(), instance, &[CLIENT], |config| config.supervised = true).await;
    let (session, sha, id) = open_session_and_switch(&world).await;

    let exited = tokio::time::timeout(SWITCH_WAIT, world.daemons[0].wait())
        .await
        .expect("the daemon exits for the switch");
    assert_eq!(exited.expect("the daemon exits without an error"), DaemonExit::Switching);

    let draining = named(&logs, instance, "switch.draining", "switch_id", &id.to_string());
    assert_event_contract(&draining, "switch.draining");
    assert_eq!(draining["terminated_sessions"], json!(json!([session]).to_string()), "{draining:?}");
    assert_eq!(draining["failure"], json!(""), "{draining:?}");
    let closed = named(&logs, instance, "session.closed", "session_id", &session);
    let killed: Vec<u32> =
        serde_json::from_str(closed["killed_pids"].as_str().expect("killed_pids text")).expect("killed_pids JSON");
    assert!(!killed.is_empty(), "{closed:?}");
    for pid in killed {
        assert!(!process_alive(pid), "pid {pid} of session {session} survived the drain");
    }

    let state_dir = root.path().join(format!("state-{CLIENT}"));
    let plan = fs::read_to_string(state_dir.join("switch").join("plan")).expect("read switch/plan");
    assert_eq!(
        plan,
        format!(
            "switch_id={id}\nfrom_version={VERSION}\nto_version={}\nto_sha256={sha}\ntimeout_s=30\n",
            FakeAil::Crash.version()
        )
    );
    assert_eq!(file_sha256(&bin_file(&state_dir, ".staged")), sha);
    wait_row(world.control(), id, "swapping", String::new).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_switch_fails_and_the_old_daemon_stays_when_a_session_does_not_close() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e021-drain-fails";
    let agents = root.path().join("agents-surviving");
    let mut world = World::open_with(root.path(), instance, &[CLIENT], |config| {
        config.supervised = true;
        config.adapters = Arc::new(MockAgents::surviving_close(&agents, instance));
    })
    .await;
    let (session, _sha, id) = open_session_and_switch(&world).await;

    let row = wait_row(world.control(), id, "rolled_back", String::new).await;
    let error = row["error"].as_str().unwrap_or_else(|| panic!("no error in {row}"));
    assert!(error.starts_with(&format!("draining failed: session {session}: ")), "{row}");
    assert!(error.contains("CLOSE_FAILED") && error.contains("surviving pids ["), "{row}");
    let draining = named(&logs, instance, "switch.draining", "switch_id", &id.to_string());
    assert_event_contract(&draining, "switch.draining");
    assert_eq!(draining["terminated_sessions"], json!("[]"), "{draining:?}");
    let failure = draining["failure"].as_str().expect("failure text");
    assert!(failure.starts_with(&format!("session {session}: ")), "{draining:?}");

    let still = tokio::time::timeout(Duration::from_millis(500), world.daemons[0].wait()).await;
    assert!(still.is_err(), "the daemon exited although its switch failed: {still:?}");
    wait_client(&world.desk, CLIENT, true).await;
    let state_dir = root.path().join(format!("state-{CLIENT}"));
    assert_eq!(switch_records(&state_dir), Vec::<String>::new());
    assert!(!bin_file(&state_dir, ".staged").exists());
}
