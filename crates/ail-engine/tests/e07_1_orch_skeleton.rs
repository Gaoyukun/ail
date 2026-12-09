mod support;

use ail_engine::Actor;
use ail_engine::zones::orchestration::{Dispatch, ModuleDispatch, OrchestrationCommand, scope_budget, workflow_state};
use ail_engine::zones::sessions::Note;
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, Daemon, all_notes, dispatched, end_turn, goal_created, opened, script_input, transitions};

fn work(title: &str, depends_on: &[&str]) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowDispatch(Dispatch {
        project: "app".to_string(),
        template: "implement".to_string(),
        title: title.to_string(),
        request: format!("{title}, please"),
        goal_id: None,
        task_id: None,
        depends_on: depends_on.iter().map(|id| id.to_string()).collect(),
        basis: Vec::new(),
        target_paths: Vec::new(),
        replaces: None,
        idempotency_key: None,
    })
}

fn moves(notes: &[Note]) -> Vec<(String, String, String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowTransition {
                workflow_id,
                from,
                to,
                trigger,
            } => Some((workflow_id.clone(), from.clone(), to.clone(), trigger.clone())),
            _ => None,
        })
        .collect()
}

fn step(workflow_id: &str, from: &str, to: &str, trigger: &str) -> (String, String, String, String) {
    (workflow_id.to_string(), from.to_string(), to.to_string(), trigger.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_1_successor_stays_pending_until_its_predecessor_is_done() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-1-pending").await;
    let created = bench.create("Epic", None, "rebuild billing").await.expect("create the Epic");
    let (goal_id, architect, architect_session, _) = goal_created(&created);
    let architect_row = bench.workflow(&architect).await;
    assert_eq!((&architect_row["role_class"], &architect_row["state"]), (&json!("architect"), &json!("running")));
    assert_eq!(architect_row["budget_scope_id"], json!(null), "an architect is anchored to no scope");
    let (architect_turn, architect_input) = opened(&bench, &architect_session).await;
    let by_architect = Actor::Session(architect_session.clone());

    let first = bench.orchestrate(by_architect.clone(), work("schema", &[])).await.expect("dispatch the first worker");
    let (first_id, first_state, first_session) = dispatched(&first);
    assert_eq!(first_state, "running");
    assert!(first_session.is_some(), "a workflow without predecessors starts a session");

    let second = bench
        .orchestrate(by_architect.clone(), work("api", &[first_id.as_str()]))
        .await
        .expect("dispatch the dependent worker");
    let (second_id, second_state, second_session) = dispatched(&second);
    assert_eq!((second_state.as_str(), second_session), ("pending", None));
    assert!(second.effects.is_empty(), "a pending workflow opens nothing: {:?}", second.effects);
    assert!(bench.sessions_of(&second_id).await.is_empty());
    let row = bench.workflow(&second_id).await;
    assert_eq!(
        (&row["state"], &row["parent_workflow_id"], &row["budget_scope_id"]),
        (&json!("pending"), &json!(architect), &json!(format!("{goal_id}/")))
    );
    assert_eq!(
        bench.rows("SELECT from_id, kind FROM workflow_edges WHERE to_id = ?1", &second_id).await,
        [[json!(first_id), json!("depends_on")]]
    );

    let budget = {
        let goal_id = goal_id.clone();
        bench.read(move |conn| scope_budget(conn, &goal_id, None)).await.expect("the Epic top scope")
    };
    assert_eq!(budget.scope_id, format!("{goal_id}/"));
    assert_eq!((budget.execute.used, budget.execute.limit, budget.execute.remaining), (2, 20, 18));
    assert_eq!((budget.explore.used, budget.explore.limit, budget.explore.remaining), (0, 20, 20));

    let daemon = Daemon::new();
    daemon
        .report("work", json!({ "state": "done", "summary": "schema ready" }))
        .report("work", json!({ "state": "done", "summary": "api ready" }));
    let answered = bench.drive(&daemon, &first).await;
    assert_eq!(
        moves(&all_notes(&answered)),
        [
            step(&first_id, "running", "done", "report"),
            step(&second_id, "pending", "running", "dependencies_done"),
            step(&second_id, "running", "done", "report"),
        ]
    );
    assert_eq!(bench.sessions_of(&second_id).await.len(), 1, "the successor got its session");
    assert_eq!(bench.goal(&goal_id).await["state"], json!("running"), "the architect still runs");

    let ended = end_turn(&bench, &architect_session, &architect_turn, script_input(architect_input), json!({ "state": "done", "summary": "billing rebuilt" })).await;
    assert_eq!(
        transitions(&all_notes(&[ended])),
        [
            "workflow running->done by report".to_string(),
            format!("goal running->completed by workflow {architect} done"),
        ]
    );
    let after = {
        let goal_id = goal_id.clone();
        bench.read(move |conn| scope_budget(conn, &goal_id, None)).await.expect("the Epic top scope")
    };
    assert_eq!((after.execute.used, after.execute.remaining), (2, 18), "finished children are not refunded");
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_1_queued_session_materializes_queued_then_running() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-1-queued").await;
    let created = bench.create("Story", None, "tidy logs").await.expect("create the Story");
    let (_, workflow_id, session_id, _) = goal_created(&created);
    assert_eq!(state_of(&bench, &workflow_id).await, "running");
    let queued = bench
        .execute("UPDATE sessions SET status = 'queued', queued_at = 5 WHERE id = ?1", &session_id)
        .await;
    assert_eq!(queued, 1);
    assert_eq!(state_of(&bench, &workflow_id).await, "queued");
    bench
        .execute("UPDATE sessions SET status = 'running', queued_at = NULL WHERE id = ?1", &session_id)
        .await;
    assert_eq!(state_of(&bench, &workflow_id).await, "running");
}

async fn state_of(bench: &Bench, workflow_id: &str) -> &'static str {
    let workflow_id = workflow_id.to_string();
    bench
        .read(move |conn| workflow_state(conn, &workflow_id))
        .await
        .expect("derive the workflow state")
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_1_module_owner_counts_in_the_top_scope_and_its_workers_in_its_own() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-1-module").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (goal_id, architect, architect_session, _) = goal_created(&created);
    let owner = bench
        .orchestrate(
            Actor::Session(architect_session.clone()),
            OrchestrationCommand::ModuleDispatch(ModuleDispatch {
                project: "app".to_string(),
                module_name: "ledger".to_string(),
                title: "own the ledger".to_string(),
                request: "own the ledger module".to_string(),
                template: None,
                task_id: None,
                depends_on: Vec::new(),
                basis: Vec::new(),
                replaces: None,
                adopt_children: None,
                idempotency_key: None,
            }),
        )
        .await
        .expect("dispatch a module owner");
    let (owner_id, owner_state, owner_session) = dispatched(&owner);
    assert_eq!(owner_state, "running");
    let row = bench.workflow(&owner_id).await;
    assert_eq!(
        (&row["role_class"], &row["module_name"], &row["parent_workflow_id"], &row["budget_scope_id"]),
        (&json!("module_owner"), &json!("ledger"), &json!(architect), &json!(format!("{goal_id}/")))
    );
    let worker = bench
        .orchestrate(Actor::Session(owner_session.expect("the owner session")), work("entries", &[]))
        .await
        .expect("the module owner dispatches a worker");
    let (worker_id, _, _) = dispatched(&worker);
    let row = bench.workflow(&worker_id).await;
    assert_eq!(
        (&row["parent_workflow_id"], &row["module_name"], &row["budget_scope_id"]),
        (&json!(owner_id), &json!(null), &json!(format!("{goal_id}/ledger")))
    );
    let (top, module) = {
        let goal_id = goal_id.clone();
        bench
            .read(move |conn| Ok((scope_budget(conn, &goal_id, None)?, scope_budget(conn, &goal_id, Some("ledger"))?)))
            .await
            .expect("both scopes")
    };
    assert_eq!((top.execute.used, top.execute.remaining), (1, 19));
    assert_eq!((module.execute.used, module.execute.limit, module.execute.remaining), (1, 20, 19));
}
