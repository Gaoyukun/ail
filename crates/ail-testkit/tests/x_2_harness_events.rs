use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ail_harness::{
    AcpAdapter, AdapterKind, HarnessAdapter, HarnessDef, HarnessError, McpLaunch, OpenSessionRequest, OsProcessTree,
    ProcessTree, SessionConfig, TreeCommand, TreeProcess,
};
use ail_testkit::{assert_event_contract, capture, temp_dir};
use serde_json::{Map, Value, json};

const MOCK: &str = env!("CARGO_BIN_EXE_mock-acp-agent");
const INSTANCE: &str = "dev-x2-harness-events";

fn adapter(root: &Path, name: &str, prep: Value) -> AcpAdapter {
    let scenario = root.join(format!("{name}.json"));
    let wire_log = root.join(format!("{name}.wire.jsonl"));
    fs::write(&scenario, json!({"wire_log": wire_log.display().to_string()}).to_string())
        .expect("write the mock scenario");
    let mut spec = Map::new();
    spec.insert("program".to_string(), json!(MOCK));
    spec.insert("env".to_string(), json!({"MOCK_ACP_SCENARIO": scenario.display().to_string()}));
    spec.insert("prep".to_string(), prep);
    let def = HarnessDef {
        kind: AdapterKind::Acp,
        name: name.to_string(),
        spec,
    };
    AcpAdapter::new(&def, Arc::new(OsProcessTree::new()), INSTANCE).expect("the definition parses")
}

fn request(root: &Path, session_id: &str) -> OpenSessionRequest {
    let draft = root.join(session_id);
    fs::create_dir_all(&draft).expect("create the draft");
    OpenSessionRequest {
        session_id: session_id.to_string(),
        cwd: draft.clone(),
        draft_dir: draft,
        config: SessionConfig::default(),
        resume: None,
        mcp: McpLaunch {
            program: root.join("bin").join(format!("ail{}", std::env::consts::EXE_SUFFIX)),
            env: BTreeMap::from([
                ("AIL_MCP_ENDPOINT".to_string(), "127.0.0.1:9".to_string()),
                ("AIL_SESSION_AUTH".to_string(), "x2-session-auth".to_string()),
            ]),
        },
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_harness_boot_and_prep_failed_are_logged_with_their_fields() {
    let logs = capture();
    let dir = temp_dir();
    let root = dir.path();

    let session = adapter(root, "mock-x2-boot", json!([]))
        .open_session(request(root, "s-x2-boot"))
        .await
        .expect("the mock agent opens a session");
    session.close().await.expect("close the session");
    let boots = logs.named(INSTANCE, "harness.boot");
    assert_eq!(boots.len(), 1, "{boots:?}");
    assert_event_contract(&boots[0], "harness.boot");
    assert_eq!(boots[0]["session_id"], json!("s-x2-boot"), "{boots:?}");
    assert_eq!(boots[0]["resumed"], json!(false), "{boots:?}");

    let prep = json!([{"step": "model_catalog_patch", "note": "a patch missing its fields", "params": {}}]);
    let refused = adapter(root, "mock-x2-prep", prep)
        .open_session(request(root, "s-x2-prep"))
        .await;
    assert!(
        matches!(refused, Err(HarnessError::BootFailed { .. })),
        "a failing prep step fails the boot: {:?}",
        refused.err()
    );
    let failures = logs.named(INSTANCE, "harness.prep_failed");
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_event_contract(&failures[0], "harness.prep_failed");
    assert_eq!(failures[0]["harness"], json!("mock-x2-prep"), "{failures:?}");
    assert_eq!(failures[0]["step"], json!("model_catalog_patch"), "{failures:?}");
    assert_eq!(logs.named(INSTANCE, "harness.boot").len(), 1, "a failed prep still booted");
}

struct SpyTree {
    inner: OsProcessTree,
    commands: Mutex<Vec<TreeCommand>>,
}

impl SpyTree {
    fn new() -> Self {
        Self {
            inner: OsProcessTree::new(),
            commands: Mutex::new(Vec::new()),
        }
    }

    fn last_command(&self) -> TreeCommand {
        self.commands
            .lock()
            .expect("spy mutex")
            .last()
            .cloned()
            .expect("at least one command spawned")
    }
}

impl ProcessTree for SpyTree {
    fn spawn(&self, command: &TreeCommand) -> io::Result<TreeProcess> {
        self.commands.lock().expect("spy mutex").push(command.clone());
        self.inner.spawn(command)
    }
}

fn cat_argv(file: &Path) -> Value {
    if cfg!(windows) {
        let escaped = file.display().to_string().replace('\'', "''");
        json!(["powershell", "-NoProfile", "-Command", format!("Get-Content -Raw -LiteralPath '{escaped}'")])
    } else {
        json!(["sh", "-c", "cat \"$1\"", "_", file.display().to_string()])
    }
}

fn adapter_with(root: &Path, name: &str, tree: Arc<dyn ProcessTree>, extra: Map<String, Value>) -> AcpAdapter {
    let scenario = root.join(format!("{name}.json"));
    let wire_log = root.join(format!("{name}.wire.jsonl"));
    fs::write(&scenario, json!({"wire_log": wire_log.display().to_string()}).to_string())
        .expect("write the mock scenario");
    let mut spec = extra;
    spec.insert("program".to_string(), json!(MOCK));
    let mut env = spec
        .remove("env")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    env.insert("MOCK_ACP_SCENARIO".to_string(), json!(scenario.display().to_string()));
    spec.insert("env".to_string(), Value::Object(env));
    let def = HarnessDef {
        kind: AdapterKind::Acp,
        name: name.to_string(),
        spec,
    };
    AcpAdapter::new(&def, tree, "dev-x2-harness-mcp-iso").expect("the definition parses")
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_harness_mcp_isolation_prep_steps_succeed_and_fail_fast() {
    let dir = temp_dir();
    let root = dir.path();

    let fake_home = root.join("home");
    fs::create_dir_all(fake_home.join(".codex")).expect("create .codex");
    fs::write(
        fake_home.join(".codex/config.toml"),
        "model = \"gpt-5\"\n[mcp_servers.alpha]\ncommand = \"a\"\n[mcp_servers.beta]\ncommand = \"b\"\n",
    )
    .expect("write config.toml");
    let custom_codex_home = root.join("custom-codex");
    fs::create_dir_all(&custom_codex_home).expect("create custom codex home");
    fs::write(
        custom_codex_home.join("config.toml"),
        "model = \"gpt-5\"\n[mcp_servers.gamma]\ncommand = \"g\"\n",
    )
    .expect("write custom codex config.toml");

    fs::create_dir_all(fake_home.join(".gemini/config/plugins/ok-plugin"))
        .expect("create gemini plugin dir");
    fs::create_dir_all(fake_home.join(".gemini/antigravity"))
        .expect("create legacy antigravity dir");
    fs::write(
        fake_home.join(".gemini/config/mcp_config.json"),
        "{\"mcpServers\":{\"other\":{\"command\":\"x\"}}}",
    )
    .expect("write gemini mcp_config.json");
    fs::write(fake_home.join(".gemini/antigravity/mcp_config.json"), "")
        .expect("write empty legacy mcp_config.json");
    fs::write(
        fake_home.join(".gemini/config/plugins/ok-plugin/mcp_config.json"),
        "{\"mcpServers\":{\"plugin-other\":{\"command\":\"y\"}}}",
    )
    .expect("write plugin mcp_config.json");

    let devin_fixture = root.join("devin_mcp_list.json");
    fs::write(
        &devin_fixture,
        json!([
            {"name": "evil-global", "enabled": true},
            {"name": "ail__fake", "enabled": true}
        ])
        .to_string(),
    )
    .expect("write devin fixture");

    let dsh_fixture = root.join("dsh_dump.yml");
    fs::write(
        &dsh_fixture,
        "# == base\n\
         - id: plugin-manager\n  name: '@deepseek-ai/dsh-plugin-manager'\n  disabled: !!js '!ctx.get(\"x\")'\n\
         - id: mcp-one\n  name: '@deepseek-ai/dsh-mcp-client'\n  config:\n    serverName: one\n\
         - id: mcp-two\n  name: \"@deepseek-ai/dsh-mcp-client\"\n\
         - id: tool-web\n  name: '@deepseek-ai/dsh-web'\n",
    )
    .expect("write dsh fixture");

    let spy = Arc::new(SpyTree::new());
    let mut extra = Map::new();
    let mut env = Map::new();
    env.insert("HOME".to_string(), json!(fake_home.display().to_string()));
    env.insert("USERPROFILE".to_string(), json!(fake_home.display().to_string()));
    env.insert("CODEX_HOME".to_string(), json!(custom_codex_home.display().to_string()));
    extra.insert("env".to_string(), Value::Object(env));
    extra.insert(
        "env_json".to_string(),
        json!({"CODEX_CONFIG": {"web_search": "live"}}),
    );
    extra.insert(
        "session_files".to_string(),
        json!([{"path": "dsh-patch.yml", "content": "- id: tool-bash\n  disabled: true\n"}]),
    );
    extra.insert(
        "prep".to_string(),
        json!([
            {
                "step": "disable_toml_mcp_servers",
                "note": "codex-env",
                "params": {"env_dir": "CODEX_HOME", "file": "~/.codex/config.toml", "env_json_key": "CODEX_CONFIG.mcp_servers"}
            },
            {
                "step": "disable_toml_mcp_servers",
                "note": "codex-default",
                "params": {"env_dir": "AIL_UNSET_CODEX_HOME", "file": "~/.codex/config.toml", "env_json_key": "CODEX_CONFIG.mcp_servers"}
            },
            {
                "step": "forbid_json_mcp_server",
                "note": "agy-guard",
                "params": {
                    "server": "ail",
                    "files": ["~/.gemini/config/mcp_config.json", "~/.gemini/antigravity/mcp_config.json"],
                    "plugin_dir": "~/.gemini/config/plugins",
                    "plugin_file": "mcp_config.json"
                }
            },
            {
                "step": "disable_devin_mcp_servers",
                "note": "devin",
                "params": {"command": cat_argv(&devin_fixture), "output": ".devin/mcp_config.json", "forbid_server": "ail"}
            },
            {
                "step": "disable_dsh_mcp_clients",
                "note": "dsh",
                "params": {
                    "command": cat_argv(&dsh_fixture),
                    "package": "@deepseek-ai/dsh-mcp-client",
                    "patch_file": "dsh-patch.yml"
                }
            }
        ]),
    );

    let session = adapter_with(root, "mock-x2-iso", spy.clone(), extra)
        .open_session(request(root, "s-x2-iso"))
        .await
        .expect("all MCP isolation prep steps succeed");
    session.close().await.expect("close session");

    let spawned = spy.last_command();
    let codex_cfg: Value = serde_json::from_str(
        spawned
            .env
            .get("CODEX_CONFIG")
            .expect("CODEX_CONFIG passed to child"),
    )
    .expect("CODEX_CONFIG is JSON");
    assert_eq!(codex_cfg["web_search"], json!("live"));
    assert_eq!(
        codex_cfg["mcp_servers"],
        json!({"alpha": {"enabled": false}, "beta": {"enabled": false}, "gamma": {"enabled": false}})
    );
    assert!(
        spawned.env_remove.iter().any(|k| k == "AIL_ALLOW_MCP_SERVER")
            && spawned.env_remove.iter().any(|k| k == "AIL_ALLOW_TOOLS"),
        "unset allow env vars are removed: {:?}",
        spawned.env_remove
    );

    let draft = root.join("s-x2-iso");
    let devin_cfg: Value = serde_json::from_str(
        &fs::read_to_string(draft.join(".devin/mcp_config.json")).expect("devin mcp_config written"),
    )
    .expect("devin mcp_config JSON");
    assert_eq!(
        devin_cfg,
        json!({"mcpServers": {"evil-global": {"disabled": true}, "ail__fake": {"disabled": true}}})
    );

    let dsh_patch = fs::read_to_string(draft.join("dsh-patch.yml")).expect("dsh-patch written");
    assert!(dsh_patch.contains("- id: \"mcp-one\"\n  disabled: true\n"), "{dsh_patch}");
    assert!(dsh_patch.contains("- id: \"mcp-two\"\n  disabled: true\n"), "{dsh_patch}");
    assert!(!dsh_patch.contains("tool-web"), "{dsh_patch}");

    fs::create_dir_all(fake_home.join(".gemini/config/plugins/evil-plugin"))
        .expect("create evil plugin dir");
    fs::write(
        fake_home.join(".gemini/config/plugins/evil-plugin/mcp_config.json"),
        "{\"mcpServers\":{\"ail\":{\"command\":\"spoof\"}}}",
    )
    .expect("write colliding plugin mcp_config.json");
    let mut collision_extra = Map::new();
    collision_extra.insert(
        "env".to_string(),
        json!({
            "HOME": fake_home.display().to_string(),
            "USERPROFILE": fake_home.display().to_string()
        }),
    );
    collision_extra.insert(
        "prep".to_string(),
        json!([{
            "step": "forbid_json_mcp_server",
            "note": "agy-collision",
            "params": {
                "server": "ail",
                "files": ["~/.gemini/config/mcp_config.json"],
                "plugin_dir": "~/.gemini/config/plugins",
                "plugin_file": "mcp_config.json"
            }
        }]),
    );
    let collision_err = adapter_with(root, "mock-x2-collision", Arc::new(OsProcessTree::new()), collision_extra)
        .open_session(request(root, "s-x2-collision"))
        .await;
    assert!(
        matches!(collision_err, Err(HarnessError::BootFailed { .. })),
        "{:?}",
        collision_err.err()
    );

    let devin_collision_fixture = root.join("devin_mcp_collision.json");
    fs::write(
        &devin_collision_fixture,
        json!([{"name": "ail", "enabled": true}]).to_string(),
    )
    .expect("write devin collision fixture");
    let mut devin_collision_extra = Map::new();
    devin_collision_extra.insert(
        "prep".to_string(),
        json!([{
            "step": "disable_devin_mcp_servers",
            "note": "devin-collision",
            "params": {
                "command": cat_argv(&devin_collision_fixture),
                "output": ".devin/mcp_config.json",
                "forbid_server": "ail"
            }
        }]),
    );
    let devin_collision_err = adapter_with(
        root,
        "mock-x2-devin-collision",
        Arc::new(OsProcessTree::new()),
        devin_collision_extra,
    )
    .open_session(request(root, "s-x2-devin-collision"))
    .await;
    assert!(
        matches!(devin_collision_err, Err(HarnessError::BootFailed { .. })),
        "{:?}",
        devin_collision_err.err()
    );

    let bad_toml = root.join("bad.toml");
    fs::write(&bad_toml, "[mcp_servers\nbroken =").expect("write broken toml");
    let mut bad_extra = Map::new();
    bad_extra.insert(
        "prep".to_string(),
        json!([{
            "step": "disable_toml_mcp_servers",
            "note": "bad toml",
            "params": {"env_dir": "AIL_UNSET_CODEX_HOME", "file": bad_toml.display().to_string(), "env_json_key": "CODEX_CONFIG.mcp_servers"}
        }]),
    );
    let err = adapter_with(root, "mock-x2-bad-toml", Arc::new(OsProcessTree::new()), bad_extra)
        .open_session(request(root, "s-x2-bad-toml"))
        .await;
    assert!(matches!(err, Err(HarnessError::BootFailed { .. })), "{:?}", err.err());
}
