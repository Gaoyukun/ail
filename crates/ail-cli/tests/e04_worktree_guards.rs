mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{Daemon, DaemonConfig, DaemonHandle};
use ail_desk::DeskHandle;
use ail_testkit::{
    FaultGit, LogCapture, assert_event_contract, capture, commit_count, commit_files, contract_yaml, git, http_get,
    http_put, init_repo, set_identity, temp_dir, write_files,
};
use ail_tools::{ContentBlock, MachineDir, MachineSet, ToolCtx, ToolError};
use serde_json::{Map, Value, json};
use serde_yaml::Value as Yaml;

use support::{WAIT, control, issue_code, join, start_desk_with, wait_client};

const CLIENT: &str = "c1";
const PROJECT: &str = "app";
const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
const MAIN_YAML: &str =
    "version: 1\nprojects:\n  - {name: main, kind: main}\n  - {name: app, kind: repo, client: c1}\n";
const WORKER: [&str; 3] = ["workspace_read", "workspace_write", "worktree_manage"];
const OWNERSHIP_KEYS: [&str; 4] = ["id", "opened_by", "action", "expect"];
const RESUME_KEYS: [&str; 5] = ["id", "fault", "commits_in_worktree", "between", "expect"];
const REJECTED: &str = "worktree.rejected";

struct Stage {
    desk: DeskHandle,
    daemon: DaemonHandle,
    root: PathBuf,
    app: PathBuf,
}

impl Stage {
    async fn open(root: &Path, instance: &str, fault: Option<Arc<FaultGit>>) -> Stage {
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
        if let Some(fault) = fault {
            config.git = fault;
        }
        let daemon = Daemon::start(config).await.expect("start the daemon");
        wait_client(&desk, CLIENT, true).await;

        let projects = root.join(format!("projects-{CLIENT}"));
        let main = projects.join("main");
        init_repo(&main);
        commit_files(&main, &[(".ail/main.yaml", MAIN_YAML)], "main config");
        let app = projects.join(PROJECT);
        init_repo(&app);
        set_identity(&app);
        commit_files(&app, &[("README.md", "app\n"), (".gitignore", "target/\n")], "initial");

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
            let confirmed = body["items"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|p| p["name"] == json!(PROJECT) && p["checkout"]["state"] == json!("ok"))
            });
            if confirmed {
                return;
            }
            assert!(Instant::now() < deadline, "the app checkout is not confirmed: {} {body}", response.status);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn desk_db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(self.root.join("desk").join("desk.db")).expect("open desk.db");
        db.busy_timeout(Duration::from_secs(10)).expect("set busy_timeout");
        db.execute_batch("PRAGMA foreign_keys = ON").expect("enforce foreign keys");
        db
    }

    fn session(&self, id: &str) -> ToolCtx {
        self.desk_db()
            .execute(
                "INSERT INTO sessions (id, owner, role, permissions, harness, client, machine_set, interactive, cwd, \
                 status, schedulable, process_alive, created_at) \
                 VALUES (?1, 'user', 'user', ?2, 'claude', ?3, ?4, 1, '.', 'ready', 0, 0, 0)",
                rusqlite::params![id, json!(WORKER).to_string(), CLIENT, "[]"],
            )
            .expect("seed the session row");
        let home = MachineDir {
            name: CLIENT.to_string(),
            cwd: ".".to_string(),
        };
        ToolCtx {
            session_id: id.to_string(),
            machine_set: MachineSet::new(home, Vec::new()).expect("one machine"),
            permissions: WORKER.iter().map(|p| p.to_string()).collect::<BTreeSet<_>>(),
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
            [ContentBlock::Text { text }] => Ok(text.clone()),
            other => panic!("the worktree tool answers one text block, not {other:?}"),
        }
    }

    async fn start(&self, ctx: &ToolCtx, name: &str) -> PathBuf {
        let path = self
            .tool(ctx, json!({ "action": "start", "project": PROJECT, "name": name }))
            .await
            .unwrap_or_else(|e| panic!("start {name}: {e}"));
        assert_eq!(PathBuf::from(&path), self.worktree(name));
        PathBuf::from(path)
    }

    fn workflow_worktree(&self, name: &str) -> PathBuf {
        let path = self.worktree(name);
        let branch = format!("ail/{name}");
        git(
            &self.app,
            &["worktree", "add", "--quiet", "-b", &branch, path.to_str().expect("UTF-8 path"), "main"],
        );
        let (goal, workflow) = (format!("g-{name}"), format!("w-{name}"));
        let db = self.desk_db();
        db.execute(
            "INSERT INTO goals (id, kind, title, state, created_at) VALUES (?1, 'Story', 'goal', 'running', 0)",
            [&goal],
        )
        .expect("seed the goal");
        db.execute(
            "INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, \
             budget_exempt, title, request, state, created_at) \
             VALUES (?1, ?2, ?3, 'worker', 'execute', 'implement', 'official/implement', 'none', 1, 'work', 'work', 'running', 0)",
            rusqlite::params![workflow, goal, PROJECT],
        )
        .expect("seed the workflow");
        db.execute(
            "INSERT INTO worktrees (client, path, project, branch, workflow_id, session_id, task_id, state, merged_commit, \
             created_at, closed_at) VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, 'active', NULL, 0, NULL)",
            rusqlite::params![CLIENT, format!(".worktrees/{name}/{PROJECT}"), PROJECT, branch, workflow],
        )
        .expect("seed the workflow's worktree row");
        path
    }

    fn row_state(&self, name: &str) -> String {
        self.desk_db()
            .query_row(
                "SELECT state FROM worktrees WHERE branch = ?1 ORDER BY id DESC LIMIT 1",
                [format!("ail/{name}")],
                |row| row.get(0),
            )
            .expect("the worktree row")
    }

    fn branch_head(&self, name: &str) -> Option<String> {
        let listed = git(&self.app, &["branch", "--list", &format!("ail/{name}")]);
        (!listed.is_empty()).then(|| git(&self.app, &["rev-parse", &format!("refs/heads/ail/{name}")]))
    }

    async fn close(self) {
        self.daemon.shutdown().await.expect("shut down the daemon");
        self.desk.shutdown().await.expect("shut down the desk");
    }
}

fn keys(case: &Yaml, known: &[&str]) -> String {
    let id = case["id"].as_str().expect("a case has an id").to_string();
    for key in case.as_mapping().expect("a case is a mapping").keys() {
        let key = key.as_str().expect("case keys are text");
        assert!(known.contains(&key), "{id}: unknown key {key}; known: {known:?}");
    }
    id
}

fn flag(want: &Yaml, key: &str, id: &str) -> bool {
    want.as_bool().unwrap_or_else(|| panic!("{id}: {key} is a flag"))
}

fn rejected_record(logs: &LogCapture, instance: &str, name: &str, code: &str) -> Map<String, Value> {
    let deadline = Instant::now() + WAIT;
    loop {
        let records = logs.named(instance, REJECTED);
        if let Some(record) = records
            .iter()
            .find(|record| record.get("name") == Some(&json!(name)) && record.get("code") == Some(&json!(code)))
        {
            assert_event_contract(record, REJECTED);
            assert_eq!(record["project"], json!(PROJECT), "{record:?}");
            return record.clone();
        }
        assert!(Instant::now() < deadline, "no {REJECTED} for {name} with code {code}: {records:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_4_finish_and_drop_only_take_the_callers_own_worktree() {
    let doc = contract_yaml("git/cases.yaml");
    let cases = doc["ownership_cases"]
        .as_sequence()
        .expect("git/cases.yaml has ownership_cases");
    assert_eq!(cases.len(), 5, "ownership_cases has five cases");
    let logs = capture();
    let instance = "dev-e04-4-guards";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance, None).await;
    let caller = stage.session("s-caller");
    let another = stage.session("s-another");

    for case in cases {
        let id = keys(case, &OWNERSHIP_KEYS);
        let path = match case["opened_by"].as_str() {
            Some("caller") => stage.start(&caller, &id).await,
            Some("another_session") => stage.start(&another, &id).await,
            Some("workflow") => stage.workflow_worktree(&id),
            other => panic!("{id}: unknown opened_by {other:?}"),
        };
        let file = format!("src/{id}.txt");
        commit_files(&path, &[(file.as_str(), "guarded\n")], &format!("work on {id}"));
        let before = commit_count(&stage.app);
        let head_before = stage.branch_head(&id);
        let args = match case["action"].as_str() {
            Some("finish") => json!({ "action": "finish", "name": id, "message": format!("Land {id}") }),
            Some("drop") => json!({ "action": "drop", "name": id }),
            other => panic!("{id}: unknown action {other:?}"),
        };
        let done = stage.tool(&caller, args).await;

        for (key, want) in case["expect"].as_mapping().expect("an ownership case has expect") {
            let key = key.as_str().expect("expect keys are text");
            match key {
                "tool_error_prefix" => {
                    let prefix = want.as_str().expect("tool_error_prefix is text");
                    let err = done.as_ref().expect_err(&id);
                    assert!(err.to_string().starts_with(prefix), "{id}: {err}");
                    rejected_record(&logs, instance, &id, &err.code);
                    assert_eq!(stage.branch_head(&id), head_before, "{id}: the branch did not move");
                }
                "main_new_commits" => {
                    let want = want.as_u64().expect("main_new_commits is a count");
                    assert_eq!(commit_count(&stage.app) - before, want, "{id}: {done:?}");
                    if want == 1 {
                        let head = git(&stage.app, &["rev-parse", "HEAD"]);
                        assert_eq!(done.as_deref().ok(), Some(head.as_str()), "{id}");
                    }
                }
                "dir_exists" => assert_eq!(path.is_dir(), flag(want, key, &id), "{id}: {done:?}"),
                "branch_exists" => {
                    assert_eq!(stage.branch_head(&id).is_some(), flag(want, key, &id), "{id}: {done:?}")
                }
                "row_state" => assert_eq!(Some(stage.row_state(&id).as_str()), want.as_str(), "{id}: {done:?}"),
                other => panic!("{id}: unknown expect key {other}"),
            }
        }
        assert_eq!(git(&stage.app, &["status", "--porcelain"]), "", "{id}: the checkout stays clean");
    }
    stage.close().await;
}

fn between(dir: &Path, steps: &Yaml, id: &str) {
    for step in steps.as_sequence().unwrap_or_else(|| panic!("{id}: between is a list")) {
        let step = step.as_mapping().unwrap_or_else(|| panic!("{id}: a between step is a mapping"));
        assert_eq!(step.len(), 1, "{id}: a between step has one key: {step:?}");
        let (key, value) = step.iter().next().expect("one key");
        match key.as_str() {
            Some("write") => {
                let file = value.as_str().unwrap_or_else(|| panic!("{id}: write names a path"));
                write_files(dir, &[(file, "written between the finishes\n")]);
            }
            Some("commit") => {
                assert_eq!(value.as_bool(), Some(true), "{id}: commit: true");
                git(dir, &["add", "--all"]);
                git(dir, &["commit", "--quiet", "-m", "between the finishes"]);
            }
            other => panic!("{id}: unknown between step {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_1_finish_retry_keeps_changes_made_after_the_landing() {
    let doc = contract_yaml("git/cases.yaml");
    let cases = doc["resume_cases"].as_sequence().expect("git/cases.yaml has resume_cases");
    assert_eq!(cases.len(), 3, "resume_cases has three cases");
    let logs = capture();
    for (index, case) in cases.iter().enumerate() {
        let id = keys(case, &RESUME_KEYS);
        let fault = &case["fault"];
        let command = fault["fail_command"].as_str().expect("the fault names a command");
        let stderr = fault["stderr"].as_str().expect("the fault names stderr");
        let fault = Arc::new(FaultGit::fail_command(command, stderr));
        let instance = format!("dev-e04-1-guards-{index}");
        let root = temp_dir();
        let stage = Stage::open(root.path(), &instance, Some(fault.clone())).await;
        let ctx = stage.session(&format!("s-{id}"));

        let path = stage.start(&ctx, &id).await;
        let commits = case["commits_in_worktree"].as_u64().expect("commits_in_worktree is a count");
        for n in 0..commits {
            let file = format!("src/c{n}.txt");
            commit_files(&path, &[(file.as_str(), "committed\n")], &format!("wip {n}"));
        }
        let before = commit_count(&stage.app);
        let finish = json!({ "action": "finish", "name": id, "message": format!("Land {id}") });
        let first = stage.tool(&ctx, finish.clone()).await;
        assert!(fault.fired(), "{id}: the {command} fault fired: {first:?}");
        let landed = git(&stage.app, &["rev-parse", "HEAD"]);
        between(&path, &case["between"], &id);
        let after_between = git(&path, &["rev-parse", "HEAD"]);
        let second = stage.tool(&ctx, finish).await;

        for (key, want) in case["expect"].as_mapping().expect("a resume case has expect") {
            let key = key.as_str().expect("expect keys are text");
            match key {
                "first" => {
                    let err = first.as_ref().expect_err(&id);
                    assert_eq!(Some(err.code.as_str()), want.as_str(), "{id}: {err}");
                }
                "first_detail_contains" => {
                    let err = first.as_ref().expect_err(&id);
                    for part in want.as_sequence().expect("first_detail_contains is a list") {
                        let part = part.as_str().expect("detail parts are text");
                        assert!(err.message.contains(part), "{id}: {part:?} not in {err}");
                    }
                }
                "second" => match want.as_str() {
                    Some("ok") => {
                        let commit = second.as_ref().unwrap_or_else(|e| panic!("{id}: {e}"));
                        assert_eq!(commit, &landed, "{id}: the retry answers the landed commit");
                    }
                    Some(code) => {
                        let err = second.as_ref().expect_err(&id);
                        assert_eq!(err.code, code, "{id}: {err}");
                        rejected_record(&logs, &instance, &id, code);
                    }
                    None => panic!("{id}: second is text"),
                },
                "main_new_commits" => {
                    let want = want.as_u64().expect("main_new_commits is a count");
                    assert_eq!(commit_count(&stage.app) - before, want, "{id}: {second:?}");
                    assert_eq!(git(&stage.app, &["rev-parse", "HEAD"]), landed, "{id}: main stays on the landed commit");
                }
                "dir_exists" => assert_eq!(path.is_dir(), flag(want, key, &id), "{id}: {second:?}"),
                "branch_exists" => {
                    assert_eq!(stage.branch_head(&id).is_some(), flag(want, key, &id), "{id}: {second:?}")
                }
                "branch_head" => {
                    assert_eq!(want.as_str(), Some("after_between"), "{id}: branch_head");
                    assert_eq!(stage.branch_head(&id), Some(after_between.clone()), "{id}: {second:?}");
                }
                "kept_paths" => {
                    for kept in want.as_sequence().expect("kept_paths is a list") {
                        let kept = kept.as_str().expect("kept paths are text");
                        assert!(path.join(kept).is_file(), "{id}: {kept} is kept: {second:?}");
                    }
                }
                "error_names_landed_commit" => {
                    assert!(flag(want, key, &id), "{id}: error_names_landed_commit is only ever true");
                    let err = second.as_ref().expect_err(&id);
                    assert!(err.message.contains(&landed), "{id}: {landed} not in {err}");
                }
                "row_state" => assert_eq!(Some(stage.row_state(&id).as_str()), want.as_str(), "{id}: {second:?}"),
                other => panic!("{id}: unknown expect key {other}"),
            }
        }
        assert_eq!(git(&stage.app, &["status", "--porcelain"]), "", "{id}: the checkout stays clean");
        stage.close().await;
    }
}
