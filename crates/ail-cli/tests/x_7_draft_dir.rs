mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::world::{World, script_plugin};

const CLIENT: &str = "c1";
const PREPARED_HARNESS: &str = "antigravity";

fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|e| panic!("resolve {}: {e}", path.display()))
}

fn porcelain(dir: &Path) -> String {
    let output = Command::new("git")
        .args(["status", "--porcelain", "--ignored"])
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("git status in {}: {e}", dir.display()));
    assert!(
        output.status.success(),
        "git status in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git status prints UTF-8")
}

fn session_new_cwds(root: &Path) -> Vec<String> {
    let log = root.join(format!("agents-{CLIENT}")).join("mock-agent.wire.jsonl");
    fs::read_to_string(&log)
        .unwrap_or_else(|e| panic!("read {}: {e}", log.display()))
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("a wire log frame {line}: {e}")))
        .filter(|frame| frame["method"] == json!("session/new"))
        .map(|frame| frame["params"]["cwd"].as_str().unwrap_or_else(|| panic!("session/new has no cwd: {frame}")).to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn x_7_a_project_session_prepares_and_starts_its_harness_in_the_draft_dir_not_the_checkout() {
    let root = temp_dir();
    let root = root.path();
    let world = World::open(root, "dev-x7-draft-dir", &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin("x7", 0)).await;
    let checkout = world.projects(CLIENT).join("app");

    let (status, created) = world
        .post(
            "/api/sessions",
            json!({ "client": CLIENT, "harness": PREPARED_HARNESS, "permissions": [], "project": "app" }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let id = created["session_id"].as_str().expect("session id").to_string();
    let detail = world
        .wait_get(&format!("/api/sessions/{id}"), "the project session opens", |status, body| {
            status == 200 && body["status"] == json!("ready")
        })
        .await;
    let cwd = detail["cwd"].as_str().unwrap_or_else(|| panic!("no cwd: {detail}"));
    assert_eq!(real(Path::new(cwd)), real(&checkout), "the session works in the checkout: {detail}");

    let draft = root.join(format!("state-{CLIENT}")).join("sessions").join(&id);
    assert!(draft.join(".agents").join("hooks.json").is_file(), "session_files land in {}", draft.display());
    assert!(draft.join(".git").is_dir(), "git_init_cwd runs in {}", draft.display());
    let cwds = session_new_cwds(root);
    assert_eq!(cwds.len(), 1, "{cwds:?}");
    assert_eq!(real(Path::new(&cwds[0])), real(&draft), "session/new carries the draft dir");

    assert!(!checkout.join(".agents").exists(), "nothing is prepared in the checkout");
    assert_eq!(porcelain(&checkout), "", "the checkout stays clean");

    world.close().await;
}
