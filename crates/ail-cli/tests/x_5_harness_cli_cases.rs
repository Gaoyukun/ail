use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use ail_testkit::{contract_yaml, temp_dir};
use serde_yaml::Value;

const TIMEOUT: Duration = Duration::from_secs(30);
const OWN_ENV: [&str; 6] = [
    "AIL_MCP_ENDPOINT",
    "AIL_SESSION_AUTH",
    "AIL_ALLOW_READ_TOOL",
    "AIL_ALLOW_READ_DIR",
    "AIL_ALLOW_MCP_SERVER",
    "AIL_ALLOW_TOOLS",
];

fn cases() -> Vec<(String, Value)> {
    let doc = contract_yaml("cli/commands.yaml");
    let cases: Vec<(String, Value)> = doc["cases"]
        .as_sequence()
        .expect("cases list")
        .iter()
        .map(|case| (case["id"].as_str().expect("case id").to_string(), case.clone()))
        .filter(|(id, _)| id == "mcp-requires-env" || id.starts_with("hook-deny-"))
        .collect();
    assert!(
        cases.iter().any(|(id, _)| id == "mcp-requires-env")
            && cases.iter().filter(|(id, _)| id.starts_with("hook-deny-")).count() >= 7,
        "commands.yaml lost cases of this test: {:?}",
        cases.iter().map(|(id, _)| id).collect::<Vec<_>>()
    );
    cases
}

fn text(value: &Value, tmp: &str) -> String {
    value.as_str().expect("a text value").replace("{tmp}", tmp)
}

#[cfg(unix)]
fn dir_link(from: &Path, to: &Path) {
    std::os::unix::fs::symlink(to, from)
        .unwrap_or_else(|e| panic!("link {} -> {}: {e}", from.display(), to.display()));
}

#[cfg(windows)]
fn dir_link(from: &Path, to: &Path) {
    let native = |path: &Path| path.to_str().expect("UTF-8 path").replace('/', "\\");
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(native(from))
        .arg(native(to))
        .output()
        .expect("run mklink");
    assert!(made.status.success(), "mklink /J: {made:?}");
}

fn setup(id: &str, setup: &Value, tmp: &str) {
    for (key, value) in setup.as_mapping().expect("setup mapping") {
        match key.as_str().expect("setup key") {
            "files" => {
                for file in value.as_sequence().expect("files list") {
                    let path = text(file, tmp);
                    let path = Path::new(&path);
                    fs::create_dir_all(path.parent().expect("file parent")).expect("file parent dir");
                    fs::write(path, b"x").unwrap_or_else(|e| panic!("{id}: write {}: {e}", path.display()));
                }
            }
            "dir_link" => {
                let from = text(&value["from"], tmp);
                let from = Path::new(&from);
                fs::create_dir_all(from.parent().expect("link parent")).expect("link parent dir");
                dir_link(from, Path::new(&text(&value["to"], tmp)));
            }
            other => panic!("{id}: setup {other} is not supported by this test"),
        }
    }
}

fn run(id: &str, command: &mut Command, stdin: Option<String>) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{id}: spawn ail: {e}"));
    let mut pipe = child.stdin.take().expect("piped stdin");
    if let Some(stdin) = stdin {
        pipe.write_all(stdin.as_bytes()).expect("write stdin");
    }
    drop(pipe);
    let (done, finished) = mpsc::channel();
    thread::spawn(move || done.send(child.wait_with_output()));
    finished
        .recv_timeout(TIMEOUT)
        .unwrap_or_else(|_| panic!("{id}: ail did not exit within {TIMEOUT:?}"))
        .expect("wait for ail")
}

fn json_contains(actual: &serde_json::Value, expected: &serde_json::Value) -> bool {
    match (actual, expected) {
        (serde_json::Value::Object(actual), serde_json::Value::Object(expected)) => expected
            .iter()
            .all(|(key, want)| actual.get(key).is_some_and(|have| json_contains(have, want))),
        _ => actual == expected,
    }
}

fn run_case(id: &str, case: &Value) {
    let root = temp_dir();
    let tmp = root
        .path()
        .to_str()
        .expect("UTF-8 temp path")
        .replace('\\', "/");
    if let Some(spec) = case.get("setup") {
        setup(id, spec, &tmp);
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_ail"));
    for arg in case["argv"].as_sequence().expect("argv list") {
        command.arg(text(arg, &tmp));
    }
    for name in OWN_ENV {
        command.env_remove(name);
    }
    for name in case.get("env_remove").and_then(Value::as_sequence).into_iter().flatten() {
        command.env_remove(name.as_str().expect("variable name"));
    }
    for (name, value) in case.get("env").and_then(Value::as_mapping).into_iter().flatten() {
        command.env(name.as_str().expect("variable name"), text(value, &tmp));
    }
    let output = run(id, &mut command, case.get("stdin").map(|stdin| text(stdin, &tmp)));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let expect = &case["expect"];
    let exit = expect["exit"].as_i64().expect("expected exit code");
    assert_eq!(
        output.status.code().map(i64::from),
        Some(exit),
        "{id}: stdout {stdout:?}, stderr {stderr:?}"
    );
    if let Some(needle) = expect.get("stderr_contains") {
        let needle = needle.as_str().expect("needle text");
        assert!(stderr.contains(needle), "{id}: stderr lacks {needle:?}: {stderr}");
    }
    if let Some(want) = expect.get("stdout_json_contains") {
        let want = serde_json::to_value(want).expect("expected JSON");
        let got: serde_json::Value = serde_json::from_str(stdout.trim())
            .unwrap_or_else(|e| panic!("{id}: stdout is not JSON ({e}): {stdout:?}"));
        assert!(json_contains(&got, &want), "{id}: {got} does not contain {want}");
    }
}

#[test]
fn x_5_contract_mcp_and_hook_deny_cases() {
    for (id, case) in cases() {
        run_case(&id, &case);
    }
}
