mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use ail_proto::Msg;
use ail_proto::fam::session::{Open, PluginFiles, SessionSettings};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{StandIn, stand_in};

const INSTANCE: &str = "dev-e04-3-official-copy";
const CLIENT: &str = "c1";
const VERSION: &str = "5eed0ff1c1a1";

fn tree(dir: &Path) -> Vec<(String, bool, bool)> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).unwrap_or_else(|e| panic!("list {}: {e}", next.display())) {
            let entry = entry.expect("directory entry");
            let relative = entry
                .path()
                .strip_prefix(dir)
                .expect("inside the tree")
                .to_string_lossy()
                .replace('\\', "/");
            let is_dir = entry.file_type().expect("file type").is_dir();
            if is_dir {
                pending.push(entry.path());
            }
            let readonly = entry.metadata().expect("metadata").permissions().readonly();
            found.push((relative, is_dir, readonly));
        }
    }
    found.sort();
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_official_copy_on_a_client_is_read_only_and_has_no_git() {
    let root = temp_dir();
    let StandIn {
        daemon,
        link,
        state_dir,
        ..
    } = stand_in(root.path(), INSTANCE, CLIENT, |_| {}).await;

    let files = BTreeMap::from([
        ("official.yaml".to_string(), b"version: 1\n".to_vec()),
        ("prompts/implement.md".to_string(), "Implement the task.\n".as_bytes().to_vec()),
        ("scripts/check.py".to_string(), b"print('ok')\n".to_vec()),
    ]);
    let open = Open {
        effect_id: "fx_open_official".to_string(),
        session_id: "s_official".to_string(),
        harness: json!({
            "kind": "script",
            "name": "script-engine",
            "spec": { "mode": "exit_code", "argv": ["{plugin}/scripts/check.py"], "timeout_ms": 1000 },
        }),
        settings: SessionSettings::default(),
        project: None,
        cwd: None,
        permissions: Vec::new(),
        machines: Vec::new(),
        resume: None,
        plugin: Some(PluginFiles::new("official".to_string(), VERSION.to_string(), &files)),
        resources: Vec::new(),
    };
    let opened = link
        .request(Msg::new("session", "open", &open).expect("encode session.open"))
        .await
        .expect("the daemon opens a session with the official files");
    assert_eq!((opened.fam(), opened.t()), ("session", "opened"));
    daemon.shutdown().await.expect("shut down the daemon");

    let official = state_dir.join("official");
    assert_eq!(
        tree(&official)
            .into_iter()
            .filter(|(_, is_dir, _)| !is_dir)
            .collect::<Vec<_>>(),
        [
            (format!("{VERSION}/official.yaml"), false, true),
            (format!("{VERSION}/prompts/implement.md"), false, true),
            (format!("{VERSION}/scripts/check.py"), false, true),
        ],
        "the official copy sits in <state-dir>/official/<ver>/ and every file is read-only"
    );
    assert!(
        tree(&official).iter().all(|(path, _, _)| !path.split('/').any(|part| part == ".git")),
        "the official copy is no Git repository: {:?}",
        tree(&official)
    );
    assert!(
        !state_dir.join("plugins").join("official").exists(),
        "official is not copied as a plugin"
    );
}
