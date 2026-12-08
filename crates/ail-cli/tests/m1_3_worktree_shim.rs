mod support;

use std::fs;
use std::path::{Path, PathBuf};

use ail_testkit::{commit_count, contract_yaml, git, temp_dir};
use serde_json::json;

use support::world::{World, result_text, script_plugin, slashed};

const CLIENT: &str = "c1";
const PROJECT: &str = "app";
const WORKER: [&str; 3] = ["workspace_read", "workspace_write", "worktree_manage"];
const GATE_CASE: &str = "finish-without-spec-write-touching-spec";

async fn start(world: &World, session: &str, name: &str) -> PathBuf {
    let started = world
        .call(session, "worktree", json!({ "action": "start", "project": PROJECT, "name": name }))
        .await;
    assert_eq!(started["isError"], json!(false), "{started}");
    let path = PathBuf::from(result_text(&started));
    assert_eq!(path, world.projects(CLIENT).join(".worktrees").join(name).join(PROJECT));
    assert_eq!(git(&path, &["symbolic-ref", "--short", "HEAD"]), format!("ail/{name}"));
    path
}

async fn write_and_commit(world: &World, session: &str, worktree: &Path, file: &str, text: &str, message: &str) {
    let wrote = world
        .call(session, "write", json!({ "path": slashed(&worktree.join(file)), "content": text }))
        .await;
    assert_eq!(wrote["isError"], json!(false), "{wrote}");
    git(worktree, &["add", "--all"]);
    git(worktree, &["commit", "--quiet", "-m", message]);
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_3_agent_lands_a_worktree_through_the_real_shim() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-m1-3-shim", &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin("m1-3", 0)).await;
    let app = world.projects(CLIENT).join(PROJECT);
    let base = git(&app, &["rev-parse", "HEAD"]);
    let before = commit_count(&app);
    let id = world.chat(CLIENT, &WORKER).await;

    let path = start(&world, &id, "shim").await;
    write_and_commit(&world, &id, &path, "src/a.txt", "a\n", "wip 1").await;
    write_and_commit(&world, &id, &path, "src/b.txt", "b\n", "wip 2").await;
    write_and_commit(&world, &id, &path, "src/a.txt", "a2\n", "wip 3").await;
    let finished = world
        .call(&id, "worktree", json!({ "action": "finish", "name": "shim", "message": "Land through the shim" }))
        .await;
    assert_eq!(finished["isError"], json!(false), "{finished}");
    let commit = result_text(&finished).to_string();

    assert_eq!(commit_count(&app), before + 1, "main gains exactly one squash commit");
    assert_eq!(git(&app, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(&app, &["rev-parse", "HEAD^"]), base);
    assert_eq!(fs::read_to_string(app.join("src/a.txt")).expect("a.txt"), "a2\n");
    assert_eq!(fs::read_to_string(app.join("src/b.txt")).expect("b.txt"), "b\n");
    assert!(!path.exists(), "the worktree directory is deleted");
    assert_eq!(git(&app, &["branch", "--list", "ail/shim"]), "", "the temp branch is deleted");
    assert_eq!(git(&app, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    assert_eq!(git(&app, &["status", "--porcelain"]), "", "the checkout is clean");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_3_landing_without_spec_write_refuses_spec_edits_through_the_real_shim() {
    let doc = contract_yaml("git/cases.yaml");
    let case = doc["gate_cases"]
        .as_sequence()
        .expect("git/cases.yaml has gate_cases")
        .iter()
        .find(|case| case["id"].as_str() == Some(GATE_CASE))
        .unwrap_or_else(|| panic!("git/cases.yaml has no gate case {GATE_CASE}"));
    let permissions: Vec<&str> = case["session_permissions"]
        .as_sequence()
        .expect("session_permissions")
        .iter()
        .map(|p| p.as_str().expect("permission names are text"))
        .collect();
    assert!(!permissions.contains(&"spec_write"), "{GATE_CASE} runs without spec_write");

    let root = temp_dir();
    let world = World::open(root.path(), "dev-m1-3-shim-gate", &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin("m1-3-gate", 0)).await;
    let app = world.projects(CLIENT).join(PROJECT);
    let before = commit_count(&app);
    let id = world.chat(CLIENT, &permissions).await;
    let path = start(&world, &id, "gate").await;
    for edit in case["edits_in_worktree"].as_sequence().expect("edits_in_worktree") {
        let file = edit.as_str().expect("edit paths are text");
        write_and_commit(&world, &id, &path, file, "edited through the shim\n", &format!("edit {file}")).await;
    }
    let finished = world
        .call(&id, "worktree", json!({ "action": "finish", "name": "gate", "message": "Touch the spec" }))
        .await;

    for (key, want) in case["expect"].as_mapping().expect("the case has expect") {
        match key.as_str().expect("expect keys are text") {
            "tool_error_prefix" => {
                assert_eq!(finished["isError"], json!(true), "{finished}");
                let prefix = want.as_str().expect("tool_error_prefix is text");
                assert!(result_text(&finished).starts_with(prefix), "{finished}");
            }
            "main_new_commits" => {
                assert_eq!(Some(commit_count(&app) - before), want.as_u64(), "{finished}");
            }
            "dir_exists" => assert_eq!(Some(path.exists()), want.as_bool(), "{}", path.display()),
            other => panic!("{GATE_CASE}: unknown expect key {other}"),
        }
    }
    world.close().await;
}
