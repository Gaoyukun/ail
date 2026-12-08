mod support;

use std::fs;

use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::world::{World, session_opens};

const CLIENT: &str = "c1";

const PLUGIN_YAML: &str = "version: 1
roles:
  - {name: coder, prompt: prompts/coder.md, permissions: [workspace_read]}
  - {name: critic, prompt: prompts/critic.md, permissions: [workspace_read]}
workflows:
  - name: code-review
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: implement, role: coder}
      - {node: review, role: critic}
";

struct Story {
    world: World,
    goal_id: String,
    workflow_id: String,
    implement: String,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

async fn story(instance: &str, root: &std::path::Path) -> Story {
    let world = World::open(root, instance, &[CLIENT]).await;
    world
        .configure_files(
            CLIENT,
            CLIENT,
            PLUGIN_YAML,
            "",
            &[(".ail/prompts/coder.md", "Write the code."), (".ail/prompts/critic.md", "Review the change.")],
        )
        .await;
    let (status, body) = world
        .put(
            "/api/cfg/harness-bindings",
            json!({ "items": [
                { "scope": "tier", "key": "default", "harness": "claude" },
                { "scope": "role", "key": "tools/coder", "harness": "claude", "model": "m2", "thinking": "high" }
            ] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let path = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.json");
    let scenario = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut scenario: Value =
        serde_json::from_str(&scenario).unwrap_or_else(|e| panic!("{} is not JSON ({e}): {scenario}", path.display()));
    let report = json!({ "state": "done", "summary": "node finished" });
    scenario["envelope_steps"] = json!([
        { "agent_message_chunk": format!("Finished.\n```ail-report\n{report}\n```") },
        { "end": "end_turn" }
    ]);
    fs::write(&path, scenario.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));

    let (status, created) = world
        .post(
            "/api/goals",
            json!({ "kind": "Story", "project": "app", "title": "add search", "template": "tools/code-review" }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    Story {
        goal_id: text(&created["goal_id"]),
        workflow_id: text(&created["workflow_ids"][0]),
        implement: text(&created["session_ids"][0]),
        world,
    }
}

async fn node_done(world: &World, session: &str) -> Value {
    world
        .wait_get(&format!("/api/sessions/{session}"), "the model node reports done", |status, body| {
            status == 200 && body["task_state"] == json!("done") && body["status"] == json!("ready")
        })
        .await
}

fn first_turn(detail: &Value) -> &Value {
    let turns = detail["turns"].as_array().expect("turns");
    assert_eq!(turns.len(), 1, "one turn per node: {detail}");
    let turn = &turns[0];
    assert_eq!(
        (&turn["trigger"], &turn["outcome"], &turn["report"]["state"]),
        (&json!("instruction"), &json!("completed"), &json!("done")),
        "{turn}"
    );
    turn
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_1_llm_story_over_post_goals_opens_a_real_acp_session_from_the_binding() {
    let root = temp_dir();
    let story = story("dev-e07-1-llm-desk", root.path()).await;
    let detail = node_done(&story.world, &story.implement).await;
    assert_eq!(
        [&detail["owner"], &detail["node_id"], &detail["harness"], &detail["model"], &detail["thinking"], &detail["client"]],
        [&json!("workflow"), &json!("implement"), &json!("claude"), &json!("m2"), &json!("high"), &json!(CLIENT)],
        "{detail}"
    );
    assert_eq!((&detail["interactive"], &detail["process_alive"]), (&json!(true), &json!(true)), "{detail}");
    let turn = first_turn(&detail);
    let blocks = story.world.turn_blocks(&story.implement, &text(&turn["id"])).await;
    let instruction = blocks
        .iter()
        .find(|block| block["kind"] == json!("event_envelope"))
        .unwrap_or_else(|| panic!("the first turn starts from the instruction: {blocks:?}"));
    assert_eq!(
        instruction["content"],
        json!({ "text": "add search", "title": "add search", "workflow_id": story.workflow_id, "node_id": "implement" })
    );
    assert!(
        session_opens(&story.world.root.join(format!("agents-{CLIENT}"))).contains(&"session/new".to_string()),
        "the mock agent got a real ACP session/new"
    );
    story.world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_story_ail_reports_move_the_chain_to_review_and_complete_it() {
    let root = temp_dir();
    let story = story("dev-e07-2-llm-desk", root.path()).await;
    node_done(&story.world, &story.implement).await;
    let goal = story.world.settled_goal(&story.goal_id, "completed").await;
    let workflow = goal["workflows"]
        .as_array()
        .expect("workflows")
        .iter()
        .find(|w| w["id"] == json!(story.workflow_id))
        .unwrap_or_else(|| panic!("the Story lists its workflow: {goal}"))
        .clone();
    assert_eq!(workflow["state"], json!("done"), "{workflow}");
    let review: String = story
        .world
        .desk_db()
        .query_row(
            "SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = 'review'",
            [&story.workflow_id],
            |row| row.get(0),
        )
        .expect("the chain moved to review and opened its session");
    let detail = node_done(&story.world, &review).await;
    assert_eq!(
        [&detail["harness"], &detail["model"], &detail["thinking"], &detail["interactive"]],
        [&json!("claude"), &Value::Null, &Value::Null, &json!(true)],
        "the critic falls back to tier default: {detail}"
    );
    first_turn(&detail);
    let opens = session_opens(&story.world.root.join(format!("agents-{CLIENT}")));
    assert_eq!(opens, ["session/new", "session/new"], "one real ACP session per model node");
    story.world.close().await;
}
