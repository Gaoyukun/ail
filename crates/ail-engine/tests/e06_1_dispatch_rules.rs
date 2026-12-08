mod support;

use ail_engine::zones::orchestration::OrchestrationCommand;
use ail_engine::{AUTHZ_DENIED, Actor, INVALID_ARGUMENT};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, goal_created, module, receipt, work};

async fn footprint(bench: &Bench) -> (i64, i64) {
    (bench.count("workflows").await, bench.count("sessions").await)
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_1_story_takes_no_orchestrator() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-1-story").await;
    let router = bench.router().await;

    let architect_root = bench
        .orchestrate(
            Actor::Session(router.clone()),
            OrchestrationCommand::CreateGoal {
                kind: "Story".to_string(),
                project: "app".to_string(),
                title: "tidy logs".to_string(),
                request: None,
                template: Some("architect".to_string()),
                inputs: None,
                idempotency_key: None,
            },
        )
        .await
        .expect_err("a Story does not start with an architect");
    assert_eq!(architect_root.code, INVALID_ARGUMENT, "{architect_root}");

    let created = bench
        .orchestrate(
            Actor::Session(router.clone()),
            OrchestrationCommand::CreateGoal {
                kind: "Story".to_string(),
                project: "app".to_string(),
                title: "tidy logs".to_string(),
                request: None,
                template: None,
                inputs: None,
                idempotency_key: None,
            },
        )
        .await
        .expect("the Router creates a Story");
    let (goal_id, worker, worker_session, _) = goal_created(&created);
    let before = footprint(&bench).await;

    let mut architect = work("architect", "plan it");
    architect.goal_id = Some(goal_id.clone());
    let err = bench.dispatch(&router, architect).await.expect_err("no architect inside a Story");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");
    assert_eq!(err.details.as_ref().map(|d| &d["goal_id"]), Some(&json!(goal_id)), "{err:?}");

    let mut owner = work("module-owner", "own it");
    owner.goal_id = Some(goal_id.clone());
    let err = bench.dispatch(&router, owner).await.expect_err("no module owner through workflow_dispatch");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");

    let err = bench.dispatch_module(&router, module("ledger")).await.expect_err("the Router dispatches no module owner");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");

    let err = bench
        .dispatch_module(&worker_session, module("ledger"))
        .await
        .expect_err("a Story worker dispatches no module owner");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");
    assert!(err.message.contains(&worker), "{err}");

    let err = bench
        .dispatch(&worker_session, work("implement", "help"))
        .await
        .expect_err("a worker dispatches nothing");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");

    assert_eq!(footprint(&bench).await, before, "a refused dispatch writes no row and opens no session");
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_1_layers_stop_at_module_owners_and_goals_come_from_the_router() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-1-layers").await;
    let router = bench.router().await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (goal_id, _, architect_session, _) = goal_created(&created);

    let mut into_epic = work("implement", "sneak in");
    into_epic.goal_id = Some(goal_id.clone());
    let err = bench.dispatch(&router, into_epic).await.expect_err("the Router stays out of an Epic");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");

    let owner = bench.dispatch_module(&architect_session, module("ledger")).await.expect("the architect dispatches a module owner");
    let (_, state, owner_session, _, _) = receipt(&owner);
    assert_eq!(state, "running");
    let owner_session = owner_session.expect("a running module owner has a session");
    let before = footprint(&bench).await;

    let err = bench
        .dispatch_module(&owner_session, module("ledger-sub"))
        .await
        .expect_err("a module owner nests no orchestrator");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");

    let err = bench
        .orchestrate(
            Actor::Session(architect_session.clone()),
            OrchestrationCommand::CreateGoal {
                kind: "Story".to_string(),
                project: "app".to_string(),
                title: "side quest".to_string(),
                request: None,
                template: None,
                inputs: None,
                idempotency_key: None,
            },
        )
        .await
        .expect_err("only the Router or a person creates goals");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");

    assert_eq!(footprint(&bench).await, before, "a refused call writes no row and opens no session");
}
