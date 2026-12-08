mod support;

use std::fs;

use ail_testkit::{git, temp_dir};
use serde_json::{Value, json};

use support::world::World;

const CLIENT: &str = "c1";
const TASK: &str = "261205-search";
const TITLE: &str = "add search";

fn plugin_yaml() -> String {
    let passed = json!({ "state": "done", "summary": "looks right", "verdict": "pass" }).to_string();
    format!(
        "version: 1
roles:
  - {{name: coder, prompt: prompts/coder.md, permissions: [workspace_read, workspace_write]}}
  - name: reviewer
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--write-report', '{passed}'], timeout_s: 120}}
    permissions: [workspace_read]
workflows:
  - name: implement
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {{node: implement, role: coder}}
      - {{node: review, role: reviewer, rollback_to: implement, max_rounds: 2}}
"
    )
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

fn script_agent(world: &World, steps: Value) {
    let path = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.json");
    let scenario = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut scenario: Value =
        serde_json::from_str(&scenario).unwrap_or_else(|e| panic!("{} is not JSON ({e}): {scenario}", path.display()));
    scenario["envelope_steps"] = steps;
    fs::write(&path, scenario.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_9_a_story_without_a_task_binds_the_task_its_node_reports_and_lands_the_task_record() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e07-9-story", &[CLIENT]).await;
    world
        .configure_files(CLIENT, CLIENT, &plugin_yaml(), "", &[(".ail/prompts/coder.md", "Write the code.")])
        .await;
    let record = format!(".ail/tasks/{TASK}/task.md");
    let report = json!({ "state": "done", "summary": "task recorded", "task_id": TASK });
    script_agent(
        &world,
        json!([
            { "mcp_call": { "name": "write", "arguments": { "path": record, "content": "# add search\n" } } },
            { "mcp_call": { "name": "run", "arguments": { "command": "git add -A" } } },
            { "mcp_call": { "name": "run", "arguments": { "command": "git commit -q -m \"task record\"" } } },
            { "agent_message_chunk": format!("Recorded.\n```ail-report\n{report}\n```") },
            { "end": "end_turn" }
        ]),
    );
    let app = world.projects(CLIENT).join("app");
    let base = git(&app, &["rev-parse", "HEAD"]);

    let (status, created) = world
        .post("/api/goals", json!({ "kind": "Story", "project": "app", "title": TITLE, "template": "tools/implement" }))
        .await;
    assert_eq!(status, 200, "{created}");
    let goal = text(&created["goal_id"]);
    let workflow = text(&created["workflow_ids"][0]);
    world.settled_goal(&goal, "completed").await;

    let bound: Option<String> = world
        .desk_db()
        .query_row("SELECT task_id FROM workflows WHERE id = ?1", [&workflow], |row| row.get(0))
        .expect("read the workflow");
    assert_eq!(bound.as_deref(), Some(TASK), "the first report binds its task");
    assert_eq!(git(&app, &["rev-parse", "HEAD^"]), base, "exactly one squash commit lands");
    let landed = git(&app, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(landed.lines().collect::<Vec<_>>(), [record.as_str()], "the landed commit carries the task record");
    let message = git(&app, &["log", "-1", "--format=%B"]);
    assert!(message.starts_with(TITLE), "{message}");
    assert!(message.contains(&format!("Ail-Task: {TASK}")), "{message}");
    let worktree = world.projects(CLIENT).join(".worktrees").join(&workflow).join("app");
    assert!(!worktree.exists(), "the worktree named after the workflow is removed: {}", worktree.display());
    let alive: bool = world
        .desk_db()
        .query_row(
            "SELECT process_alive FROM sessions WHERE workflow_id = ?1 AND node_id = 'implement'",
            [&workflow],
            |row| row.get(0),
        )
        .expect("read the node session");
    assert!(alive, "the node session's Harness was still running when its worktree was removed");
    assert_eq!(git(&app, &["branch", "--list", &format!("ail/{workflow}")]), "", "the temporary branch is deleted");
    assert_eq!(git(&app, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    world.close().await;
}
