mod support;

use ail_engine::zones::orchestration::scope_budget;
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, Daemon, all_notes, goal_created, transitions};

#[tokio::test(flavor = "multi_thread")]
async fn e06_2_story_tail_done_without_next_completes_the_goal() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-2-skeleton").await;
    let created = bench.create("Story", None, "fix the login form").await.expect("create the Story");
    let (goal_id, workflow_id, session_id, notes) = goal_created(&created);
    assert_eq!(transitions(&notes), ["workflow pending->running by created"]);

    let workflow = bench.workflow(&workflow_id).await;
    assert_eq!(workflow["role_class"], json!("worker"));
    assert_eq!(workflow["intent"], json!("implement"));
    assert_eq!(workflow["template"], json!("official/worker"));
    assert_eq!(workflow["request"], json!("fix the login form"));
    assert_eq!(workflow["parent_workflow_id"], json!(null));
    assert_eq!(workflow["budget_scope_id"], json!(format!("{goal_id}/")));
    assert_eq!(bench.session(&session_id).await["node_id"], json!("work"));
    let budget = {
        let goal_id = goal_id.clone();
        bench.read(move |conn| scope_budget(conn, &goal_id, None)).await.expect("the Story scope")
    };
    assert_eq!(
        (budget.explore.used, budget.explore.limit, budget.execute.used, budget.execute.limit, budget.execute.remaining),
        (0, 4, 1, 8, 7)
    );

    let daemon = Daemon::new();
    daemon.report("work", json!({ "state": "done", "summary": "fixed" }));
    let answered = bench.drive(&daemon, &created).await;
    assert_eq!(
        transitions(&all_notes(&answered)),
        [
            "workflow running->done by report".to_string(),
            format!("goal running->completed by workflow {workflow_id} done"),
        ]
    );
    let goal = bench.goal(&goal_id).await;
    assert_eq!((&goal["kind"], &goal["state"], &goal["pending_handoffs"]), (&json!("Story"), &json!("completed"), &json!(0)));
    assert!(goal["finished_at"].is_i64(), "{goal}");
    assert_eq!(
        bench.journal_of(&goal_id).await.iter().filter(|kind| *kind == "goal.transition").count(),
        1,
        "the goal transition is journaled in the same transaction"
    );
}
