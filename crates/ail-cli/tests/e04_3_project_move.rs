mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{Daemon, DaemonConfig, DaemonHandle};
use ail_desk::DeskHandle;
use ail_proto::post_json;
use ail_testkit::{
    LogCapture, assert_event_contract, capture, commit_count, commit_files, http_get, http_put, init_repo,
    script_fixture, temp_dir,
};
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;

use support::{WAIT, control, issue_code, join, start_desk_with, wait_client};

const MAIN: &str = "c1";
const OTHER: &str = "c2";
const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";

const PLUGIN_YAML: &str = "version: 1
roles:
  - name: sloppy
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{\"state\":\"progress\",\"summary\":\"half\"}']
      timeout_s: 60
    permissions: [workspace_read]
workflows:
  - {name: sloppy-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: check, role: sloppy}]}
goals:
  - name: sloppy
    input_schema: {type: object}
    nodes: [{id: run, workflow: sloppy-flow}]
";

struct Stage {
    root: PathBuf,
    desk: DeskHandle,
    daemons: Vec<DaemonHandle>,
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        let desk = start_desk_with(&root.join("desk"), instance, DESK_TOML).await;
        let mut daemons = Vec::new();
        for client in [MAIN, OTHER] {
            let code = issue_code(&desk).await;
            let state_dir = join(&desk, &code, client, root, instance)
                .await
                .unwrap_or_else(|e| panic!("join {client}: {e}"));
            let mut config = DaemonConfig::new(&state_dir, instance);
            config.dialer = Arc::new(desk.mem_dialer());
            config.reconnect_min = Duration::from_millis(50);
            config.reconnect_max = Duration::from_millis(400);
            config.config_poll = Duration::from_millis(300);
            daemons.push(Daemon::start(config).await.expect("start the daemon"));
            wait_client(&desk, client, true).await;
        }
        Stage {
            root: root.to_path_buf(),
            desk,
            daemons,
        }
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let response = http_get(control(&self.desk), path).await;
        (response.status, response.json())
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        let response = http_put(control(&self.desk), path, &body).await;
        (response.status, response.json())
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let addr = control(&self.desk);
        let tcp = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let response = post_json(tcp, &addr.to_string(), path, &body)
            .await
            .unwrap_or_else(|e| panic!("POST {path}: {e}"));
        (response.status, response.body)
    }

    async fn wait_get(&self, path: &str, what: &str, done: impl Fn(u16, &Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let (status, body) = self.get(path).await;
            if done(status, &body) {
                return body;
            }
            assert!(Instant::now() < deadline, "{what}: GET {path} answered {status} {body}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn checkout(&self, client: &str, project: &str) -> PathBuf {
        self.root.join(format!("projects-{client}")).join(project)
    }

    async fn close(self) {
        for daemon in self.daemons {
            daemon.shutdown().await.expect("shut down the daemon");
        }
        self.desk.shutdown().await.expect("shut down the desk");
    }
}

fn project<'a>(body: &'a Value, name: &str) -> Option<&'a Value> {
    body["items"].as_array()?.iter().find(|p| p["name"] == json!(name))
}

fn checked_out_on(body: &Value, name: &str, client: &str) -> bool {
    project(body, name).is_some_and(|p| {
        p["client"] == json!(client)
            && p["checkout"]["state"] == json!("ok")
            && p["checkout"]["client"] == json!(client)
    })
}

struct Seen {
    moved_head: String,
    busy_head: String,
    workflow: Value,
    main_repo: Value,
    projects: Value,
    main_commits: u64,
}

async fn scenario(stage: &Stage) -> Seen {
    let (status, body) = stage
        .put(
            "/api/cfg/harness-bindings",
            json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let path = |dir: &Path| dir.to_string_lossy().replace('\\', "/");
    let remotes = stage.root.join("remotes");
    let tools = remotes.join("tools");
    init_repo(&tools);
    let fixture = script_fixture().to_string_lossy().into_owned();
    let plugin_yaml = PLUGIN_YAML.replace("FIXTURE", &fixture);
    commit_files(&tools, &[(".ail/plugin.yaml", plugin_yaml.as_str())], "tools");
    let app = remotes.join("app");
    init_repo(&app);
    commit_files(&app, &[("README.md", "app")], "app without .ail");
    let main_yaml = |client: &str| {
        format!(
            "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: tools, kind: plugin, remote: '{}'}}\n  - {{name: app, kind: repo, client: {client}, remote: '{}'}}\n",
            path(&tools),
            path(&app)
        )
    };
    let main_dir = stage.checkout(MAIN, "main");
    init_repo(&main_dir);
    commit_files(&main_dir, &[(".ail/main.yaml", main_yaml(OTHER).as_str())], "app on c2");
    let (status, body) = stage.put("/api/main-repo", json!({ "client": MAIN, "name": "main" })).await;
    assert_eq!(status, 200, "{body}");
    stage
        .wait_get("/api/projects", "app is checked out on c2", |status, body| {
            status == 200 && checked_out_on(body, "app", OTHER) && checked_out_on(body, "tools", MAIN)
        })
        .await;

    let moved_head = commit_files(&main_dir, &[(".ail/main.yaml", main_yaml(MAIN).as_str())], "move app to c1");
    stage
        .wait_get("/api/projects", "app moves to c1 and is checked out there", |status, body| {
            status == 200 && checked_out_on(body, "app", MAIN)
        })
        .await;

    let (status, created) = stage
        .post("/api/goals", json!({ "kind": "Playbook", "title": "tools/sloppy", "template": "tools/sloppy", "project": "app", "inputs": {} }))
        .await;
    assert_eq!(status, 200, "{created}");
    let goal_id = created["goal_id"].as_str().expect("goal id");
    let goal = stage
        .wait_get(&format!("/api/goals/{goal_id}"), "the sloppy goal fails", |status, body| {
            status == 200 && body["state"] == json!("failed")
        })
        .await;
    let workflow = goal["workflows"][0].clone();

    let busy_head = commit_files(&main_dir, &[(".ail/main.yaml", main_yaml(OTHER).as_str())], "move app back to c2");
    let main_repo = stage
        .wait_get("/api/main-repo", "the move back is refused", |status, body| {
            status == 200 && body["rejected"]["commits"]["main"] == json!(busy_head)
        })
        .await;
    let (status, projects) = stage.get("/api/projects").await;
    assert_eq!(status, 200, "{projects}");
    Seen {
        moved_head,
        busy_head,
        workflow,
        main_repo,
        projects,
        main_commits: commit_count(&main_dir),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_moved_repo_is_checked_out_on_its_new_client_and_pinned_by_an_unfinished_workflow() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e04-3-project-move").await;
    let seen = scenario(&stage).await;
    let moved_checkout = stage.checkout(MAIN, "app");
    let old_checkout = stage.checkout(OTHER, "app");
    stage.close().await;

    assert!(moved_checkout.join(".git").is_dir(), "app is a Git checkout on c1");
    assert!(moved_checkout.join("README.md").is_file(), "app is checked out on c1");
    assert!(old_checkout.join("README.md").is_file(), "the old checkout on c2 is left alone");

    assert_eq!(seen.workflow["state"], json!("failed"), "the workflow is unfinished: {}", seen.workflow);
    let errors = seen.main_repo["rejected"]["errors"].as_array().expect("errors list");
    assert!(
        errors.iter().any(|e| e["file"] == json!("main/.ail/main.yaml")
            && e["key"] == json!("projects[2].client")
            && e["code"] == json!("PROJECT_BUSY")),
        "{errors:?}"
    );
    assert_eq!(
        seen.main_repo["snapshot"]["commits"]["main"],
        json!(seen.moved_head),
        "the configuration in effect stays the one that moved app to c1"
    );
    assert_ne!(seen.moved_head, seen.busy_head);
    let app = project(&seen.projects, "app").expect("app is listed");
    assert_eq!(app["client"], json!(MAIN), "app stays on c1: {app}");
    assert_eq!(seen.main_commits, 3, "only the test's own three commits are on main");
}

fn record_for(logs: &LogCapture, instance: &str, event: &str, project: &str) -> Map<String, Value> {
    logs.named(instance, event)
        .into_iter()
        .find(|record| record.get("project") == Some(&json!(project)))
        .unwrap_or_else(|| panic!("no {event} for {project}: {:?}", logs.named(instance, event)))
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_project_moved_busy_rejected_and_ail_invalid_are_logged() {
    let logs: LogCapture = capture();
    let instance = "dev-x2-project-events";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    scenario(&stage).await;
    stage.close().await;

    let record = record_for(&logs, instance, "project.moved", "app");
    assert_event_contract(&record, "project.moved");
    assert_eq!((&record["from_client"], &record["to_client"]), (&json!(OTHER), &json!(MAIN)));

    let record = record_for(&logs, instance, "project.busy_rejected", "app");
    assert_event_contract(&record, "project.busy_rejected");
    assert_eq!(record["op"], json!("move"));

    let record = record_for(&logs, instance, "project.ail_invalid", "app");
    assert_event_contract(&record, "project.ail_invalid");
    let missing: Value = serde_json::from_str(record["missing"].as_str().expect("missing text")).expect("missing JSON");
    assert_eq!(missing, json!([".ail/spec/", ".ail/tasks/"]));
    assert!(
        logs.named(instance, "project.ail_invalid").iter().all(|r| r["project"] == json!("app")),
        "only the repo without .ail/ is reported"
    );
}
