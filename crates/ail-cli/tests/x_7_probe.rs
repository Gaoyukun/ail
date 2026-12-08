mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::Path;

use ail_daemon::{Daemon, DaemonConfig, SCRIPT_ENGINE};
use ail_desk::DeskHandle;
use ail_testkit::{LogCapture, capture, contract_yaml, temp_dir};
use serde_json::{Value, json};

use support::{issue_code, join, start_desk, wait_client};

const INSTANCE: &str = "dev-x-7-probe";
const STUB_VERSION: &str = "9.9.9";
const EXTRA: (&str, &str) = ("extra", "extra-tool");
const BROKEN: (&str, &str) = ("broken", "broken-tool");

fn defined_programs() -> BTreeMap<String, String> {
    contract_yaml("harness/defs.yaml")["harnesses"]
        .as_mapping()
        .expect("defs.yaml maps harness names to definitions")
        .iter()
        .map(|(name, def)| {
            (
                name.as_str().expect("harness name").to_string(),
                def["program"].as_str().expect("harness program").to_string(),
            )
        })
        .collect()
}

#[cfg(windows)]
fn write_stub(dir: &Path, program: &str, answers: bool) {
    let script = match answers {
        true => format!("@echo {STUB_VERSION}\r\n"),
        false => "@exit /b 3\r\n".to_string(),
    };
    fs::write(dir.join(format!("{program}.cmd")), script).expect("write the .cmd stub");
    fs::write(dir.join(program), "#!/bin/sh\necho 0.0.0-not-runnable\n")
        .expect("write the extensionless shim npm puts beside the .cmd");
    fs::write(dir.join(format!("{program}.ps1")), "Write-Output 0.0.0-not-runnable\n")
        .expect("write the .ps1 shim npm puts beside the .cmd");
}

#[cfg(windows)]
fn remove_stub(dir: &Path, program: &str) {
    fs::remove_file(dir.join(format!("{program}.cmd"))).expect("remove the .cmd stub");
}

#[cfg(unix)]
fn write_stub(dir: &Path, program: &str, answers: bool) {
    use std::os::unix::fs::PermissionsExt;
    let script = match answers {
        true => format!("#!/bin/sh\necho {STUB_VERSION}\n"),
        false => "#!/bin/sh\nexit 3\n".to_string(),
    };
    let path = dir.join(program);
    fs::write(&path, script).expect("write the stub");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("make the stub executable");
}

#[cfg(unix)]
fn remove_stub(dir: &Path, program: &str) {
    fs::remove_file(dir.join(program)).expect("remove the stub");
}

fn expected(defined: &BTreeMap<String, String>, silent: &[&str]) -> Value {
    let mut items = vec![json!({"name": SCRIPT_ENGINE, "version": env!("CARGO_PKG_VERSION")})];
    items.extend(
        defined
            .iter()
            .filter(|(_, program)| !silent.contains(&program.as_str()))
            .map(|(name, program)| json!({"name": name, "version": format!("{program}: {STUB_VERSION}")})),
    );
    Value::Array(items)
}

async fn reported(
    desk: &DeskHandle,
    root: &Path,
    name: &str,
    harness_programs: BTreeMap<String, String>,
) -> Value {
    let code = issue_code(desk).await;
    let state_dir = join(desk, &code, name, root, INSTANCE)
        .await
        .expect("join the desk");
    let mut config = DaemonConfig::new(&state_dir, INSTANCE);
    config.harness_programs = harness_programs;
    let daemon = Daemon::start(config).await.expect("start the daemon");
    let online = wait_client(desk, name, true).await;
    daemon.shutdown().await.expect("shut down the daemon");
    online["harnesses"].clone()
}

async fn probe_scenarios(root: &Path, bin: &Path, official: BTreeMap<String, String>, logs: LogCapture) {
    let desk = start_desk(&root.join("desk"), INSTANCE).await;

    let all = reported(&desk, root, "c1", official.clone()).await;
    assert_eq!(all, expected(&official, &[]), "every defined harness whose program answers");

    let mut defined = official.clone();
    let (dropped, dropped_program) = defined.pop_first().expect("official defines harnesses");
    defined.insert(EXTRA.0.to_string(), EXTRA.1.to_string());
    defined.insert(BROKEN.0.to_string(), BROKEN.1.to_string());
    let changed = reported(&desk, root, "c2", defined.clone()).await;
    assert_eq!(
        changed,
        expected(&defined, &[BROKEN.1]),
        "{dropped} is not defined, so its answering {dropped_program} is not reported; {} is",
        EXTRA.0
    );
    let failed = logs.named(INSTANCE, "daemon.probe_failed");
    assert!(
        failed.iter().any(|record| {
            record["program"].as_str().is_some_and(|program| program.contains(BROKEN.1))
                && record["detail"].as_str().is_some_and(|detail| detail.contains("exited"))
        }),
        "the failing {} is logged: {failed:?}",
        BROKEN.1
    );

    let mut users: BTreeMap<&str, usize> = BTreeMap::new();
    for program in official.values() {
        *users.entry(program.as_str()).or_default() += 1;
    }
    let (shared, count) = users
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .expect("official defines harnesses");
    assert!(count > 1, "some program launches more than one harness: {official:?}");
    remove_stub(bin, shared);
    let without = reported(&desk, root, "c3", official.clone()).await;
    assert_eq!(without, expected(&official, &[shared]), "only the harnesses launched by {shared} drop out");

    desk.shutdown().await.expect("shut down the desk");
}

#[test]
fn x_7_probe_reports_the_defined_harnesses_whose_program_answers() {
    let official = defined_programs();
    assert_eq!(
        ail_cli::embedded_harness_programs().expect("the embedded official preset loads"),
        official,
        "the daemon probes the programs of the embedded definitions"
    );
    let root = temp_dir();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).expect("create the stub directory");
    let programs: BTreeSet<&str> = official.values().map(String::as_str).collect();
    for program in programs.into_iter().chain([EXTRA.1]) {
        write_stub(&bin, program, true);
    }
    write_stub(&bin, BROKEN.1, false);
    unsafe { env::set_var("PATH", &bin) };
    let logs = capture();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("start the tokio runtime")
        .block_on(probe_scenarios(root.path(), &bin, official, logs));
}
