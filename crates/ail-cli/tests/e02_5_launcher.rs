mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ail_daemon::{LAUNCHER_ENV, Resident, write_launcher};
use ail_desk::DeskHandle;
use ail_testkit::{DEFAULT_DESK_TOML, run_with_timeout, temp_dir, write_desk_toml};

use support::launcher::{LOG_WAIT, Launcher, assert_in_order, installed_binary, launcher_command, prepare, started};
use support::switching::{bin_file, bin_listing, switch_records};
use support::{WAIT, delete_client, issue_code, join, start_desk, wait_client};

const INSTANCE: &str = "dev-e025";
const NAME: &str = "c1";

async fn joined(root: &Path) -> (DeskHandle, PathBuf) {
    let desk = start_desk(&root.join("desk"), INSTANCE).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, NAME, root, INSTANCE)
        .await
        .expect("join the desk");
    (desk, state_dir)
}

fn kill_hard(pid: u32) {
    let pid = pid.to_string();
    let status = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/PID", &pid, "/F"])
            .stdout(Stdio::null())
            .status()
    } else {
        Command::new("kill").args(["-KILL", &pid]).status()
    }
    .unwrap_or_else(|e| panic!("kill {pid}: {e}"));
    assert!(status.success(), "kill {pid}: {status}");
}

fn killed_code() -> i32 {
    if cfg!(windows) { 1 } else { 137 }
}
#[tokio::test(flavor = "multi_thread")]
async fn e02_5_launcher_restarts_a_killed_daemon_with_growing_backoff() {
    let root = temp_dir();
    let (desk, state_dir) = joined(root.path()).await;
    let script = prepare(&state_dir);
    let mut launcher = Launcher::start(&script, &state_dir, INSTANCE, &root.path().join("launcher.out"));

    let first = launcher.daemon(0).await;
    wait_client(&desk, NAME, true).await;
    kill_hard(first);
    wait_client(&desk, NAME, false).await;
    let second = launcher.daemon(1).await;
    wait_client(&desk, NAME, true).await;
    kill_hard(second);
    wait_client(&desk, NAME, false).await;
    let third = launcher.daemon(2).await;
    wait_client(&desk, NAME, true).await;

    assert!(first != second && second != third, "{first} {second} {third}");
    let code = killed_code();
    assert_in_order(
        &launcher.lines(),
        &[
            format!("started daemon pid={first}"),
            format!("daemon pid={first} exited code={code} after "),
            "restarting daemon in 2s".to_string(),
            format!("started daemon pid={second}"),
            format!("daemon pid={second} exited code={code} after "),
            "restarting daemon in 4s".to_string(),
            format!("started daemon pid={third}"),
        ],
    );
    assert!(launcher.running(), "{:#?}", launcher.lines());
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_5_launcher_exits_0_without_restarting_once_the_daemon_exits_0() {
    let root = temp_dir();
    let (desk, state_dir) = joined(root.path()).await;
    let script = prepare(&state_dir);
    let mut launcher = Launcher::start(&script, &state_dir, INSTANCE, &root.path().join("launcher.out"));

    let daemon = launcher.daemon(0).await;
    wait_client(&desk, NAME, true).await;
    let removed = delete_client(&desk, NAME).await;
    assert_eq!(removed.status, 200, "{}", removed.body);

    let status = launcher.exit().await;
    let lines = launcher.lines();
    assert_eq!(status.code(), Some(0), "{lines:#?}");
    assert_in_order(
        &lines,
        &[
            format!("started daemon pid={daemon}"),
            format!("daemon pid={daemon} exited code=0 after "),
            "daemon exited 0; launcher exits 0".to_string(),
        ],
    );
    assert_eq!(started(&lines), vec![daemon], "{lines:#?}");
    assert!(
        !lines.iter().any(|line| line.contains("restarting")),
        "{lines:#?}"
    );
    assert!(!state_dir.join("launcher.pid").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_5_second_launcher_is_refused_while_the_first_holds_the_lock() {
    let root = temp_dir();
    let (desk, state_dir) = joined(root.path()).await;
    let script = prepare(&state_dir);
    let mut first = Launcher::start(&script, &state_dir, INSTANCE, &root.path().join("launcher.out"));
    let daemon = first.daemon(0).await;
    wait_client(&desk, NAME, true).await;

    let second = run_with_timeout(&mut launcher_command(&script, INSTANCE), WAIT);
    let lines = first.lines();
    assert_eq!(second.status.code(), Some(1), "{second:?} {lines:#?}");
    assert!(second.stderr.contains("refused"), "{second:?}");
    assert!(
        lines.iter().any(|line| line.contains("refused:")),
        "{lines:#?}"
    );
    assert_eq!(started(&lines), vec![daemon], "{lines:#?}");
    assert!(first.running(), "{lines:#?}");
    let recorded = fs::read_to_string(state_dir.join("launcher.pid")).expect("read launcher.pid");
    assert_eq!(recorded.trim(), first.id().to_string());
    wait_client(&desk, NAME, true).await;
}

fn launcher_texts(dir: &Path, role: &str) -> Vec<(String, String)> {
    let prefix = format!("{role}-launcher.");
    let mut texts: Vec<(String, String)> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("list {}: {e}", dir.display()))
        .map(|entry| entry.expect("read a directory entry").path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&prefix)))
        .map(|path| {
            let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            (path.display().to_string(), text)
        })
        .collect();
    texts.sort();
    assert!(!texts.is_empty(), "no {prefix}* in {}", dir.display());
    texts
}

async fn started_desk(launcher: &Launcher) -> u32 {
    let deadline = Instant::now() + LOG_WAIT;
    loop {
        let lines = launcher.lines();
        let found = lines.iter().find_map(|line| line.split_once(" started desk pid="));
        if let Some((_, pid)) = found {
            return pid.trim().parse().expect("a desk pid");
        }
        assert!(Instant::now() < deadline, "the launcher did not start the desk within {LOG_WAIT:?}: {lines:#?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_5_desk_launcher_carries_no_version_switch_and_leaves_switch_records_alone() {
    let root = temp_dir();
    let daemon_dir = root.path().join("daemon");
    fs::create_dir_all(&daemon_dir).expect("create the daemon state directory");
    write_launcher(Resident::Daemon, &daemon_dir).expect("write the daemon launcher");
    let daemon_texts = launcher_texts(&daemon_dir, "daemon");
    assert!(
        daemon_texts.iter().any(|(_, text)| text.contains(LAUNCHER_ENV) && text.contains(".staged")),
        "{daemon_texts:#?}"
    );

    let dir = root.path().join("desk");
    write_desk_toml(&dir, DEFAULT_DESK_TOML);
    fs::create_dir_all(dir.join("bin")).expect("create bin/");
    fs::copy(env!("CARGO_BIN_EXE_ail"), installed_binary(&dir)).expect("copy ail into bin/");
    let script = write_launcher(Resident::Desk, &dir).expect("write the desk launcher");
    for (path, text) in launcher_texts(&dir, "desk") {
        for word in [LAUNCHER_ENV, "switch", ".staged", ".prev", "rolled_back"] {
            assert!(!text.to_lowercase().contains(&word.to_lowercase()), "{path} mentions {word}:\n{text}");
        }
    }

    let switch = dir.join("switch");
    fs::create_dir_all(&switch).expect("create switch/");
    let record = "switch_id=9\nfrom_version=0.0.1\nto_version=0.0.2\nto_sha256=00\ntimeout_s=30\n";
    fs::write(switch.join("plan"), record).expect("write switch/plan");
    fs::write(switch.join("trial"), record).expect("write switch/trial");
    fs::write(bin_file(&dir, ".prev"), "an older build").expect("write bin/ail.prev");
    fs::write(bin_file(&dir, ".staged"), "a staged build").expect("write bin/ail.staged");
    let bin_before = bin_listing(&dir);
    let switch_before = switch_records(&dir);

    let launcher = Launcher::start(&script, &dir, "dev-e025-desk", &root.path().join("desk-launcher.out"));
    let desk = started_desk(&launcher).await;
    let lines = launcher.lines();
    assert!(lines.iter().any(|line| line.contains(&format!("started desk pid={desk}"))), "{lines:#?}");
    for word in ["switch", "restored", "rolled back", "swapped"] {
        assert!(!lines.iter().any(|line| line.contains(word)), "launcher.log mentions {word}: {lines:#?}");
    }
    assert_eq!(bin_listing(&dir), bin_before);
    assert_eq!(switch_records(&dir), switch_before);
    assert_eq!(fs::read_to_string(switch.join("plan")).expect("read switch/plan"), record);
    assert_eq!(fs::read_to_string(switch.join("trial")).expect("read switch/trial"), record);
}
