mod support;

use ail_engine::zones::orchestration::{GOAL_TERMINATED, IDEMPOTENCY_CONFLICT, OrchestrationCommand};
use ail_engine::{Actor, INVALID_ARGUMENT, NOT_FOUND};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, Daemon, goal_created, ids, module, receipt, work};

#[tokio::test(flavor = "multi_thread")]
async fn e06_3_sources_without_dependencies_run_side_by_side_at_the_epic_top() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-3-sources").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (_, architect, architect_session, _) = goal_created(&created);

    let ledger = bench.dispatch_module(&architect_session, module("ledger")).await.expect("module owner ledger");
    let billing = bench.dispatch_module(&architect_session, module("billing")).await.expect("module owner billing");
    let schema = bench.dispatch(&architect_session, work("implement", "schema")).await.expect("a top worker");
    let docs = bench.dispatch(&architect_session, work("implement", "docs")).await.expect("another top worker");
    for outcome in [&ledger, &billing, &schema, &docs] {
        let (id, state, session, _, _) = receipt(outcome);
        assert_eq!(state, "running", "{id} starts at once");
        assert!(session.is_some(), "{id} has a session");
        assert_eq!(bench.workflow(&id).await["parent_workflow_id"], json!(architect));
    }

    let err = bench
        .dispatch_module(&architect_session, module("ledger"))
        .await
        .expect_err("a module has one active owner");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");
    let (ledger_id, ..) = receipt(&ledger);
    assert_eq!(err.details.as_ref().map(|d| &d["active_workflow_id"]), Some(&json!(ledger_id)), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_3_depends_on_links_siblings_of_one_scope_and_one_graph() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-3-scope").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (_, architect, architect_session, _) = goal_created(&created);
    let other = bench.create("Story", None, "elsewhere").await.expect("another goal");
    let (_, foreign, _, _) = goal_created(&other);

    let (top, ..) = receipt(&bench.dispatch(&architect_session, work("implement", "schema")).await.expect("top worker"));
    let (owner, _, owner_session, _, _) =
        receipt(&bench.dispatch_module(&architect_session, module("ledger")).await.expect("module owner"));
    let owner_session = owner_session.expect("the module owner runs");
    let (inner, ..) = receipt(&bench.dispatch(&owner_session, work("implement", "entries")).await.expect("module worker"));
    let (probe, ..) = receipt(&bench.dispatch(&owner_session, work("research", "survey")).await.expect("module probe"));
    let (closed, ..) = receipt(&bench.dispatch(&architect_session, work("implement", "retired")).await.expect("top worker"));
    for id in [&probe, &closed] {
        bench.terminate(id).await;
    }
    let rows = bench.count("workflows").await;

    let cases: [(&str, &str, Vec<String>, &str); 8] = [
        ("architect", "child of a module owner", ids(&[&inner]), INVALID_ARGUMENT),
        ("architect", "its own orchestrator", ids(&[&architect]), INVALID_ARGUMENT),
        ("architect", "another goal", ids(&[&foreign]), INVALID_ARGUMENT),
        ("architect", "a terminated sibling", ids(&[&closed]), INVALID_ARGUMENT),
        ("architect", "a sibling twice", ids(&[&top, &top]), INVALID_ARGUMENT),
        ("architect", "an unknown workflow", ids(&["w-nope"]), NOT_FOUND),
        ("owner", "the parent scope", ids(&[&top]), INVALID_ARGUMENT),
        ("owner", "the other graph", ids(&[&probe]), INVALID_ARGUMENT),
    ];
    for (by, what, depends_on, code) in cases {
        let session = if by == "architect" { &architect_session } else { &owner_session };
        let mut request = work("implement", what);
        request.depends_on = depends_on.clone();
        let err = bench.dispatch(session, request).await.expect_err(what);
        assert_eq!(err.code, code, "{what}: {err}");
        assert_eq!(err.details.as_ref().map(|d| &d["depends_on"]), Some(&json!(depends_on.last())), "{what}: {err:?}");
    }
    assert_eq!(bench.count("workflows").await, rows, "refused dispatches write no row");

    let mut after_top = work("implement", "api");
    after_top.depends_on = ids(&[&top]);
    let (api, state, session, _, _) = receipt(&bench.dispatch(&architect_session, after_top).await.expect("a sibling edge"));
    assert_eq!((state.as_str(), session), ("pending", None));
    let mut after_inner = work("implement", "postings");
    after_inner.depends_on = ids(&[&inner]);
    let (postings, ..) = receipt(&bench.dispatch(&owner_session, after_inner).await.expect("a module sibling edge"));
    for (from, to) in [(&top, &api), (&inner, &postings)] {
        assert_eq!(
            bench.rows("SELECT from_id, kind FROM workflow_edges WHERE to_id = ?1", to).await,
            [[json!(from), json!("depends_on")]]
        );
    }
    assert_eq!(bench.workflow(&owner).await["parent_workflow_id"], json!(architect));
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_3_a_task_binds_to_one_live_workflow() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-3-task").await;
    let router = bench.router().await;
    let created = bench.create("Story", None, "fix the login form").await.expect("create the Story");
    let (goal_id, ..) = goal_created(&created);
    let bound = |title: &str| {
        let mut request = work("implement", title);
        request.goal_id = Some(goal_id.clone());
        request.task_id = Some("261205-login".to_string());
        request
    };

    let first = bench.dispatch(&router, bound("first")).await.expect("bind the task");
    let (holder, ..) = receipt(&first);
    assert_eq!(bench.workflow(&holder).await["task_id"], json!("261205-login"));
    let rows = bench.count("workflows").await;

    let err = bench.dispatch(&router, bound("second")).await.expect_err("the task is held");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");
    let details = err.details.clone().expect("details");
    assert_eq!(
        (&details["task_id"], &details["bound_workflow_id"], &details["bound_state"], &details["goal_id"]),
        (&json!("261205-login"), &json!(holder), &json!("running"), &json!(goal_id)),
        "{err}"
    );
    assert_eq!(bench.count("workflows").await, rows);

    let daemon = Daemon::new();
    daemon.report("work", json!({ "state": "done", "summary": "first done" }));
    bench.drive(&daemon, &first).await;
    assert_eq!(bench.workflow(&holder).await["state"], json!("done"));
    let (next, ..) = receipt(&bench.dispatch(&router, bound("third")).await.expect("a finished holder frees the task"));
    assert_eq!(bench.workflow(&next).await["task_id"], json!("261205-login"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_3_a_terminated_goal_takes_no_dispatch() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-3-terminated").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (goal_id, _, architect_session, _) = goal_created(&created);
    bench.terminate_goal(&goal_id).await;
    let rows = bench.count("workflows").await;

    let err = bench.dispatch(&architect_session, work("implement", "late")).await.expect_err("terminated");
    assert_eq!(err.code, GOAL_TERMINATED, "{err}");
    let err = bench.dispatch_module(&architect_session, module("ledger")).await.expect_err("terminated");
    assert_eq!(err.code, GOAL_TERMINATED, "{err}");
    assert_eq!(bench.count("workflows").await, rows);
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_3_one_idempotency_key_makes_one_workflow() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-3-idempotent").await;
    let router = bench.router().await;
    let story = |key: &str, title: &str| OrchestrationCommand::CreateGoal {
        kind: "Story".to_string(),
        project: "app".to_string(),
        title: title.to_string(),
        request: None,
        template: None,
        inputs: None,
        idempotency_key: Some(key.to_string()),
    };
    let by_router = Actor::Session(router.clone());
    let created = bench.orchestrate(by_router.clone(), story("goal-1", "fix login")).await.expect("create");
    let again = bench.orchestrate(by_router.clone(), story("goal-1", "fix login")).await.expect("replay");
    let (goal_id, root, root_session, _) = goal_created(&created);
    let (replayed_goal, replayed_root, replayed_session, notes) = goal_created(&again);
    assert_eq!((replayed_goal, replayed_root, replayed_session), (goal_id.clone(), root, root_session));
    assert!(notes.is_empty() && again.effects.is_empty(), "a replay changes nothing: {again:?}");
    assert_eq!(bench.count("goals").await, 1);
    let err = bench.orchestrate(by_router.clone(), story("goal-1", "fix logout")).await.expect_err("key reuse");
    assert_eq!(err.code, IDEMPOTENCY_CONFLICT, "{err}");

    let keyed = |title: &str| {
        let mut request = work("implement", title);
        request.goal_id = Some(goal_id.clone());
        request.idempotency_key = Some("dispatch-1".to_string());
        request
    };
    let first = bench.dispatch(&router, keyed("schema")).await.expect("dispatch");
    let rows = bench.count("workflows").await;
    let replay = bench.dispatch(&router, keyed("schema")).await.expect("replay");
    assert_eq!(receipt(&replay).0, receipt(&first).0);
    assert_eq!(receipt(&replay).4, receipt(&first).4, "the replay returns the first receipt");
    assert!(replay.effects.is_empty(), "a replay opens nothing: {replay:?}");
    assert_eq!(bench.count("workflows").await, rows);
    let err = bench.dispatch(&router, keyed("api")).await.expect_err("same key, other request");
    assert_eq!(err.code, IDEMPOTENCY_CONFLICT, "{err}");
    assert_eq!(err.details.as_ref().map(|d| &d["goal_id"]), Some(&json!(goal_id)), "{err:?}");
    assert_eq!(bench.count("workflows").await, rows);

    bench.clock.advance(24 * 60 * 60 * 1000);
    let fresh = bench.dispatch(&router, keyed("api")).await.expect("an expired key is free again");
    assert_ne!(receipt(&fresh).0, receipt(&first).0);
    assert_eq!(bench.count("workflows").await, rows + 1);
}
