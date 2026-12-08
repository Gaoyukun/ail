mod support;

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ail_daemon::SWITCH_ALREADY_ROLLED_BACK;
use ail_proto::fam::version::Switch;
use ail_proto::{ErrBody, Hello, LinkConfig, Msg, Welcome, accept};
use ail_testkit::{FAKE_AIL_CHILD_PID, FakeAil, assert_event_contract, capture, process_alive, temp_dir};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use support::launcher::{assert_in_order, started};
use support::switching::{
    CLIENT, Stage, VERSION, bin_listing, bin_name, daemon_events, fake_program, switch_records, wait_gone,
};
use support::{WAIT, joined_offline, stand_in, start_stand_in, wait_coded};

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn event_for(records: &[serde_json::Map<String, Value>], id: i64) -> serde_json::Map<String, Value> {
    records
        .iter()
        .find(|record| record["switch_id"] == json!(id.to_string()))
        .unwrap_or_else(|| panic!("no record for switch {id}: {records:?}"))
        .clone()
}

async fn rolls_back(instance: &'static str, mode: FakeAil, reason: &str) -> (Stage, u32) {
    let stage = Stage::open(instance).await;
    let launcher = stage.launch();
    let old = launcher.daemon(0).await;
    stage.wait_online(VERSION).await;
    let before = bin_listing(&stage.state_dir);
    let sha = stage.upload(&fake_program(mode), mode.version()).await;

    let id = stage.switch(&sha).await;
    let row = stage.wait_row(id, "rolled_back", &launcher).await;
    let error = row["error"].as_str().unwrap_or_else(|| panic!("no error in {row}"));
    assert!(error.starts_with(&format!("{reason}: ")), "{row}");
    assert!(
        error.contains(&format!("{} was rolled back to {VERSION}; see ", mode.version())),
        "{row}"
    );
    let tried = launcher.daemon(1).await;
    let restored = launcher.daemon(2).await;
    let client = stage.wait_online(VERSION).await;
    assert_eq!(client["version"], json!(VERSION), "{client}");

    assert!(!process_alive(tried), "the new build pid={tried} is still running");
    assert!(process_alive(restored), "the restored daemon pid={restored} is not running");
    assert_eq!(bin_listing(&stage.state_dir), before);
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0].0, bin_name(""), "{before:?}");
    wait_gone(&stage.state_dir.join("switch").join("result")).await;
    assert_eq!(switch_records(&stage.state_dir), vec!["rolled_back_ids".to_string()]);
    assert_eq!(read(&stage.state_dir.join("switch").join("rolled_back_ids")), format!("{id}\n"));

    let lines = launcher.lines();
    assert_eq!(started(&lines), vec![old, tried, restored], "{lines:#?}");
    assert_in_order(
        &lines,
        &[
            format!("daemon pid={old} exited code=75 after "),
            format!("switch {id}: swapped bin/{} from {VERSION} to {}", bin_name(""), mode.version()),
            format!("started daemon pid={tried}"),
            format!("switch {id} failed: {reason}: "),
            format!(
                "restored bin/{} from bin/{}; the new build is removed",
                bin_name(""),
                bin_name(".prev")
            ),
            format!("switch {id} to {} rolled back: {reason}: ", mode.version()),
            "restarting daemon now".to_string(),
            format!("started daemon pid={restored}"),
        ],
    );

    let received = event_for(&daemon_events(&stage.state_dir, "switch.received"), id);
    assert_eq!(received["sha256_ok"], json!(true), "{received:?}");
    assert_eq!(received["version"], json!(mode.version()), "{received:?}");
    event_for(&daemon_events(&stage.state_dir, "switch.draining"), id);
    let reported = event_for(&daemon_events(&stage.state_dir, "switch.rolled_back"), id);
    assert_eq!(reported["client"], json!(CLIENT), "{reported:?}");
    assert_eq!(reported["restored_version"], json!(VERSION), "{reported:?}");
    assert_eq!(reported["reason"], json!(error), "{reported:?}");
    (stage, tried)
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_2_new_build_crashing_on_start_is_rolled_back_by_the_launcher() {
    rolls_back("dev-e022-crash", FakeAil::Crash, "startup_crash").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_2_new_build_whose_hello_the_desk_rejects_is_rolled_back_by_the_launcher() {
    rolls_back("dev-e022-reject", FakeAil::Reject, "handshake_rejected").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_2_new_build_without_a_handshake_in_30s_is_killed_with_its_children_and_rolled_back() {
    let (stage, _tried) = rolls_back("dev-e022-hang", FakeAil::Hang, "handshake_timeout").await;
    let held: u32 = read(&stage.state_dir.join(FAKE_AIL_CHILD_PID))
        .trim()
        .parse()
        .expect("a child pid");
    assert!(!process_alive(held), "the child pid={held} of the stuck build is still running");
}

async fn wait_pid(marker: &Path) -> u32 {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok(text) = fs::read_to_string(marker)
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "{} not written within {WAIT:?}", marker.display());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_dead(pids: &[u32]) {
    let deadline = Instant::now() + WAIT;
    while pids.iter().any(|pid| process_alive(*pid)) {
        assert!(Instant::now() < deadline, "pids {pids:?} still run after {WAIT:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_unlocked(lock: &Path) {
    let deadline = Instant::now() + WAIT;
    loop {
        let held = fs::OpenOptions::new()
            .write(true)
            .open(lock)
            .map_err(|e| e.to_string())
            .and_then(|file| file.try_lock().map_err(|e| e.to_string()));
        match held {
            Ok(()) => return,
            Err(e) => assert!(Instant::now() < deadline, "{} is still held after {WAIT:?}: {e}", lock.display()),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn kill_launcher_and_trial(launcher: u32, trial: u32) {
    let status = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/PID", &launcher.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .status()
    } else {
        Command::new("kill")
            .args(["-s", "KILL", "--", &launcher.to_string(), &format!("-{trial}")])
            .status()
    }
    .unwrap_or_else(|e| panic!("kill the launcher {launcher} and the trial {trial}: {e}"));
    assert!(status.success(), "kill the launcher {launcher} and the trial {trial}: {status}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_2_launcher_restarted_during_a_trial_restores_the_previous_build() {
    let stage = Stage::open("dev-e022-relaunch").await;
    let mut launcher = stage.launch();
    let old = launcher.daemon(0).await;
    stage.wait_online(VERSION).await;
    let before = bin_listing(&stage.state_dir);
    let mode = FakeAil::Hang;
    let sha = stage.upload(&fake_program(mode), mode.version()).await;
    let id = stage.switch(&sha).await;
    let tried = launcher.daemon(1).await;
    let held = wait_pid(&stage.state_dir.join(FAKE_AIL_CHILD_PID)).await;
    kill_launcher_and_trial(launcher.id(), tried);
    assert!(!launcher.exit().await.success());
    wait_dead(&[tried, held]).await;
    assert!(stage.state_dir.join("switch").join("trial").exists());
    wait_unlocked(&stage.state_dir.join("launcher.lock")).await;

    let relaunched = stage.relaunch();
    let row = stage.wait_row(id, "rolled_back", &relaunched).await;
    let error = row["error"].as_str().unwrap_or_else(|| panic!("no error in {row}"));
    assert!(
        error.starts_with(&format!(
            "launcher_restarted_during_trial; {} was rolled back to {VERSION}; see ",
            mode.version()
        )),
        "{row}"
    );
    let restored = relaunched.daemon(2).await;
    stage.wait_online(VERSION).await;
    assert!(process_alive(restored), "the restored daemon pid={restored} is not running");
    assert_eq!(bin_listing(&stage.state_dir), before);
    wait_gone(&stage.state_dir.join("switch").join("result")).await;
    assert_eq!(switch_records(&stage.state_dir), vec!["rolled_back_ids".to_string()]);
    assert_eq!(read(&stage.state_dir.join("switch").join("rolled_back_ids")), format!("{id}\n"));

    let lines = relaunched.lines();
    assert_eq!(started(&lines), vec![old, tried, restored], "{lines:#?}");
    assert_in_order(
        &lines,
        &[
            format!("switch {id}: swapped bin/{} from {VERSION} to {}", bin_name(""), mode.version()),
            format!("started daemon pid={tried}"),
            "launcher started dir=".to_string(),
            format!(
                "restored bin/{} from bin/{}; the new build is removed",
                bin_name(""),
                bin_name(".prev")
            ),
            format!("switch {id} to {} rolled back: launcher_restarted_during_trial", mode.version()),
            format!("started daemon pid={restored}"),
        ],
    );
    let reported = event_for(&daemon_events(&stage.state_dir, "switch.rolled_back"), id);
    assert_eq!(reported["reason"], json!(error), "{reported:?}");
}

fn corrupt(blob: &Path) {
    let mut bytes = fs::read(blob).unwrap_or_else(|e| panic!("read {}: {e}", blob.display()));
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    fs::write(blob, bytes).unwrap_or_else(|e| panic!("write {}: {e}", blob.display()));
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_2_preflight_failures_keep_the_old_daemon_and_bin_untouched() {
    let stage = Stage::open("dev-e022-preflight").await;
    let launcher = stage.launch();
    let old = launcher.daemon(0).await;
    stage.wait_online(VERSION).await;
    let before = bin_listing(&stage.state_dir);

    let fake = FakeAil::Crash;
    let sha = stage.upload(&fake_program(fake), fake.version()).await;
    corrupt(&stage.desk_dir().join("artifacts").join(&sha).join("blob"));
    let mismatch = stage.switch(&sha).await;
    let row = stage.wait_row(mismatch, "failed", &launcher).await;
    let error = row["error"].as_str().unwrap_or_else(|| panic!("no error in {row}"));
    assert!(error.starts_with(&format!("SHA-256 mismatch: expected {sha}, ")), "{row}");

    let junk = stage.root.join("not-a-program");
    fs::write(&junk, "this file is not a program\n".repeat(64)).expect("write the junk build");
    let junk_sha = stage.upload(&junk, "0.0.1-junk").await;
    let unrunnable = stage.switch(&junk_sha).await;
    let row = stage.wait_row(unrunnable, "failed", &launcher).await;
    let error = row["error"].as_str().unwrap_or_else(|| panic!("no error in {row}"));
    assert!(error.starts_with("`ail version` of the new build "), "{row}");

    let client = stage.wait_online(VERSION).await;
    assert_eq!(client["version"], json!(VERSION), "{client}");
    assert_eq!(bin_listing(&stage.state_dir), before);
    assert_eq!(switch_records(&stage.state_dir), Vec::<String>::new());
    let lines = launcher.lines();
    assert_eq!(started(&lines), vec![old], "{lines:#?}");
    assert!(process_alive(old), "the old daemon pid={old} is not running");

    let received = daemon_events(&stage.state_dir, "switch.received");
    let first = event_for(&received, mismatch);
    assert_eq!(first["sha256_ok"], json!(false), "{first:?}");
    assert_eq!(first["version_probe"], json!("not run"), "{first:?}");
    assert!(first["failure"].as_str().expect("failure text").starts_with("SHA-256 mismatch"), "{first:?}");
    let second = event_for(&received, unrunnable);
    assert_eq!(second["sha256_ok"], json!(true), "{second:?}");
    assert!(second["failure"].as_str().expect("failure text").starts_with("`ail version`"), "{second:?}");
    assert!(daemon_events(&stage.state_dir, "switch.draining").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_2_resident_daemon_refuses_a_switch_id_it_already_rolled_back() {
    let logs = capture();
    let instance = "dev-e022-rolled-back-id";
    let root = temp_dir();
    let stand = stand_in(root.path(), instance, CLIENT, |config| {
        config.supervised = true;
        let switch = config.state_dir.join("switch");
        fs::create_dir_all(&switch).expect("create switch/");
        fs::write(switch.join("rolled_back_ids"), "40\n41\n").expect("write rolled_back_ids");
    })
    .await;

    let body = Switch {
        effect_id: "fx_switch_41".to_string(),
        switch_id: "41".to_string(),
        version: "9.9.9".to_string(),
        sha256: "ab".repeat(32),
    };
    let msg = Msg::new("version", "switch", &body).expect("a version.switch");
    let err = stand.link.request(msg).await.expect_err("the daemon refuses the switch");
    assert!(err.remote, "{err:?}");
    assert_eq!(err.code, SWITCH_ALREADY_ROLLED_BACK, "{err:?}");

    let refusal = wait_coded(&logs, instance, "switch.refused", SWITCH_ALREADY_ROLLED_BACK).await;
    assert_event_contract(&refusal, "switch.refused");
    assert_eq!(refusal["switch_id"], json!("41"), "{refusal:?}");
    assert_eq!(refusal["client"], json!(CLIENT), "{refusal:?}");
    assert!(logs.named(instance, "switch.received").is_empty());
    assert!(!stand.state_dir.join("bin").exists());
    assert_eq!(switch_records(&stand.state_dir), vec!["rolled_back_ids".to_string()]);
    assert_eq!(read(&stand.state_dir.join("switch").join("rolled_back_ids")), "40\n41\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_2_daemon_on_trial_acks_rejected_when_the_desk_refuses_its_hello() {
    let instance = "dev-e022-hello-refused";
    let root = temp_dir();
    let (state_dir, _) = joined_offline(root.path(), instance, CLIENT).await;
    let switch = state_dir.join("switch");
    fs::create_dir_all(&switch).expect("create switch/");
    fs::write(
        switch.join("trial"),
        format!("switch_id=41\nfrom_version={VERSION}\nto_version=9.9.9\nto_sha256={}\ntimeout_s=30\n", "ab".repeat(32)),
    )
    .expect("write switch/trial");

    let (mut daemon, desk_side) = start_stand_in(&state_dir, instance, |config| config.supervised = true).await;
    let (seen, mut offered) = mpsc::unbounded_channel();
    let policy = move |hello: &Hello| -> Result<Welcome, ErrBody> {
        seen.send(hello.switch_id.clone()).expect("the test reads the hello");
        Err(ErrBody::new("PROTO_UNSUPPORTED", "the stand-in desk refuses this build"))
    };
    let refused = accept(Box::new(desk_side), policy, LinkConfig::new(instance, CLIENT)).await;
    assert!(refused.is_err(), "the stand-in desk refused the hello");
    assert_eq!(offered.recv().await, Some(Some("41".to_string())));

    let ended = tokio::time::timeout(WAIT, daemon.wait())
        .await
        .expect("the daemon stops after its hello is refused");
    let err = ended.expect_err("a refused hello ends the daemon");
    assert_eq!(err.code(), "PROTO_UNSUPPORTED", "{err}");
    assert_eq!(
        read(&switch.join("ack")),
        "switch_id=41\nstatus=rejected\nreason=PROTO_UNSUPPORTED: the stand-in desk refuses this build\n"
    );
    assert_eq!(switch_records(&state_dir), vec!["ack".to_string(), "trial".to_string()]);
}
