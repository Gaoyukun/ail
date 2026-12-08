mod support;

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use ail_config::{HarnessBinding, Official};
use ail_desk::DeskHandle;
use ail_testkit::{commit_files, git, http_get, http_put, http_send, init_repo, repo_root, set_identity, temp_dir};
use serde_json::{Value, json};
use tokio::net::TcpStream;

use support::{WAIT, control, start_desk_with};

const DESK_TOML: &str = "[listen]\ncontrol = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
const INSTANCE: &str = "dev-x8-ops-scripts";
const CLIENT: &str = "c1";
const TASK: &str = "# sample\n\n## 目标与验收\n\nok\n\n## 决策与依据\n\nok\n\n## 现状\n\nsee [the spec](../../spec/index.md)\n";

struct Ran {
    code: i32,
    stdout: String,
    stderr: String,
}

async fn script(name: &str, args: Vec<String>) -> Ran {
    let path = repo_root().join("official").join("scripts").join(name);
    let python = if cfg!(windows) { "python" } else { "python3" };
    let output = tokio::task::spawn_blocking(move || Command::new(python).arg(&path).args(&args).output())
        .await
        .expect("the script task")
        .unwrap_or_else(|e| panic!("run {python} {name}: {e}"));
    Ran {
        code: output.status.code().expect("the script exited normally"),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn arg(path: &Path) -> String {
    path.display().to_string()
}

fn official_bindings() -> Vec<HarnessBinding> {
    let official = Official::embedded().expect("embedded official");
    let doc: serde_yaml::Value = serde_yaml::from_slice(&official.files()["bindings.yaml"]).expect("bindings.yaml");
    serde_yaml::from_value(doc["items"].clone()).expect("binding items")
}

async fn bindings(desk: &DeskHandle) -> Vec<HarnessBinding> {
    let response = http_get(control(desk), "/api/cfg/harness-bindings").await;
    assert_eq!(response.status, 200, "{}", response.body);
    let mut items: Vec<HarnessBinding> = serde_json::from_value(response.json()["items"].clone()).expect("items");
    items.sort_by(|a, b| a.key.cmp(&b.key));
    items
}

async fn put_bindings(desk: &DeskHandle, items: Value) {
    let response = http_put(control(desk), "/api/cfg/harness-bindings", &json!({ "items": items })).await;
    assert_eq!(response.status, 200, "{}", response.body);
}

async fn journal(desk: &DeskHandle, summary: &str) {
    let addr = control(desk);
    let stream = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    let body = json!({ "summary": summary, "detail": { "by": "x_8" } }).to_string();
    let headers = [("Content-Type", "application/json")];
    let response = http_send(stream, &addr.to_string(), "POST", "/api/journal", &headers, body.as_bytes()).await;
    assert_eq!(response.status, 200, "{}", response.body);
}

async fn wait_unlocked(lock: &Path) {
    let deadline = Instant::now() + WAIT;
    loop {
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock)
            .map_err(|e| e.to_string())
            .and_then(|file| file.try_lock().map_err(|e| e.to_string()));
        match held {
            Ok(()) => return,
            Err(e) => assert!(Instant::now() < deadline, "{} is still held after {WAIT:?}: {e}", lock.display()),
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

fn worktree(projects: &Path, name: &str) -> PathBuf {
    let path = projects.join(".worktrees").join(name).join("app");
    git(
        &projects.join("app"),
        &["worktree", "add", "--quiet", "-b", &format!("ail/{name}"), &arg(&path)],
    );
    path
}

fn mark_active(data: &Path, name: &str) {
    let db = rusqlite::Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch("PRAGMA foreign_keys = OFF;").expect("foreign keys off");
    db.execute(
        "INSERT INTO worktrees (client, path, project, branch, workflow_id, session_id, task_id, state, merged_commit, \
         created_at, closed_at) VALUES (?1, ?2, 'app', ?3, NULL, 's_x8', NULL, 'active', NULL, 0, NULL)",
        rusqlite::params![CLIENT, format!(".worktrees/{name}/app"), format!("ail/{name}")],
    )
    .expect("an active worktree row");
}

async fn orphans(root: &Path, data: &Path) {
    let projects = root.join("projects");
    let repo = projects.join("app");
    init_repo(&repo);
    set_identity(&repo);
    commit_files(&repo, &[("README.md", "app\n")], "init");
    let stale = worktree(&projects, "stale");
    let live = worktree(&projects, "live");
    mark_active(data, "live");
    let active = root.join("active.json");
    let listed = script("orphan_worktrees.py", vec!["list-active".into(), "--data-dir".into(), arg(data), "--out".into(), arg(&active)]).await;
    assert_eq!(listed.code, 0, "{}{}", listed.stdout, listed.stderr);
    let rows: Value = serde_json::from_str(&fs::read_to_string(&active).expect("active.json")).expect("JSON");
    assert_eq!(rows["active"], json!([{ "client": CLIENT, "path": ".worktrees/live/app" }]), "{rows}");
    let scan = |source: Vec<String>, delete: bool| {
        let mut args = vec!["scan".into(), "--projects-dir".into(), arg(&projects), "--client".into(), CLIENT.into()];
        args.extend(source);
        if delete {
            args.push("--delete".into());
        }
        script("orphan_worktrees.py", args)
    };
    let looked = scan(vec!["--active".into(), arg(&active)], false).await;
    assert_eq!(looked.code, 0, "{}{}", looked.stdout, looked.stderr);
    let orphan_lines: Vec<&str> = looked.stdout.lines().filter(|line| line.starts_with("orphan ")).collect();
    assert_eq!(orphan_lines.len(), 1, "{}", looked.stdout);
    assert!(orphan_lines[0].contains("stale"), "{}", looked.stdout);
    assert!(stale.is_dir() && live.is_dir(), "listing deletes nothing");
    let deleted = scan(vec!["--data-dir".into(), arg(data)], true).await;
    assert_eq!(deleted.code, 0, "{}{}", deleted.stdout, deleted.stderr);
    assert!(!stale.exists() && !projects.join(".worktrees").join("stale").exists(), "{}", deleted.stdout);
    assert!(live.is_dir(), "the active worktree stays");
    let remaining = git(&repo, &["worktree", "list", "--porcelain"]);
    assert!(!remaining.contains("stale") && remaining.contains("live"), "{remaining}");
    assert!(git(&repo, &["branch", "--list", "ail/stale"]).contains("ail/stale"), "the branch is kept");
}

fn ail_project(root: &Path) -> PathBuf {
    let project = root.join("checked");
    fs::create_dir_all(project.join(".ail").join("spec")).expect("spec dir");
    fs::create_dir_all(project.join(".ail").join("tasks").join("261205-sample")).expect("task dir");
    fs::write(project.join(".ail").join("spec").join("index.md"), "# Spec\n").expect("index.md");
    fs::write(project.join(".ail").join("tasks").join("261205-sample").join("task.md"), TASK).expect("task.md");
    project
}

async fn static_check(root: &Path) {
    let project = ail_project(root);
    let clean = script("ail_check.py", vec!["--project".into(), arg(&project)]).await;
    assert_eq!(clean.code, 0, "{}{}", clean.stdout, clean.stderr);
    let task = project.join(".ail").join("tasks").join("261205-sample").join("task.md");
    fs::write(&task, "# sample\n\n## 现状\n\n[gone](missing.md) and .ail/tasks/261204-other/notes.md\n").expect("break task.md");
    fs::create_dir_all(project.join(".ail").join("tasks").join("Bad_Name")).expect("bad task dir");
    let broken = script("ail_check.py", vec!["--project".into(), arg(&project)]).await;
    assert_eq!(broken.code, 1, "{}{}", broken.stdout, broken.stderr);
    for rule in [": sections:", ": link:", ": foreign-path:", ": task-id:", ": task-record:"] {
        assert!(broken.stdout.contains(rule), "{rule} in {}", broken.stdout);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_8_ops_scripts_run_against_a_temporary_desk() {
    let root = temp_dir();
    let root = root.path();
    let data = root.join("desk");
    let desk = start_desk_with(&data, INSTANCE, DESK_TOML).await;
    let mut official = official_bindings();
    official.sort_by(|a, b| a.key.cmp(&b.key));
    put_bindings(&desk, serde_json::to_value(&official).expect("bindings JSON")).await;
    assert_eq!(bindings(&desk).await, official);

    for summary in ["x8 first note", "x8 second note", "x8 third note"] {
        journal(&desk, summary).await;
    }
    let md = root.join("journal.md");
    let desk_url = format!("http://{}", control(&desk));
    let exported = script("journal_export.py", vec!["--desk".into(), desk_url.clone(), "--out".into(), arg(&md)]).await;
    assert_eq!(exported.code, 0, "{}{}", exported.stdout, exported.stderr);
    let text = fs::read_to_string(&md).expect("journal.md");
    assert!(text.starts_with("# Journal\n"), "{text}");
    let first = text.find("x8 first note").expect("first note exported");
    let third = text.find("x8 third note").expect("third note exported");
    assert!(first < third && text.contains("x8 second note") && text.contains("\"by\": \"x_8\""), "{text}");
    let again = script("journal_export.py", vec!["--desk".into(), desk_url, "--out".into(), arg(&md)]).await;
    assert_eq!(again.code, 1, "an existing file is not overwritten: {}", again.stdout);

    orphans(root, &data).await;

    let snapshot = root.join("cfg-snap.db");
    let saved = script("cfg_snapshot.py", vec!["export".into(), "--data-dir".into(), arg(&data), "--out".into(), arg(&snapshot)]).await;
    assert_eq!(saved.code, 0, "{}{}", saved.stdout, saved.stderr);
    assert!(snapshot.is_file());
    let import = || script("cfg_snapshot.py", vec!["import".into(), "--data-dir".into(), arg(&data), "--from".into(), arg(&snapshot)]);
    let refused = import().await;
    assert_eq!(refused.code, 1, "{}{}", refused.stdout, refused.stderr);
    assert!(refused.stderr.contains("stop it before importing"), "{}", refused.stderr);
    put_bindings(&desk, json!([{ "scope": "tier", "key": "default", "harness": "claude" }])).await;
    assert_eq!(bindings(&desk).await.len(), 1);
    desk.shutdown().await.expect("shut down the desk");
    wait_unlocked(&data.join("desk.lock")).await;

    let restored = import().await;
    assert_eq!(restored.code, 0, "{}{}", restored.stdout, restored.stderr);
    let backups: Vec<String> = fs::read_dir(data.join("backups"))
        .expect("backups/")
        .map(|entry| entry.expect("a backup").file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("cfg.db.import."))
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    let desk = start_desk_with(&data, INSTANCE, DESK_TOML).await;
    assert_eq!(bindings(&desk).await, official, "the restarted desk serves the imported cfg.db");
    desk.shutdown().await.expect("shut down the desk");

    static_check(root).await;
}
