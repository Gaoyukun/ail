mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{Daemon, DaemonConfig, DaemonHandle};
use ail_desk::DeskHandle;
use ail_testkit::{
    FaultGit, LogCapture, assert_event_contract, capture, commit_count, commit_files, contract_yaml,
    git, http_get, http_put, init_repo, set_identity, temp_dir,
};
use ail_tools::{ContentBlock, MachineDir, MachineSet, ToolCtx, ToolError};
use serde_json::{Map, Value, json};

use support::{WAIT, control, issue_code, join, start_desk_with, wait_client};

const CLIENT: &str = "c1";
const PROJECT: &str = "app";
const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
const MAIN_YAML: &str =
    "version: 1\nprojects:\n  - {name: main, kind: main}\n  - {name: app, kind: repo, client: c1}\n";
const WORKER: [&str; 3] = ["workspace_read", "workspace_write", "worktree_manage"];
const GATE_KEYS: [&str; 4] = ["id", "session_permissions", "edits_in_worktree", "expect"];
const EXPECT_KEYS: [&str; 3] = ["tool_error_prefix", "main_new_commits", "dir_exists"];
const RESUME_CASE: &str = "land-resume-after-dir-removed";

struct Stage {
    desk: DeskHandle,
    daemon: DaemonHandle,
    root: PathBuf,
    app: PathBuf,
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        Stage::open_with(root, instance, |_| {}).await
    }

    async fn open_with(root: &Path, instance: &str, configure: impl FnOnce(&mut DaemonConfig)) -> Stage {
        let desk = start_desk_with(&root.join("desk"), instance, DESK_TOML).await;
        let code = issue_code(&desk).await;
        let state_dir = join(&desk, &code, CLIENT, root, instance)
            .await
            .expect("join the desk");
        let mut config = DaemonConfig::new(&state_dir, instance);
        config.dialer = Arc::new(desk.mem_dialer());
        config.reconnect_min = Duration::from_millis(50);
        config.reconnect_max = Duration::from_millis(400);
        config.config_poll = Duration::from_millis(300);
        configure(&mut config);
        let daemon = Daemon::start(config).await.expect("start the daemon");
        wait_client(&desk, CLIENT, true).await;

        let projects = root.join(format!("projects-{CLIENT}"));
        let main = projects.join("main");
        init_repo(&main);
        commit_files(&main, &[(".ail/main.yaml", MAIN_YAML)], "main config");
        let app = projects.join(PROJECT);
        init_repo(&app);
        set_identity(&app);
        commit_files(
            &app,
            &[("README.md", "app\n"), (".gitignore", "target/\n")],
            "initial",
        );

        let stage = Stage {
            desk,
            daemon,
            root: root.to_path_buf(),
            app,
        };
        let bindings = json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] });
        let response = http_put(control(&stage.desk), "/api/cfg/harness-bindings", &bindings).await;
        assert_eq!(response.status, 200, "{}", response.body);
        let register = json!({ "client": CLIENT, "name": "main" });
        let response = http_put(control(&stage.desk), "/api/main-repo", &register).await;
        assert_eq!(response.status, 200, "{}", response.body);
        stage.wait_checkout().await;
        stage
    }

    async fn wait_checkout(&self) {
        let deadline = Instant::now() + WAIT;
        loop {
            let response = http_get(control(&self.desk), "/api/projects").await;
            let body = response.json();
            let app = body["items"]
                .as_array()
                .and_then(|items| items.iter().find(|p| p["name"] == json!(PROJECT)).cloned());
            if let Some(app) = &app
                && app["checkout"]["state"] == json!("ok")
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the app checkout is not confirmed: {} {body}",
                response.status
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn desk_db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(self.root.join("desk").join("desk.db")).expect("open desk.db");
        db.busy_timeout(Duration::from_secs(10)).expect("set busy_timeout");
        db
    }

    fn session(&self, id: &str, permissions: &[&str]) -> ToolCtx {
        self.desk_db()
            .execute(
                "INSERT INTO sessions (id, owner, role, permissions, harness, client, machine_set, interactive, cwd, \
                 status, schedulable, process_alive, created_at) \
                 VALUES (?1, 'user', 'user', ?2, 'claude', ?3, ?4, 1, '.', 'ready', 0, 0, 0)",
                rusqlite::params![id, json!(permissions).to_string(), CLIENT, "[]"],
            )
            .expect("seed the session row");
        let home = MachineDir {
            name: CLIENT.to_string(),
            cwd: ".".to_string(),
        };
        ToolCtx {
            session_id: id.to_string(),
            machine_set: MachineSet::new(home, Vec::new()).expect("one machine"),
            permissions: permissions.iter().map(|p| p.to_string()).collect::<BTreeSet<_>>(),
        }
    }

    fn worktree(&self, name: &str) -> PathBuf {
        self.root
            .join(format!("projects-{CLIENT}"))
            .join(".worktrees")
            .join(name)
            .join(PROJECT)
    }

    async fn tool(&self, ctx: &ToolCtx, args: Value) -> Result<String, ToolError> {
        let Value::Object(args) = args else {
            panic!("tool arguments are an object: {args}");
        };
        let output = self.desk.call_tool(ctx, "worktree", args).await?;
        match output.content.as_slice() {
            [ContentBlock::Text { text }] => {
                assert!(text.len() <= 2048, "the worktree tool answers within 2048 bytes: {text}");
                Ok(text.clone())
            }
            other => panic!("the worktree tool answers one text block, not {other:?}"),
        }
    }

    async fn start(&self, ctx: &ToolCtx, name: &str) -> PathBuf {
        let path = self
            .tool(ctx, json!({ "action": "start", "project": PROJECT, "name": name }))
            .await
            .unwrap_or_else(|e| panic!("start {name}: {e}"));
        assert_eq!(PathBuf::from(&path), self.worktree(name));
        assert!(Path::new(&path).is_dir(), "{path} exists");
        PathBuf::from(path)
    }

    async fn close(self) {
        self.daemon.shutdown().await.expect("shut down the daemon");
        self.desk.shutdown().await.expect("shut down the desk");
    }
}

fn worktree_row(db: &rusqlite::Connection, name: &str) -> (String, Option<String>, String) {
    db.query_row(
        "SELECT state, merged_commit, session_id FROM worktrees WHERE branch = ?1 ORDER BY id DESC LIMIT 1",
        [format!("ail/{name}")],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .expect("the worktree row")
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_3_worktree_start_commits_finish_lands_one_squash_commit() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-m1-3-worktree").await;
    let ctx = stage.session("s-m1-3", &WORKER);
    let base = git(&stage.app, &["rev-parse", "HEAD"]);
    let before = commit_count(&stage.app);

    let path = stage.start(&ctx, "feature").await;
    assert_eq!(git(&path, &["symbolic-ref", "--short", "HEAD"]), "ail/feature");
    commit_files(&path, &[("src/a.txt", "a\n")], "wip 1");
    commit_files(&path, &[("src/b.txt", "b\n")], "wip 2");
    commit_files(&path, &[("src/a.txt", "a2\n")], "wip 3");

    let commit = stage
        .tool(&ctx, json!({ "action": "finish", "name": "feature", "message": "Add the feature" }))
        .await
        .expect("finish lands the worktree");

    assert_eq!(commit_count(&stage.app), before + 1, "main gains exactly one commit");
    assert_eq!(git(&stage.app, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(&stage.app, &["rev-parse", "HEAD^"]), base);
    let message = git(&stage.app, &["log", "-1", "--format=%B"]);
    let id: i64 = stage
        .desk_db()
        .query_row("SELECT id FROM worktrees WHERE branch = 'ail/feature'", [], |row| row.get(0))
        .expect("the worktree id");
    assert_eq!(message, format!("Add the feature\n\nAil-Worktree: {id}"));
    assert_eq!(std::fs::read_to_string(stage.app.join("src/a.txt")).expect("a.txt"), "a2\n");
    assert_eq!(std::fs::read_to_string(stage.app.join("src/b.txt")).expect("b.txt"), "b\n");
    assert!(!path.exists(), "the worktree directory is deleted");
    assert!(!path.parent().expect("group dir").exists(), "the .worktrees/<name> group is deleted");
    assert_eq!(git(&stage.app, &["branch", "--list", "ail/feature"]), "", "the temp branch is deleted");
    assert_eq!(git(&stage.app, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    assert_eq!(git(&stage.app, &["status", "--porcelain"]), "", "the checkout is clean");
    assert_eq!(
        worktree_row(&stage.desk_db(), "feature"),
        ("merged".to_string(), Some(commit.clone()), "s-m1-3".to_string())
    );

    let again = stage
        .tool(&ctx, json!({ "action": "finish", "name": "feature", "message": "again" }))
        .await
        .expect_err("a landed worktree is closed");
    assert_eq!(again.code, "NOT_FOUND", "{again}");
    let missing = stage
        .tool(&ctx, json!({ "action": "finish", "name": "feature" }))
        .await
        .expect_err("finish needs a message");
    assert_eq!(missing.code, "INVALID_ARGUMENT", "{missing}");
    assert_eq!(commit_count(&stage.app), before + 1);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_1_finish_retry_resumes_the_landing_after_the_dir_was_removed() {
    let doc = contract_yaml("git/cases.yaml");
    let case = doc["cases"]
        .as_sequence()
        .expect("git/cases.yaml has cases")
        .iter()
        .find(|case| case["id"].as_str() == Some(RESUME_CASE))
        .unwrap_or_else(|| panic!("git/cases.yaml has no case {RESUME_CASE}"));
    let step = case["fault"]["fail_after"].as_str().expect("the case fails after a step");
    let fault = Arc::new(FaultGit::fail_after(step));
    let injected = fault.clone();
    let root = temp_dir();
    let stage = Stage::open_with(root.path(), "dev-e04-1-resume", move |config| config.git = injected).await;
    let ctx = stage.session("s-resume", &WORKER);
    let before = commit_count(&stage.app);

    let path = stage.start(&ctx, "resumed").await;
    commit_files(&path, &[("src/r1.txt", "r1\n")], "wip 1");
    commit_files(&path, &[("src/r2.txt", "r2\n")], "wip 2");
    let finish = json!({ "action": "finish", "name": "resumed", "message": "Resume it" });
    let first = stage.tool(&ctx, finish.clone()).await;
    assert!(fault.fired(), "the {step} fault fired");
    assert!(!path.exists(), "the first landing removed the worktree directory");
    assert_eq!(worktree_row(&stage.desk_db(), "resumed").0, "active");
    let second = stage.tool(&ctx, finish).await;

    let expect = case["expect"].as_mapping().expect("the case has expect");
    for (key, want) in expect {
        let key = key.as_str().expect("expect keys are text");
        match key {
            "first" => {
                let err = first.as_ref().expect_err("the first finish is interrupted");
                assert_eq!(Some(err.code.as_str()), want.as_str(), "{err}");
            }
            "second" => {
                assert_eq!(want.as_str(), Some("ok"));
                let commit = second.as_ref().expect("the second finish resumes the landing");
                assert_eq!(commit, &git(&stage.app, &["rev-parse", "HEAD"]));
            }
            "main_new_commits" => {
                assert_eq!(Some(commit_count(&stage.app) - before), want.as_u64(), "{second:?}");
            }
            "branch_exists" => {
                let listed = git(&stage.app, &["branch", "--list", "ail/resumed"]);
                assert_eq!(Some(!listed.is_empty()), want.as_bool(), "{listed}");
            }
            "dir_exists" => assert_eq!(Some(path.exists()), want.as_bool()),
            other => panic!("{RESUME_CASE}: unknown expect key {other}"),
        }
    }
    let commit = second.expect("the second finish resumes the landing");
    assert_eq!(
        worktree_row(&stage.desk_db(), "resumed"),
        ("merged".to_string(), Some(commit), "s-resume".to_string())
    );
    assert_eq!(git(&stage.app, &["status", "--porcelain"]), "", "the checkout is clean");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_5_finish_gate_follows_spec_write() {
    let doc = contract_yaml("git/cases.yaml");
    let cases = doc["gate_cases"].as_sequence().expect("git/cases.yaml has gate_cases");
    assert!(!cases.is_empty());
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e04-5-gate").await;
    for case in cases {
        let keys = case.as_mapping().expect("a gate case is a mapping");
        for key in keys.keys() {
            let key = key.as_str().expect("gate case keys are text");
            assert!(GATE_KEYS.contains(&key), "unknown gate case key {key}");
        }
        let id = case["id"].as_str().expect("gate case id");
        let permissions: Vec<&str> = case["session_permissions"]
            .as_sequence()
            .expect("session_permissions")
            .iter()
            .map(|p| p.as_str().expect("permission names are text"))
            .collect();
        let edits: Vec<(&str, String)> = case["edits_in_worktree"]
            .as_sequence()
            .expect("edits_in_worktree")
            .iter()
            .map(|path| (path.as_str().expect("edit paths are text"), format!("edited by {id}\n")))
            .collect();
        let edits: Vec<(&str, &str)> = edits.iter().map(|(path, text)| (*path, text.as_str())).collect();

        let ctx = stage.session(&format!("s-{id}"), &permissions);
        let path = stage.start(&ctx, id).await;
        commit_files(&path, &edits, &format!("edit for {id}"));
        let before = commit_count(&stage.app);
        let finished = stage
            .tool(&ctx, json!({ "action": "finish", "project": PROJECT, "name": id, "message": format!("Land {id}") }))
            .await;

        let expect = case["expect"].as_mapping().expect("gate case expect");
        for (key, want) in expect {
            let key = key.as_str().expect("expect keys are text");
            match key {
                "tool_error_prefix" => {
                    let prefix = want.as_str().expect("tool_error_prefix is text");
                    let err = finished.as_ref().expect_err(id);
                    assert!(err.to_string().starts_with(prefix), "{id}: {err}");
                }
                "main_new_commits" => {
                    let want = want.as_u64().expect("main_new_commits is a count");
                    assert_eq!(commit_count(&stage.app) - before, want, "{id}: {finished:?}");
                    if want == 1 {
                        assert_eq!(finished.as_deref().ok(), Some(git(&stage.app, &["rev-parse", "HEAD"]).as_str()), "{id}");
                    }
                }
                "dir_exists" => {
                    let want = want.as_bool().expect("dir_exists is a flag");
                    assert_eq!(path.is_dir(), want, "{id}: {finished:?}");
                }
                other => panic!("{id}: unknown expect key {other}; known: {EXPECT_KEYS:?}"),
            }
        }
        assert_eq!(git(&stage.app, &["status", "--porcelain"]), "", "{id}: the checkout stays clean");
    }
    stage.close().await;
}

fn one(logs: &LogCapture, instance: &str, event: &str, field: &str, value: &Value) -> Map<String, Value> {
    let deadline = Instant::now() + WAIT;
    loop {
        let records = logs.named(instance, event);
        if let Some(record) = records.iter().find(|record| record.get(field) == Some(value)) {
            assert_event_contract(record, event);
            return record.clone();
        }
        assert!(Instant::now() < deadline, "no {event} with {field} = {value}: {records:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_worktree_events_are_logged() {
    let logs = capture();
    let instance = "dev-x2-worktree-events";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    let ctx = stage.session("s-x2", &WORKER);
    let base = git(&stage.app, &["rev-parse", "HEAD"]);

    let path = stage.start(&ctx, "logged").await;
    let created = one(&logs, instance, "worktree.created", "name", &json!("logged"));
    assert_eq!(created["project"], json!(PROJECT));
    assert_eq!(created["path"], json!(path.to_string_lossy()));
    assert_eq!(created["base"], json!(base));
    commit_files(&path, &[("src/logged.txt", "logged\n")], "logged");
    let commit = stage
        .tool(&ctx, json!({ "action": "finish", "name": "logged", "message": "Log it" }))
        .await
        .expect("finish");
    let landed = one(&logs, instance, "worktree.landed", "name", &json!("logged"));
    assert_eq!(
        (&landed["project"], &landed["commit"], &landed["dir_removed"], &landed["branch_deleted"]),
        (&json!(PROJECT), &json!(commit), &json!(true), &json!(true))
    );

    let dropped = stage.start(&ctx, "dropped").await;
    commit_files(&dropped, &[("src/dropped.txt", "dropped\n")], "dropped");
    stage
        .tool(&ctx, json!({ "action": "drop", "name": "dropped" }))
        .await
        .expect("drop");
    assert!(!dropped.exists(), "drop deletes the worktree directory");
    assert_eq!(git(&stage.app, &["branch", "--list", "ail/dropped"]), "");
    let discarded = one(&logs, instance, "worktree.discarded", "name", &json!("dropped"));
    assert_eq!(
        (&discarded["project"], &discarded["dir_removed"], &discarded["branch_deleted"]),
        (&json!(PROJECT), &json!(true), &json!(true))
    );
    assert_eq!(worktree_row(&stage.desk_db(), "dropped").0, "dropped");

    let denied = stage.start(&ctx, "denied").await;
    commit_files(&denied, &[(".ail/spec/architecture.md", "denied\n")], "touch the spec");
    let err = stage
        .tool(&ctx, json!({ "action": "finish", "name": "denied", "message": "Touch the spec" }))
        .await
        .expect_err("the spec gate refuses");
    assert_eq!(err.code, "SPEC_WRITE_DENIED", "{err}");
    let rejected = one(&logs, instance, "worktree.rejected", "name", &json!("denied"));
    assert_eq!(
        (&rejected["project"], &rejected["code"]),
        (&json!(PROJECT), &json!("SPEC_WRITE_DENIED"))
    );
    assert_eq!(worktree_row(&stage.desk_db(), "denied").0, "active");
    stage.close().await;
}
