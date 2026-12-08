mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

use ail_cli::logging::LogSink;
use ail_daemon::{CONFIG_FILE, IDENTITY_DIR};
use ail_desk::DeskHandle;
use ail_testkit::{ChildGuard, Finished, run_with_timeout, temp_dir};
use serde_json::{Value, json};

use support::{WAIT, clients, delete_client, issue_code, join, start_desk, wait_client};

const INSTANCE: &str = "dev-x5-leave";
const NAME: &str = "c1";
const TIMEOUT: Duration = Duration::from_secs(60);

fn ail_command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ail"))
}

async fn ail(args: Vec<String>) -> Finished {
    tokio::task::spawn_blocking(move || run_with_timeout(ail_command().args(&args), TIMEOUT))
        .await
        .expect("the ail process runner")
}

fn path_text(path: &Path) -> String {
    path.to_str().expect("UTF-8 path").to_string()
}

async fn leave(state_dir: &Path) -> Finished {
    ail(vec![
        "leave".to_string(),
        "--state-dir".to_string(),
        path_text(state_dir),
        "--instance".to_string(),
        INSTANCE.to_string(),
    ])
    .await
}

fn daemon_run(state_dir: &Path) -> ChildGuard {
    ChildGuard::spawn(ail_command().args([
        "daemon",
        "run",
        "--state-dir",
        &path_text(state_dir),
        "--instance",
        INSTANCE,
    ]))
}

async fn exit_of(daemon: &mut ChildGuard) -> ExitStatus {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(status) = daemon.try_wait() {
            return status;
        }
        assert!(Instant::now() < deadline, "ail daemon run did not exit within {WAIT:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn left_record(state_dir: &Path) -> Value {
    let log = state_dir.join("logs").join(LogSink::file_name(0));
    let text = fs::read_to_string(&log).unwrap_or_else(|e| panic!("read {}: {e}", log.display()));
    text.lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("{line}: {e}")))
        .find(|record| record["event"] == json!("daemon.left"))
        .unwrap_or_else(|| panic!("{} has no daemon.left: {text}", log.display()))
}

async fn row(desk: &DeskHandle, name: &str) -> Value {
    clients(desk)
        .await
        .into_iter()
        .find(|item| item["name"] == json!(name))
        .unwrap_or_else(|| panic!("GET /api/clients lists {name}"))
}

async fn joined(root: &Path) -> (DeskHandle, PathBuf) {
    let desk = start_desk(&root.join("desk"), INSTANCE).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, NAME, root, INSTANCE)
        .await
        .expect("join the desk");
    (desk, state_dir)
}

fn assert_identity(state_dir: &Path, present: bool) {
    for path in [state_dir.join(IDENTITY_DIR), state_dir.join(CONFIG_FILE)] {
        assert_eq!(path.exists(), present, "{} exists", path.display());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_5_leave_removes_the_identity_and_the_desk_marks_the_client_left() {
    let root = temp_dir();
    let (desk, state_dir) = joined(root.path()).await;
    let left = leave(&state_dir).await;
    assert_eq!(left.status.code(), Some(0), "{left:?}");
    assert!(left.stdout.contains(&format!("left the desk as {NAME}")), "{left:?}");
    assert_identity(&state_dir, false);
    let item = row(&desk, NAME).await;
    assert_eq!((&item["state"], &item["online"]), (&json!("left"), &json!(false)), "{item}");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_5_refused_leave_names_the_service_and_keeps_the_identity() {
    let root = temp_dir();
    let (desk, state_dir) = joined(root.path()).await;
    let daemon = daemon_run(&state_dir);
    wait_client(&desk, NAME, true).await;
    let refused = leave(&state_dir).await;
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(
        refused.stderr.contains("ail daemon run")
            && refused.stderr.contains(&format!("ail daemon uninstall --instance {INSTANCE}")),
        "{refused:?}"
    );
    assert_identity(&state_dir, true);
    assert_eq!(row(&desk, NAME).await["state"], json!("online"));
    daemon.stop();
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_5_daemon_run_exits_0_once_the_desk_removes_its_client() {
    let root = temp_dir();
    let (desk, state_dir) = joined(root.path()).await;
    let mut daemon = daemon_run(&state_dir);
    wait_client(&desk, NAME, true).await;
    let removed = delete_client(&desk, NAME).await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let status = exit_of(&mut daemon).await;
    assert_eq!(status.code(), Some(0), "stderr: {}", daemon.stop());
    assert_eq!(left_record(&state_dir)["reason"], json!("revoked"));

    let cleaned = leave(&state_dir).await;
    assert_eq!(cleaned.status.code(), Some(0), "{cleaned:?}");
    assert!(cleaned.stdout.contains(&format!("the desk had already revoked {NAME}")), "{cleaned:?}");
    assert_identity(&state_dir, false);
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_5_daemon_run_exits_0_once_its_identity_is_gone() {
    let root = temp_dir();
    let (desk, state_dir) = joined(root.path()).await;
    let mut daemon = daemon_run(&state_dir);
    wait_client(&desk, NAME, true).await;
    fs::remove_dir_all(state_dir.join(IDENTITY_DIR)).expect("remove identity/");
    desk.shutdown().await.expect("shut down the desk");
    let status = exit_of(&mut daemon).await;
    assert_eq!(status.code(), Some(0), "stderr: {}", daemon.stop());
    assert_eq!(left_record(&state_dir)["reason"], json!("identity_removed"));
}
