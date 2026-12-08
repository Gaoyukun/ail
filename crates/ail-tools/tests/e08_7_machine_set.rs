use std::fs;
use std::path::Path;
use std::sync::Arc;

use ail_harness::OsProcessTree;
use ail_tools::{ContentBlock, JobHost, JobHostConfig, MachineDir, MachineSet, ToolCtx, ToolHost, WorkspaceCall};
use serde_json::{Map, json};

fn machine(name: &str, cwd: &str) -> MachineDir {
    MachineDir {
        name: name.to_string(),
        cwd: cwd.to_string(),
    }
}

fn utf8(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

#[test]
fn e08_7_machine_set_keeps_the_default_machine_first_with_each_dir() {
    let set = MachineSet::new(
        machine("m1", "/work/m1"),
        vec![machine("m3", "D:/w3"), machine("m2", "/home/m2")],
    )
    .expect("three machines");
    assert_eq!(set.home(), "m1");
    assert_eq!(set.names(), ["m1", "m3", "m2"]);
    assert_eq!(
        set.machines(),
        [machine("m1", "/work/m1"), machine("m3", "D:/w3"), machine("m2", "/home/m2")]
    );
    assert_eq!(set.cwd("m3"), Some("D:/w3"));
    assert_eq!(set.cwd("mx"), None);
    assert!(set.contains("m2") && !set.contains("mx"));
    assert!(set.is_multi());
}

#[test]
fn e08_7_machine_set_refuses_a_machine_named_twice() {
    for others in [
        vec![machine("m1", "/again")],
        vec![machine("m2", "/a"), machine("m2", "/b")],
    ] {
        let err = MachineSet::new(machine("m1", "/work"), others.clone())
            .expect_err("a repeated name is refused");
        assert_eq!(err.code, "INVALID_ARGUMENT", "{others:?}: {err}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_tool_host_resolves_relative_paths_in_the_default_machine_dir() {
    let root = tempfile::tempdir().expect("temp dir");
    let home = root.path().join("m1");
    let other = root.path().join("m2");
    for (dir, text) in [(&home, "on-m1"), (&other, "on-m2")] {
        fs::create_dir_all(dir).expect("create a machine dir");
        fs::write(dir.join("a.txt"), text).expect("write a.txt");
    }
    let ctx = ToolCtx {
        session_id: "s-dirs".to_string(),
        machine_set: MachineSet::new(machine("m1", utf8(&home)), vec![machine("m2", utf8(&other))])
            .expect("two machines"),
        permissions: ["workspace_read".to_string()].into(),
    };
    assert_eq!(ctx.cwd(), home.as_path());
    let mut args = Map::new();
    args.insert("path".to_string(), json!("a.txt"));
    let jobs = JobHost::open(JobHostConfig::new(root.path().join("jobs"), Arc::new(OsProcessTree::new()), "dev-e08-7-machine-set"))
        .expect("open the job host");
    let output = ToolHost::new(jobs)
        .call(&ctx, WorkspaceCall { tool: "view".to_string(), args })
        .await
        .expect("view a.txt");
    let ContentBlock::Text { text } = &output.content[0] else {
        panic!("view answers text: {output:?}");
    };
    assert!(text.contains("on-m1") && !text.contains("on-m2"), "{text}");
}
