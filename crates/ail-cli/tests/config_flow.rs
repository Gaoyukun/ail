mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{Daemon, DaemonConfig, DaemonHandle};
use ail_desk::{DeskHandle, Plane};
use ail_testkit::{
    LogCapture, assert_event_contract, capture, commit_count, commit_files, git, http_get, http_put,
    init_repo, temp_dir,
};
use serde_json::{Map, Value, json};

use support::{WAIT, control, issue_code, join, start_desk_with, wait_client};

const CLIENT: &str = "c1";
const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";

const TOOLS_PLUGIN: &str = "version: 1
roles:
  - {name: reviewer, prompt: prompts/reviewer.md, permissions: [workspace_read, observe_detail], tier: strong}
workflows:
  - name: review-flow
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: review, role: reviewer}
";

struct Stage {
    desk: DeskHandle,
    daemon: DaemonHandle,
    projects: PathBuf,
    remotes: PathBuf,
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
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
        let daemon = Daemon::start(config).await.expect("start the daemon");
        wait_client(&desk, CLIENT, true).await;
        Stage {
            desk,
            daemon,
            projects: root.join(format!("projects-{CLIENT}")),
            remotes: root.join("remotes"),
        }
    }

    fn remote(&self, name: &str, files: &[(&str, &str)]) -> String {
        let dir = self.remotes.join(name);
        init_repo(&dir);
        commit_files(&dir, files, "initial");
        dir.to_string_lossy().replace('\\', "/")
    }

    fn main_repo(&self, main_yaml: &str) -> PathBuf {
        let dir = self.projects.join("main");
        init_repo(&dir);
        commit_files(&dir, &[(".ail/main.yaml", main_yaml)], "main config");
        dir
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let response = http_get(control(&self.desk), path).await;
        (response.status, response.json())
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        let response = http_put(control(&self.desk), path, &body).await;
        (response.status, response.json())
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

    async fn close(self) {
        self.daemon.shutdown().await.expect("shut down the daemon");
        self.desk.shutdown().await.expect("shut down the desk");
    }
}

fn role<'a>(catalog: &'a Value, reference: &str) -> &'a Value {
    catalog["roles"]
        .as_array()
        .expect("roles list")
        .iter()
        .find(|role| role["ref"] == json!(reference))
        .unwrap_or_else(|| panic!("catalog has no role {reference}: {catalog}"))
}

fn has_error(errors: &Value, file: &str, key: &str, code: &str) -> bool {
    errors
        .as_array()
        .expect("errors list")
        .iter()
        .any(|e| e["file"] == json!(file) && e["key"] == json!(key) && e["code"] == json!(code))
}

struct Seen {
    first_catalog: Value,
    rejected: Value,
    catalog_after_reject: Value,
    rebound_catalog: Value,
    refused_cfg: (u16, Value),
    bindings_after_refusal: Value,
    commits_before: (u64, u64),
    commits_after: (u64, u64),
    main_status_after: String,
    tools_checkout: PathBuf,
    heads: (String, String, String),
}

async fn scenario(stage: &Stage) -> Seen {
    let (status, body) = stage
        .put(
            "/api/cfg/harness-bindings",
            json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = stage.get("/api/catalog").await;
    assert_eq!((status, &body["code"]), (404, &json!("NOT_FOUND")), "{body}");

    let tools_remote = stage.remote(
        "tools",
        &[
            (".ail/plugin.yaml", TOOLS_PLUGIN),
            (".ail/prompts/reviewer.md", "审阅改动。"),
        ],
    );
    let main_yaml = format!(
        "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: tools, kind: plugin, remote: '{tools_remote}'}}\n"
    );
    let main_dir = stage.main_repo(&main_yaml);
    let main_head = git(&main_dir, &["rev-parse", "HEAD"]);
    let tools_dir = stage.remotes.join("tools");
    let tools_head = git(&tools_dir, &["rev-parse", "HEAD"]);
    git(&tools_dir, &["checkout", "-q", "-b", "trunk"]);
    commit_files(
        &tools_dir,
        &[(".ail/plugin.yaml", &TOOLS_PLUGIN.replace("name: reviewer", "name: decoy"))],
        "a default branch other than main",
    );

    let (status, body) = stage
        .put("/api/main-repo", json!({ "client": CLIENT, "name": "main" }))
        .await;
    assert_eq!(status, 200, "{body}");
    let first_catalog = stage
        .wait_get("/api/catalog", "the first push is accepted", |status, _| status == 200)
        .await;

    let invalid = main_yaml.replace("{name: main, kind: main}", "{name: main, kind: main, colour: red}");
    let bad_head = commit_files(&main_dir, &[(".ail/main.yaml", &invalid)], "invalid config");
    let main_repo = stage
        .wait_get("/api/main-repo", "the invalid push is rejected", |status, body| {
            status == 200 && body["rejected"]["commits"]["main"] == json!(bad_head)
        })
        .await;
    let (status, catalog_after_reject) = stage.get("/api/catalog").await;
    assert_eq!(status, 200, "{catalog_after_reject}");

    let tools_checkout = stage.projects.join("tools");
    let commits_before = (commit_count(&main_dir), commit_count(&tools_checkout));
    let (status, body) = stage
        .put(
            "/api/cfg/harness-bindings",
            json!({ "items": [
                { "scope": "tier", "key": "default", "harness": "claude" },
                { "scope": "role", "key": "tools/reviewer", "harness": "codex", "model": "gpt-x" },
            ] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, rebound_catalog) = stage.get("/api/catalog").await;
    assert_eq!(status, 200, "{rebound_catalog}");
    let refused_cfg = stage.put("/api/cfg/harness-bindings", json!({ "items": [] })).await;
    let (_, bindings_after_refusal) = stage.get("/api/cfg/harness-bindings").await;
    let commits_after = (commit_count(&main_dir), commit_count(&tools_checkout));
    let main_status_after = git(&main_dir, &["status", "--porcelain"]);

    Seen {
        first_catalog,
        rejected: main_repo,
        catalog_after_reject,
        rebound_catalog,
        refused_cfg,
        bindings_after_refusal,
        commits_before,
        commits_after,
        main_status_after,
        tools_checkout,
        heads: (main_head, tools_head, bad_head),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_register_push_reject_and_rebind_without_git_commits() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e04-7-flow").await;
    let seen = scenario(&stage).await;
    let (main_head, tools_head, bad_head) = &seen.heads;

    let first = &seen.first_catalog;
    assert_eq!(first["main_project"], json!("main"));
    assert_eq!(first["main_client"], json!(CLIENT));
    assert_eq!(first["commits"], json!({ "main": main_head, "tools": tools_head }));
    assert_eq!(role(first, "tools/reviewer")["binding"]["harness"], json!("claude"));
    assert_eq!(role(first, "official/implement")["binding"]["harness"], json!("claude"));
    let workflow_refs: Vec<&Value> = first["workflows"].as_array().expect("workflows").iter().map(|w| &w["ref"]).collect();
    assert!(workflow_refs.contains(&&json!("tools/review-flow")), "{workflow_refs:?}");
    assert_eq!(first["intents"]["implement"], json!("official/implement"));
    let harness_names: Vec<&Value> = first["harnesses"].as_array().expect("harnesses").iter().map(|h| &h["name"]).collect();
    assert_eq!(harness_names, [&json!("antigravity"), &json!("claude"), &json!("codex"), &json!("devin"), &json!("dsh")]);
    assert!(seen.tools_checkout.join(".ail/plugin.yaml").is_file(), "the plugin is cloned flat into the projects dir");
    assert_eq!(
        git(&seen.tools_checkout, &["symbolic-ref", "--short", "HEAD"]),
        "main",
        "a plugin without a branch is cloned on main, not on the remote's default branch"
    );

    let rejected = &seen.rejected;
    assert_eq!(rejected["client"], json!(CLIENT));
    assert_eq!(rejected["name"], json!("main"));
    assert_eq!(rejected["snapshot"]["commits"]["main"], json!(main_head));
    assert_eq!(rejected["rejected"]["commits"]["main"], json!(bad_head));
    assert!(
        has_error(&rejected["rejected"]["errors"], "main/.ail/main.yaml", "projects[0].colour", "CONFIG_SCHEMA"),
        "{rejected}"
    );
    assert_eq!(seen.catalog_after_reject, seen.first_catalog, "a rejected push leaves the catalog unchanged");

    let rebound = role(&seen.rebound_catalog, "tools/reviewer");
    assert_eq!(rebound["binding"]["harness"], json!("codex"));
    assert_eq!(rebound["binding"]["model"], json!("gpt-x"));
    assert_eq!(role(&seen.rebound_catalog, "official/implement")["binding"]["harness"], json!("claude"));
    assert_eq!(seen.commits_after, seen.commits_before, "a cfg.db change makes no git commit");
    assert_eq!(seen.main_status_after, "", "the main checkout stays clean");

    let (status, refused) = &seen.refused_cfg;
    assert_eq!(*status, 422, "{refused}");
    assert_eq!(refused["code"], json!("CONFIG_INVALID"));
    assert!(has_error(&refused["details"]["errors"], "cfg.db", "official/implement", "UNBOUND_HARNESS"), "{refused}");
    assert_eq!(seen.bindings_after_refusal["items"].as_array().map(Vec::len), Some(2));

    let projects = stage
        .wait_get("/api/projects", "the plugin checkout on main is confirmed", |status, body| {
            status == 200
                && body["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|p| p["name"] == json!("tools") && p["checkout"]["state"] != json!("pending")))
        })
        .await;
    let tools = projects["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|p| p["name"] == json!("tools"))
        .expect("tools is registered");
    assert_eq!(tools["branch"], json!("main"), "{tools}");
    assert_eq!(tools["checkout"]["state"], json!("ok"), "{tools}");
    let kinds: Vec<(Value, Value, Value)> = projects["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|p| (p["name"].clone(), p["kind"].clone(), p["main_locked"].clone()))
        .collect();
    assert_eq!(
        kinds,
        [
            (json!("main"), json!("main"), json!(true)),
            (json!("tools"), json!("plugin"), json!(true)),
        ]
    );
    let (status, moved) = stage
        .put("/api/main-repo", json!({ "client": "c2", "name": "main" }))
        .await;
    assert_eq!((status, &moved["code"]), (409, &json!("MAIN_LOCK_VIOLATION")), "{moved}");

    let readonly = stage.desk.addrs(Plane::Readonly)[0];
    for path in ["/api/main-repo", "/api/catalog", "/api/projects"] {
        let on_control = http_get(control(&stage.desk), path).await;
        let on_readonly = http_get(readonly, path).await;
        assert_eq!(
            (on_readonly.status, on_readonly.json()),
            (on_control.status, on_control.json()),
            "GET {path} on readonly answers like control"
        );
    }
    stage.close().await;
}

fn event<'a>(records: &'a [Map<String, Value>], name: &str, field: &str, value: &Value) -> &'a Map<String, Value> {
    records
        .iter()
        .find(|record| record.get(field) == Some(value))
        .unwrap_or_else(|| panic!("no {name} with {field} = {value}: {records:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_config_and_cfg_events_are_logged() {
    let logs: LogCapture = capture();
    let instance = "dev-x2-config-events";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    let (main_head, _, bad_head) = scenario(&stage).await.heads;

    let accepted = logs.named(instance, "config.accepted");
    let record = event(&accepted, "config.accepted", "commit", &json!(main_head));
    assert_event_contract(record, "config.accepted");
    assert_eq!(record["files"], json!(3));

    let rejected = logs.named(instance, "config.rejected");
    let record = event(&rejected, "config.rejected", "commit", &json!(bad_head));
    assert_event_contract(record, "config.rejected");
    let errors: Value = serde_json::from_str(record["errors"].as_str().expect("errors text")).expect("errors JSON");
    assert!(has_error(&errors, "main/.ail/main.yaml", "projects[0].colour", "CONFIG_SCHEMA"), "{errors}");

    let changed = logs.named(instance, "cfg.changed");
    let record = event(&changed, "cfg.changed", "key", &json!("role:tools/reviewer"));
    assert_event_contract(record, "cfg.changed");
    assert_eq!(record["table"], json!("harness_bindings"));
    assert_eq!(record["actor"], json!("human"));

    let refused = logs.named(instance, "cfg.rejected");
    let record = event(&refused, "cfg.rejected", "key", &json!("official/implement"));
    assert_event_contract(record, "cfg.rejected");
    assert_eq!(record["code"], json!("UNBOUND_HARNESS"));
    assert_eq!(record["table"], json!("harness_bindings"));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_2_projects_check_out_flat_with_one_level_meta() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e04-2-flat").await;
    let (status, body) = stage
        .put(
            "/api/cfg/harness-bindings",
            json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let app = stage.remote("app", &[("README.md", "app")]);
    let docs = stage.remote("app-docs", &[("README.md", "docs")]);
    stage.main_repo(&format!(
        "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: app, kind: repo, client: {CLIENT}, remote: '{app}'}}\n  - {{name: app-docs, kind: repo, client: {CLIENT}, remote: '{docs}', meta: app}}\n"
    ));
    let (status, body) = stage
        .put("/api/main-repo", json!({ "client": CLIENT, "name": "main" }))
        .await;
    assert_eq!(status, 200, "{body}");
    let projects = stage
        .wait_get("/api/projects", "every project is checked out", |status, body| {
            status == 200
                && body["items"].as_array().is_some_and(|items| {
                    items.len() == 3 && items.iter().all(|p| p["checkout"]["state"] == json!("ok"))
                })
        })
        .await;
    let docs_entry = projects["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|p| p["name"] == json!("app-docs"))
        .expect("app-docs is registered");
    assert_eq!(docs_entry["meta"], json!("app"));
    assert_eq!(docs_entry["client"], json!(CLIENT));
    assert_eq!(docs_entry["main_locked"], json!(false));
    for name in ["main", "app", "app-docs"] {
        assert!(stage.projects.join(name).join(".git").exists(), "{name} is checked out at <projects-dir>/{name}");
    }
    assert!(!stage.projects.join("app").join("app-docs").exists(), "a meta link does not nest checkouts");
    assert_eq!(fs::read_to_string(stage.projects.join("app-docs/README.md")).expect("docs readme"), "docs");
    stage.close().await;
}

const ENVELOPES: &str = "/api/cfg/plugin-envelopes";

const ENVELOPE_REFUSALS: [(&str, &str, &str, &str); 3] = [
    ("unknown project", r#"{"project": "ghost", "permissions": ["workspace_read"]}"#, "plugin_envelopes[ghost].project", "UNKNOWN_PROJECT"),
    ("non-plugin project", r#"{"project": "main", "permissions": ["workspace_read"]}"#, "plugin_envelopes[main].project", "CONFIG_SCHEMA"),
    (
        "unknown permission",
        r#"{"project": "tools", "permissions": ["workspace_read", "teleport"]}"#,
        "plugin_envelopes[tools].permissions[1]",
        "CONFIG_SCHEMA",
    ),
];

fn envelope_rows(cfg_db: &Path) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(cfg_db).unwrap_or_else(|e| panic!("open {}: {e}", cfg_db.display()));
    let mut statement = conn
        .prepare("SELECT project, permissions FROM plugin_envelopes ORDER BY project")
        .expect("prepare the plugin_envelopes read");
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("read plugin_envelopes")
        .collect::<Result<_, _>>()
        .expect("plugin_envelopes rows")
}

fn permissions(catalog: &Value, reference: &str) -> Value {
    role(catalog, reference)["permissions"].clone()
}

fn official_permissions(catalog: &Value) -> Vec<(Value, Value)> {
    catalog["roles"]
        .as_array()
        .expect("roles list")
        .iter()
        .filter(|role| role["ref"].as_str().is_some_and(|r| r.starts_with("official/")))
        .map(|role| (role["ref"].clone(), role["permissions"].clone()))
        .collect()
}

struct Refused {
    name: &'static str,
    key: &'static str,
    code: &'static str,
    status: u16,
    body: Value,
    rows: Vec<(String, String)>,
}

struct EnvelopeSeen {
    first: Value,
    put: (u16, Value),
    read_back: Value,
    rows_after_put: Vec<(String, String)>,
    narrowed: Value,
    refusals: Vec<Refused>,
    read_after_refusals: Value,
    cleared: (u16, Value),
    rows_after_clear: Vec<(String, String)>,
    restored: Value,
}

async fn register_tools(stage: &Stage) -> (PathBuf, Value) {
    let (status, body) = stage
        .put(
            "/api/cfg/harness-bindings",
            json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let tools_remote = stage.remote(
        "tools",
        &[
            (".ail/plugin.yaml", TOOLS_PLUGIN),
            (".ail/prompts/reviewer.md", "审阅改动。"),
        ],
    );
    let main_dir = stage.main_repo(&format!(
        "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: tools, kind: plugin, remote: '{tools_remote}'}}\n"
    ));
    let (status, body) = stage
        .put("/api/main-repo", json!({ "client": CLIENT, "name": "main" }))
        .await;
    assert_eq!(status, 200, "{body}");
    let first = stage
        .wait_get("/api/catalog", "the first push is accepted", |status, _| status == 200)
        .await;
    (main_dir, first)
}

async fn envelope_scenario(stage: &Stage, cfg_db: &Path) -> EnvelopeSeen {
    let (_, first) = register_tools(stage).await;

    let put = stage
        .put(
            ENVELOPES,
            json!({ "items": [{ "project": "tools", "permissions": ["workspace_read", "report_present"] }] }),
        )
        .await;
    let (_, read_back) = stage.get(ENVELOPES).await;
    let rows_after_put = envelope_rows(cfg_db);
    let (_, narrowed) = stage.get("/api/catalog").await;

    let mut refusals = Vec::new();
    for (name, envelope, key, code) in ENVELOPE_REFUSALS {
        let envelope: Value = serde_json::from_str(envelope).expect("envelope JSON");
        let (status, body) = stage.put(ENVELOPES, json!({ "items": [envelope] })).await;
        refusals.push(Refused {
            name,
            key,
            code,
            status,
            body,
            rows: envelope_rows(cfg_db),
        });
    }
    let (_, read_after_refusals) = stage.get(ENVELOPES).await;

    let cleared = stage.put(ENVELOPES, json!({ "items": [] })).await;
    let rows_after_clear = envelope_rows(cfg_db);
    let (_, restored) = stage.get("/api/catalog").await;
    EnvelopeSeen {
        first,
        put,
        read_back,
        rows_after_put,
        narrowed,
        refusals,
        read_after_refusals,
        cleared,
        rows_after_clear,
        restored,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_plugin_envelope_narrows_the_catalog_at_once_and_refuses_bad_rows() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e04-7-envelopes").await;
    let seen = envelope_scenario(&stage, &root.path().join("desk").join("cfg.db")).await;

    assert_eq!(permissions(&seen.first, "tools/reviewer"), json!(["workspace_read", "observe_detail"]));
    let stored = json!({ "items": [{ "project": "tools", "permissions": ["workspace_read", "report_present"] }] });
    let (status, body) = &seen.put;
    assert_eq!((*status, body), (200, &stored));
    assert_eq!(seen.read_back, stored, "GET reads back what PUT stored");
    assert_eq!(
        seen.rows_after_put,
        [("tools".to_string(), r#"["workspace_read","report_present"]"#.to_string())]
    );
    assert_eq!(
        permissions(&seen.narrowed, "tools/reviewer"),
        json!(["workspace_read"]),
        "the catalog gives the intersection right after the PUT"
    );
    assert!(!official_permissions(&seen.first).is_empty(), "official ships roles");
    assert_eq!(official_permissions(&seen.narrowed), official_permissions(&seen.first), "official roles are untouched");

    for refused in &seen.refusals {
        assert_eq!(refused.status, 422, "{}: {}", refused.name, refused.body);
        assert_eq!(refused.body["code"], json!("CONFIG_INVALID"), "{}: {}", refused.name, refused.body);
        assert!(
            has_error(&refused.body["details"]["errors"], "cfg.db", refused.key, refused.code),
            "{}: {}",
            refused.name,
            refused.body
        );
        assert_eq!(refused.rows, seen.rows_after_put, "{}: cfg.db is unchanged", refused.name);
    }
    assert_eq!(seen.read_after_refusals, stored, "refused PUTs leave the envelopes as they were");

    let (status, body) = &seen.cleared;
    assert_eq!((*status, body), (200, &json!({ "items": [] })));
    assert!(seen.rows_after_clear.is_empty(), "{:?}", seen.rows_after_clear);
    assert_eq!(
        permissions(&seen.restored, "tools/reviewer"),
        permissions(&seen.first, "tools/reviewer"),
        "dropping the envelope restores the declared permissions"
    );
    assert_eq!(official_permissions(&seen.restored), official_permissions(&seen.first));
    stage.close().await;
}

const DOCS_PLUGIN: &str = "version: 1
roles:
  - {name: writer, prompt: prompts/writer.md, permissions: [workspace_read, workspace_write, report_present]}
";

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_plugin_envelope_saved_against_a_rejected_push_lands_whole() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e04-7-envelope-pending").await;
    let cfg_db = root.path().join("desk").join("cfg.db");
    let (main_dir, _) = register_tools(&stage).await;
    let (status, body) = stage
        .put(ENVELOPES, json!({ "items": [{ "project": "tools", "permissions": ["workspace_read"] }] }))
        .await;
    assert_eq!(status, 200, "{body}");
    stage
        .wait_get("/api/projects", "every checkout is confirmed", |status, body| {
            status == 200
                && body["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().all(|p| p["checkout"]["state"] == json!("ok")))
        })
        .await;
    let active_head = git(&main_dir, &["rev-parse", "HEAD"]);

    let docs_remote = stage.remote(
        "docs",
        &[
            (".ail/plugin.yaml", DOCS_PLUGIN),
            (".ail/prompts/writer.md", "写文档。"),
        ],
    );
    let swapped = format!(
        "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: docs, kind: plugin, remote: '{docs_remote}'}}\n"
    );
    let swapped_head = commit_files(&main_dir, &[(".ail/main.yaml", &swapped)], "swap the tools plugin for docs");
    let main_repo = stage
        .wait_get("/api/main-repo", "the push without tools is rejected", |status, body| {
            status == 200 && body["rejected"]["commits"]["main"] == json!(swapped_head)
        })
        .await;
    assert!(
        has_error(&main_repo["rejected"]["errors"], "cfg.db", "plugin_envelopes[tools].project", "UNKNOWN_PROJECT"),
        "{main_repo}"
    );
    let (_, catalog) = stage.get("/api/catalog").await;
    assert_eq!(catalog["commits"]["main"], json!(active_head), "the older configuration stays active");

    let stored = json!({ "items": [{ "project": "docs", "permissions": ["workspace_read"] }] });
    let (status, body) = stage.put(ENVELOPES, stored.clone()).await;
    assert_eq!((status, &body), (200, &stored), "an envelope that suits the latest push is saved and applied whole");
    assert_eq!(stage.get(ENVELOPES).await.1, stored);
    assert_eq!(envelope_rows(&cfg_db), [("docs".to_string(), r#"["workspace_read"]"#.to_string())]);
    let (_, catalog) = stage.get("/api/catalog").await;
    assert_eq!(catalog["commits"]["main"], json!(swapped_head), "the latest push is accepted under the new envelope");
    assert_eq!(permissions(&catalog, "docs/writer"), json!(["workspace_read"]));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_plugin_envelope_cfg_events_are_logged() {
    let logs: LogCapture = capture();
    let instance = "dev-x2-envelope-events";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    envelope_scenario(&stage, &root.path().join("desk").join("cfg.db")).await;

    let changed = logs.named(instance, "cfg.changed");
    let record = event(&changed, "cfg.changed", "table", &json!("plugin_envelopes"));
    assert_event_contract(record, "cfg.changed");
    assert_eq!(record["key"], json!("tools"));
    assert_eq!(record["actor"], json!("human"));

    let refused = logs.named(instance, "cfg.rejected");
    for (name, _, key, code) in ENVELOPE_REFUSALS {
        let record = event(&refused, "cfg.rejected", "key", &json!(key));
        assert_event_contract(record, "cfg.rejected");
        assert_eq!(record["table"], json!("plugin_envelopes"), "{name}");
        assert_eq!(record["code"], json!(code), "{name}");
    }
    stage.close().await;
}
