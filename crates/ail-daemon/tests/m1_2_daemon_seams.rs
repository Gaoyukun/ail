use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use ail_daemon::{AdapterSelect, BuiltinAdapters, DaemonConfig, SESSION_TOKEN_BYTES, SessionTokens};
use ail_harness::{
    AdapterKind, BOOT_FAILED, HarnessAdapter, HarnessDef, HarnessError, McpLaunch,
    OpenSessionRequest, SCRIPT_ENGINE, SessionConfig,
};
use ail_testkit::FakeHarness;
use ail_tools::{MachineDir, MachineSet, ToolCtx};
use serde_json::{Map, json};

fn ctx(session_id: &str) -> ToolCtx {
    let home = MachineDir {
        name: "home".to_string(),
        cwd: ".".to_string(),
    };
    ToolCtx {
        session_id: session_id.to_string(),
        machine_set: MachineSet::new(home, Vec::new()).expect("one machine"),
        permissions: BTreeSet::from(["always".to_string()]),
    }
}

fn def(kind: AdapterKind) -> HarnessDef {
    HarnessDef {
        kind,
        name: "h1".to_string(),
        spec: Map::new(),
    }
}

#[test]
fn m1_2_session_token_resolves_until_revoked() {
    let tokens = SessionTokens::new();
    let first = tokens.issue(ctx("s1")).unwrap();
    let second = tokens.issue(ctx("s2")).unwrap();
    assert_eq!(first.len(), SESSION_TOKEN_BYTES * 2);
    assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(first, second);
    assert_eq!(tokens.resolve(&first), Some(ctx("s1")));
    assert_eq!(tokens.resolve(&second), Some(ctx("s2")));
    let last = if first.ends_with('0') { "1" } else { "0" };
    let forged = format!("{}{last}", &first[..first.len() - 1]);
    assert_eq!(tokens.resolve(&forged), None);
    assert_eq!(tokens.resolve(&first[..10]), None);
    assert_eq!(tokens.resolve(""), None);
    tokens.revoke("s1");
    assert_eq!(tokens.resolve(&first), None);
    assert_eq!(tokens.resolve(&second), Some(ctx("s2")));
}

#[test]
fn m1_2_builtin_adapter_cells() {
    for kind in [AdapterKind::Script, AdapterKind::Acp] {
        let err = BuiltinAdapters::new("m1-2").select(&def(kind)).err().unwrap();
        assert_eq!(err.code(), BOOT_FAILED);
        let HarnessError::BootFailed { reason } = err else {
            panic!("the builtin cells report BOOT_FAILED");
        };
        assert!(reason.contains("h1"), "{reason}");
    }
    let mut script = def(AdapterKind::Script);
    script.spec = json!({ "mode": "exit_code", "argv": ["true"], "timeout_ms": 1000 })
        .as_object()
        .unwrap()
        .clone();
    let adapter = BuiltinAdapters::new("m1-2").select(&script).unwrap();
    assert_eq!(adapter.harness_id(), SCRIPT_ENGINE);
    assert!(!adapter.interactive());
    let config = DaemonConfig::new(".", "m1-2");
    let err = config.adapters.select(&def(AdapterKind::Acp)).err().unwrap();
    assert_eq!(err.code(), BOOT_FAILED);
}

struct FakeAdapters(FakeHarness);

impl AdapterSelect for FakeAdapters {
    fn select(&self, _def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
        Ok(Arc::new(self.0.clone()))
    }
}

#[tokio::test]
async fn m1_2_daemon_config_takes_a_fake_harness() {
    let fake = FakeHarness::new("fake", true);
    let mut config = DaemonConfig::new(".", "m1-2");
    config.adapters = Arc::new(FakeAdapters(fake.clone()));
    let adapter = config.adapters.select(&def(AdapterKind::Acp)).unwrap();
    assert_eq!(adapter.harness_id(), "fake");
    let request = OpenSessionRequest {
        session_id: "s1".to_string(),
        cwd: PathBuf::from("."),
        draft_dir: PathBuf::from("."),
        config: SessionConfig::default(),
        resume: None,
        mcp: McpLaunch {
            program: PathBuf::from("ail"),
            env: BTreeMap::new(),
        },
    };
    let session = adapter.open_session(request).await.unwrap();
    assert!(session.process_alive());
    assert_eq!(fake.opened().len(), 1);
}
