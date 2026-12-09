mod support;

use ail_engine::zones::orchestration::{Dispatch, OrchestrationCommand, OrchestrationReply};
use ail_engine::{Actor, Command, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::world::World;

const CLIENT: &str = "c1";
const ARCHITECT_SLEEP_MS: u64 = 6000;

fn plugin_yaml() -> String {
    format!(
        "version: 1
roles:
  - name: planner
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--sleep-ms', '{ARCHITECT_SLEEP_MS}', '--write-report', '{{\"state\":\"done\",\"summary\":\"planned\"}}']
      timeout_s: 120
    permissions: [workspace_read, workflow_dispatch]
  - name: builder
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{{\"state\":\"done\",\"summary\":\"built\"}}']
      timeout_s: 120
    permissions: [workspace_read]
workflows:
  - {{name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{{node: plan, role: planner}}]}}
  - {{name: build-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: build, role: builder}}]}}
"
    )
}

fn build(title: &str, depends_on: &[&str]) -> Command {
    Command::Orchestration(OrchestrationCommand::WorkflowDispatch(Dispatch {
        project: "app".to_string(),
        template: "tools/build-flow".to_string(),
        title: title.to_string(),
        request: format!("build the {title}"),
        goal_id: None,
        task_id: None,
        depends_on: depends_on.iter().map(|id| id.to_string()).collect(),
        basis: Vec::new(),
        target_paths: Vec::new(),
        replaces: None,
        idempotency_key: None,
    }))
}

fn dispatched(reply: Reply) -> (String, String) {
    let Reply::Orchestration(OrchestrationReply::Dispatched { workflow_id, state, .. }) = reply else {
        panic!("not a dispatch: {reply:?}");
    };
    (workflow_id, state)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_1_desk_epic_architect_dispatches_two_dependent_workflows() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e07-1-desk", &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &plugin_yaml()).await;

    let (status, untitled) = world
        .post("/api/goals", json!({ "kind": "Epic", "project": "app", "template": "tools/plan-flow" }))
        .await;
    assert_eq!((status, &untitled["code"]), (400, &json!("INVALID_ARGUMENT")), "{untitled}");

    let (status, created) = world
        .post(
            "/api/goals",
            json!({ "kind": "Epic", "project": "app", "title": "rebuild billing", "template": "tools/plan-flow" }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let goal_id = text(&created["goal_id"]);
    let architect = text(&created["workflow_ids"][0]);
    let session = text(&created["session_ids"][0]);
    world
        .wait_get(&format!("/api/sessions/{session}"), "the architect turn starts", |status, body| {
            status == 200 && body["turns"].as_array().is_some_and(|turns| !turns.is_empty())
        })
        .await;

    let by_architect = Actor::Session(session.clone());
    let (first, first_state) = dispatched(
        world
            .desk
            .apply(by_architect.clone(), build("schema", &[]))
            .await
            .expect("dispatch the first worker"),
    );
    assert_eq!(first_state, "pending");
    let (second, second_state) = dispatched(
        world
            .desk
            .apply(by_architect, build("api", &[first.as_str()]))
            .await
            .expect("dispatch the dependent worker"),
    );
    assert_eq!(second_state, "pending");
    let waiting = world.verify(&second).await;
    assert_eq!((&waiting["state"], &waiting["session_id"]), (&json!("pending"), &Value::Null), "{waiting}");
    let started = world.verify(&first).await;
    assert_eq!(started["state"], json!("running"), "{started}");
    assert!(started["session_id"].is_string(), "{started}");

    let goal = world
        .wait_get(&format!("/api/goals/{goal_id}"), "the Epic completes", |status, body| {
            status == 200 && body["state"] == json!("completed")
        })
        .await;
    let workflows = goal["workflows"].as_array().expect("workflows");
    let find = |id: &str| {
        workflows
            .iter()
            .find(|w| w["id"] == json!(id))
            .unwrap_or_else(|| panic!("goal {goal_id} lists workflow {id}: {goal}"))
    };
    assert_eq!(find(&architect)["role_class"], json!("architect"));
    for child in [&first, &second] {
        let row = find(child);
        assert_eq!((&row["state"], &row["parent_workflow_id"]), (&json!("done"), &json!(architect)), "{row}");
    }
    assert!(
        goal["edges"]
            .as_array()
            .expect("edges")
            .contains(&json!({ "from": first, "to": second, "kind": "depends_on" })),
        "{goal}"
    );
    world.close().await;
}
