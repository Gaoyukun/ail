mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{Dispatch, OrchestrationCommand};
use ail_engine::zones::sessions::Note;
use ail_engine::{Actor, Command, Reply};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, Daemon, dispatched, end_turn, goal_created, notes as notes_of, opened, script_input, turn_effect};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const PLUGIN_YAML: &str = "version: 1
roles:
  - {name: builder, executor: script, script: {mode: report_file, argv: [build], timeout_s: 30}, permissions: [workspace_read]}
  - {name: reviewer, executor: script, script: {mode: report_file, argv: [review], timeout_s: 30}, permissions: [workspace_read]}
  - {name: planner, executor: script, script: {mode: report_file, argv: [plan], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch]}
  - {name: approver, executor: script, script: {mode: report_file, argv: [approve], timeout_s: 30}, permissions: [workspace_read, workflow_verify]}
workflows:
  - name: build-review
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: build, role: builder}
      - {node: review, role: reviewer, rollback_to: build, max_rounds: 2}
  - name: epic
    role_class: architect
    graph: execute
    closing_mode: none
    chain:
      - {node: plan, role: planner}
      - {node: plan-review, role: approver, rollback_to: plan, max_rounds: 2}
";

async fn setup(dir: &Path, instance: &str) -> Bench {
    let bench = Bench::open(dir, instance).await;
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef77".to_string()),
                ]),
                files: BTreeMap::from([
                    ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
                    ("tools/.ail/plugin.yaml".to_string(), PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push config");
    assert!(matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));
    bench
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_blocking_revise_report_auto_passes_only_on_explicit_zero_blocking_count() {
    let dir = temp_dir();
    let bench = setup(dir.path(), "dev-e07-zero-blocking").await;
    let created = bench
        .create("Story", Some("tools/build-review"), "implement token filter")
        .await
        .expect("create Story");
    let (goal, workflow, _, _) = goal_created(&created);
    let daemon = Daemon::new();
    // Round 1: omitting `blocking_count` (even if `reason` begins with "0 blocking ...") MUST still roll back!
    // Round 2: explicit `"blocking_count": 0` auto-passes without wasting another rollback round.
    daemon
        .report("build", json!({ "state": "done", "summary": "built v1" }))
        .report(
            "review",
            json!({
                "state": "done",
                "verdict": "revise",
                "reason": "0 blocking issues in parser, but 1 crash in worker loop must be fixed.",
                "summary": "1 blocking crash in worker loop"
            }),
        )
        .report("build", json!({ "state": "done", "summary": "fixed worker crash" }))
        .report(
            "review",
            json!({
                "state": "done",
                "verdict": "revise",
                "blocking_count": 0,
                "reason": "Suggestion (non-blocking): consider renaming tmp_mask.",
                "summary": "0 blocking issues, 1 minor naming suggestion"
            }),
        );
    bench.drive(&daemon, &created).await;

    assert_eq!(bench.workflow(&workflow).await["state"], json!("done"));
    assert_eq!(bench.goal(&goal).await["state"], json!("completed"));
    assert_eq!(
        bench.rows("SELECT rounds FROM sessions WHERE workflow_id = ?1 AND node_id = 'review'", &workflow).await,
        [[json!(1)]],
        "first revise without blocking_count=0 rolled back once; second revise with blocking_count=0 auto-passed"
    );
    assert!(
        bench
            .journal_of(&goal)
            .await
            .iter()
            .any(|k| k == "workflow.review_auto_passed"),
        "journal records workflow.review_auto_passed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn orchestrator_mid_flight_done_with_only_verified_running_children_fast_holds_without_waking_review() {
    let dir = temp_dir();
    let bench = setup(dir.path(), "dev-e07-fast-hold").await;
    let created = bench.create("Epic", Some("tools/epic"), "multi-task parity").await.expect("create Epic");
    let (goal, architect, plan, _) = goal_created(&created);
    let (plan_t1, plan_i1) = opened(&bench, &plan).await;

    let child = bench
        .orchestrate_unapproved(
            Actor::Session(plan.clone()),
            OrchestrationCommand::WorkflowDispatch(Dispatch {
                project: "app".to_string(),
                template: "tools/build-review".to_string(),
                title: "card-1".to_string(),
                request: "do card 1".to_string(),
                goal_id: None,
                task_id: None,
                depends_on: Vec::new(),
                basis: Vec::new(),
                target_paths: Vec::new(),
                replaces: None,
                idempotency_key: None,
            }),
        )
        .await
        .expect("dispatch card-1");
    let (child_id, _, _) = dispatched(&child);

    // 1st architect turn has unverified card-1 -> enters plan-review normally
    let to_review = end_turn(&bench, &plan, &plan_t1, script_input(plan_i1), json!({ "state": "done", "summary": "dispatched card-1" })).await;
    assert!(notes_of(&to_review).iter().any(|n| matches!(n, Note::ChainMoved { to_node, .. } if to_node == "plan-review")));

    let review = bench.rows("SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = 'plan-review'", &architect).await[0][0]
        .as_str()
        .unwrap()
        .to_string();
    let (rev_t1, rev_i1) = opened(&bench, &review).await;
    bench.verify(Actor::Session(review.clone()), &child_id).await.expect("verify card-1");
    let back = end_turn(&bench, &review, &rev_t1, script_input(rev_i1), json!({ "state": "done", "verdict": "pass", "summary": "approved" })).await;
    let (plan_t2, plan_i2) = turn_effect(&back, "c2");
    let (plan_t2, plan_i2) = (plan_t2.to_string(), plan_i2.clone());

    // 2nd architect turn (e.g. unblocking a worker) dispatches 0 new unverified cards while card-1 is still running,
    // and mistakenly reports `done` instead of `progress` -> fast-holds in place without waking plan-review!
    let held = end_turn(&bench, &plan, &plan_t2, plan_i2, json!({ "state": "done", "summary": "answered worker question" })).await;
    assert!(
        !notes_of(&held).iter().any(|n| matches!(n, Note::ChainMoved { .. })),
        "fast-hold skips redundant plan->plan-review roundtrip: {:?}",
        notes_of(&held)
    );
    assert!(
        bench.journal_of(&goal).await.iter().any(|k| k == "workflow.orchestrator_fast_hold"),
        "journal records workflow.orchestrator_fast_hold"
    );
    assert_eq!(bench.workflow(&architect).await["state"], json!("running"));
}
