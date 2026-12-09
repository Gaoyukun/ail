mod support;

use std::path::{Path, PathBuf};

use ail_engine::zones::orchestration::{Dispatch, OrchestrationCommand, OrchestrationReply};
use ail_engine::{Actor, Command, Reply};
use ail_testkit::{assert_event_contract, capture, commit_count, git, temp_dir};
use serde_json::{Map, Value, json};

use support::world::World;

const CLIENT: &str = "c1";
const TITLE: &str = "ship the login";

fn plugin_yaml() -> String {
    let built = json!({ "state": "done", "summary": "built" }).to_string();
    let passed = json!({ "state": "done", "summary": "looks right", "verdict": "pass" }).to_string();
    let waiting = json!({ "state": "progress", "summary": "waiting for the workers", "wake_after_s": 1800 }).to_string();
    format!(
        "version: 1
roles:
  - name: planner
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--write-report', '{waiting}'], timeout_s: 120}}
    permissions: [workspace_read, workflow_dispatch]
  - name: builder
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--commit', 'src/login.txt', 'login page', '--commit', 'src/login_test.txt', 'login tests', '--write-report', '{built}']
      timeout_s: 120
    permissions: [workspace_read]
  - name: reviewer
    executor: script
    script: {{mode: report_file, argv: ['FIXTURE', '--write-report', '{passed}'], timeout_s: 120}}
    permissions: [workspace_read]
workflows:
  - {{name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{{node: plan, role: planner}}]}}
  - name: ship
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {{node: implement, role: builder}}
      - {{node: review, role: reviewer, rollback_to: implement, max_rounds: 2}}
"
    )
}

struct Stage {
    world: World,
    goal: String,
    architect: String,
    app: PathBuf,
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        let world = World::open(root, instance, &[CLIENT]).await;
        world.configure(CLIENT, CLIENT, &plugin_yaml()).await;
        let (status, created) = world
            .post(
                "/api/goals",
                json!({ "kind": "Epic", "project": "app", "title": "rebuild the login", "template": "tools/plan-flow" }),
            )
            .await;
        assert_eq!(status, 200, "{created}");
        let app = world.projects(CLIENT).join("app");
        Stage {
            goal: text(&created["goal_id"]),
            architect: text(&created["session_ids"][0]),
            world,
            app,
        }
    }

    async fn dispatch(&self, template: &str, task: &str) -> String {
        let reply = self
            .world
            .desk
            .apply(
                Actor::Session(self.architect.clone()),
                Command::Orchestration(OrchestrationCommand::WorkflowDispatch(Dispatch {
                    project: "app".to_string(),
                    template: template.to_string(),
                    title: TITLE.to_string(),
                    request: "build the login page".to_string(),
                    goal_id: None,
                    task_id: Some(task.to_string()),
                    depends_on: Vec::new(),
                    basis: Vec::new(),
                    target_paths: Vec::new(),
                    replaces: None,
                    idempotency_key: None,
                })),
            )
            .await
            .expect("dispatch the git_archive worker");
        let Reply::Orchestration(OrchestrationReply::Dispatched { workflow_id, state, .. }) = reply else {
            panic!("not a dispatch: {reply:?}");
        };
        assert_eq!(state, "pending", "the worker waits for approval");
        let approved = self.world.verify(&workflow_id).await;
        assert_eq!(approved["state"], json!("queued"), "the approved worker waits for its worktree: {approved}");
        workflow_id
    }

    async fn settled(&self, workflow: &str, state: &str) -> Value {
        let goal = self
            .world
            .wait_get(&format!("/api/goals/{}", self.goal), &format!("workflow {workflow} becomes {state}"), |status, body| {
                status == 200
                    && body["workflows"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|w| w["id"] == json!(workflow) && w["state"] == json!(state)))
            })
            .await;
        goal["workflows"]
            .as_array()
            .and_then(|items| items.iter().find(|w| w["id"] == json!(workflow)).cloned())
            .expect("the workflow")
    }

    fn row(&self, sql: &str, id: &str) -> (Option<String>, Option<String>) {
        self.world
            .desk_db()
            .query_row(sql, [id], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap_or_else(|e| panic!("{sql} for {id}: {e}"))
    }

    fn worktree(&self, task: &str) -> PathBuf {
        self.world.projects(CLIENT).join(".worktrees").join(task).join("app")
    }

    fn branch(&self, task: &str) -> String {
        git(&self.app, &["branch", "--list", &format!("ail/{task}")])
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

fn of(records: Vec<Map<String, Value>>, workflow: &str) -> Vec<Map<String, Value>> {
    records.into_iter().filter(|record| record["workflow_id"] == json!(workflow)).collect()
}

fn field(records: &[Map<String, Value>], key: &str) -> Vec<Value> {
    records.iter().map(|record| record[key].clone()).collect()
}

fn assert_squash(stage: &Stage, task: &str, base: &str, files: &[&str]) -> String {
    let head = git(&stage.app, &["rev-parse", "HEAD"]);
    assert_eq!(git(&stage.app, &["rev-parse", "HEAD^"]), base, "exactly one commit lands on the target branch");
    let message = git(&stage.app, &["log", "-1", "--format=%B"]);
    assert!(message.starts_with(TITLE), "{message}");
    assert!(message.contains(&format!("Ail-Task: {task}")), "{message}");
    assert!(message.contains("Ail-Worktree: "), "{message}");
    let landed = git(&stage.app, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(landed.lines().collect::<Vec<_>>(), files);
    assert!(!stage.worktree(task).exists(), "the worktree directory is removed");
    assert_eq!(stage.branch(task), "", "the temporary branch is deleted");
    head
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_closing_desk_lands_one_squash_commit_with_real_git() {
    const INSTANCE: &str = "dev-e07-2-closing-desk";
    const TASK: &str = "261205-login";
    let logs = capture();
    let root = temp_dir();
    let stage = Stage::open(root.path(), INSTANCE).await;
    let before = commit_count(&stage.app);
    let base = git(&stage.app, &["rev-parse", "HEAD"]);

    let workflow = stage.dispatch("tools/ship", TASK).await;
    stage.settled(&workflow, "done").await;

    assert_eq!(commit_count(&stage.app), before + 1);
    let head = assert_squash(&stage, TASK, &base, &["src/login.txt", "src/login_test.txt"]);
    let (state, merged) = stage.row("SELECT state, merged_commit FROM worktrees WHERE workflow_id = ?1", &workflow);
    assert_eq!((state.as_deref(), merged.as_deref()), (Some("merged"), Some(head.as_str())));
    let (closing, verified) = stage.row("SELECT closing_state, verified_commit FROM workflows WHERE id = ?1", &workflow);
    assert_eq!(closing.as_deref(), Some("done"));
    let verified = verified.expect("the review pass records the verified commit");
    assert_eq!(git(&stage.app, &["log", "-1", "--format=%s", &verified]), "login tests");

    let closings = of(logs.named(INSTANCE, "workflow.closing"), &workflow);
    assert_eq!(field(&closings, "closing_state"), [json!("running"), json!("done")]);
    for record in &closings {
        assert_event_contract(record, "workflow.closing");
    }
    let passes = of(logs.named(INSTANCE, "workflow.verified_commit"), &workflow);
    let [pass] = passes.as_slice() else {
        panic!("one pass is verified: {passes:?}");
    };
    assert_event_contract(pass, "workflow.verified_commit");
    assert_eq!(
        (&pass["node_id"], &pass["commit"], &pass["ok"]),
        (&json!("review"), &json!(verified), &json!(true))
    );
    stage.world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_closing_desk_a_dirty_checkout_fails_the_landing_until_retried() {
    const INSTANCE: &str = "dev-e07-8-closing-desk";
    const TASK: &str = "261205-dirty";
    let logs = capture();
    let root = temp_dir();
    let stage = Stage::open(root.path(), INSTANCE).await;
    let before = commit_count(&stage.app);
    let base = git(&stage.app, &["rev-parse", "HEAD"]);
    let stray = stage.app.join("stray.txt");
    std::fs::write(&stray, "uncommitted\n").expect("write a stray file into the target checkout");

    let workflow = stage.dispatch("tools/ship", TASK).await;
    stage.settled(&workflow, "failed").await;

    let (kind, reason) = stage.row("SELECT fault_kind, fault_reason FROM workflows WHERE id = ?1", &workflow);
    assert_eq!(kind.as_deref(), Some("closing_failed"), "{reason:?}");
    assert!(reason.as_deref().is_some_and(|reason| reason.contains("CHECKOUT_DIRTY")), "{reason:?}");
    assert_eq!(commit_count(&stage.app), before, "nothing lands");
    assert!(stage.worktree(TASK).exists(), "the failed closing keeps the worktree");
    assert_ne!(stage.branch(TASK), "", "the failed closing keeps the branch");
    let rejections: Vec<_> = logs
        .named(INSTANCE, "worktree.rejected")
        .into_iter()
        .filter(|record| record["name"] == json!(TASK))
        .collect();
    let [rejection] = rejections.as_slice() else {
        panic!("one landing is rejected: {rejections:?}");
    };
    assert_event_contract(rejection, "worktree.rejected");
    assert_eq!((&rejection["project"], &rejection["code"]), (&json!("app"), &json!("CHECKOUT_DIRTY")));
    let faults = of(logs.named(INSTANCE, "workflow.fault"), &workflow);
    assert_eq!(field(&faults, "action"), [json!("set")]);
    assert_event_contract(&faults[0], "workflow.fault");
    assert_eq!(faults[0]["kind"], json!("closing_failed"));

    std::fs::remove_file(&stray).expect("clean the target checkout");
    let retry = format!("/api/workflows/{workflow}/retry-closing");
    let (status, body) = stage.world.post(&retry, json!({})).await;
    assert_eq!((status, &body), (200, &json!({ "workflow_id": workflow })));
    stage.settled(&workflow, "done").await;

    assert_eq!(commit_count(&stage.app), before + 1);
    assert_squash(&stage, TASK, &base, &["src/login.txt", "src/login_test.txt"]);
    let faults = of(logs.named(INSTANCE, "workflow.fault"), &workflow);
    assert_eq!(field(&faults, "action"), [json!("set"), json!("cleared")]);
    let closings = of(logs.named(INSTANCE, "workflow.closing"), &workflow);
    assert_eq!(field(&closings, "closing_state"), [json!("running"), json!("running"), json!("done")]);
    let (status, body) = stage.world.post(&retry, json!({})).await;
    assert_eq!((status, &body["code"]), (400, &json!("INVALID_ARGUMENT")), "{body}");
    stage.world.close().await;
}
