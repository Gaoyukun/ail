mod support;

use ail_engine::Outcome;
use ail_engine::zones::orchestration::{EXPLORATION_NOT_CLEARED, INVALID_EXPLORE_BASIS};
use ail_engine::zones::sessions::Note;
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, Daemon, goal_created, ids, module, notes, receipt, work};

fn id_of(outcome: &Outcome) -> String {
    receipt(outcome).0
}

fn session_of(outcome: &Outcome) -> String {
    receipt(outcome).2.expect("a running workflow has a session")
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_10_execute_waits_until_its_scope_has_explored() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-10-gate").await;
    bench.set_capacities(&[("core:harness:script-engine", "c2", 8)]);
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (_, _, architect, _) = goal_created(&created);

    bench.dispatch(&architect, work("implement", "no exploration yet")).await.expect("zero exploration passes");
    let first = bench.dispatch(&architect, work("research", "survey a")).await.expect("explore a");
    let second = bench.dispatch(&architect, work("research", "survey b")).await.expect("explore b");
    let (survey_a, survey_b) = (id_of(&first), id_of(&second));
    let rows = bench.count("workflows").await;

    let err = bench.dispatch(&architect, work("implement", "too early")).await.expect_err("gate");
    assert_eq!(err.code, EXPLORATION_NOT_CLEARED, "{err}");
    assert!(err.message.contains(&survey_a) && err.message.contains(&survey_b), "{err}");
    assert_eq!(
        err.details.as_ref().map(|d| &d["unfinished"]),
        Some(&json!([
            { "workflow_id": survey_a, "state": "running" },
            { "workflow_id": survey_b, "state": "running" },
        ]))
    );
    let err = bench.dispatch_module(&architect, module("ledger")).await.expect_err("module owners wait too");
    assert_eq!(err.code, EXPLORATION_NOT_CLEARED, "{err}");
    assert_eq!(bench.count("workflows").await, rows, "the gate writes no row");

    let survey_c = id_of(&bench.dispatch(&architect, work("research", "survey c")).await.expect("explore keeps going"));
    let survey_d = id_of(&bench.dispatch(&architect, work("research", "survey d")).await.expect("explore d"));
    bench.terminate(&survey_c).await;
    let daemon = Daemon::new();
    daemon
        .report("research", json!({ "state": "done", "summary": "a surveyed" }))
        .report("research", json!({ "state": "done", "summary": "b surveyed" }));
    bench.drive(&daemon, &first).await;
    bench.drive(&daemon, &second).await;
    assert_eq!(bench.workflow(&survey_b).await["state"], json!("done"));

    let err = bench.dispatch(&architect, work("implement", "still early")).await.expect_err("d still runs");
    assert_eq!(err.code, EXPLORATION_NOT_CLEARED, "{err}");
    assert!(err.message.contains(&survey_d), "{err}");
    assert!(!err.message.contains(&survey_a) && !err.message.contains(&survey_c), "{err}");
    bench.terminate(&survey_d).await;

    let mut request = work("implement", "build on a");
    request.basis = ids(&[&survey_a]);
    let built = bench.dispatch(&architect, request).await.expect("done or terminated exploration clears the gate");
    let build = id_of(&built);
    assert_eq!(
        bench.rows("SELECT from_id, kind FROM workflow_edges WHERE to_id = ?1", &build).await,
        [[json!(survey_a), json!("basis")]]
    );
    assert!(
        notes(&built).iter().any(|note| matches!(note, Note::WorkflowCreated { workflow_id, basis, graph, .. }
            if workflow_id == &build && basis == &ids(&[&survey_a]) && graph == "execute")),
        "{:?}",
        notes(&built)
    );
    bench.dispatch_module(&architect, module("ledger")).await.expect("module owners pass the cleared gate");
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_10_basis_names_done_explore_siblings() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-10-basis").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (_, _, architect, _) = goal_created(&created);

    let worker = id_of(&bench.dispatch(&architect, work("implement", "a worker")).await.expect("execute"));
    let owner_out = bench.dispatch_module(&architect, module("ledger")).await.expect("module owner");
    let owner = id_of(&owner_out);
    let inner = id_of(&bench.dispatch(&session_of(&owner_out), work("research", "inner")).await.expect("module explore"));
    let survey = bench.dispatch(&architect, work("research", "survey")).await.expect("explore");
    let surveyed = id_of(&survey);
    let daemon = Daemon::new();
    daemon.report("research", json!({ "state": "done", "summary": "surveyed" }));
    bench.drive(&daemon, &survey).await;
    let running = id_of(&bench.dispatch(&architect, work("research", "probe")).await.expect("explore"));
    let dropped = id_of(&bench.dispatch(&architect, work("research", "dropped")).await.expect("explore"));
    bench.terminate(&dropped).await;
    let rows = bench.count("workflows").await;

    let cases = [
        ("a running probe", "implement", ids(&[&running])),
        ("a terminated probe", "implement", ids(&[&dropped])),
        ("an execute sibling", "implement", ids(&[&worker])),
        ("another scope", "implement", ids(&[&inner])),
        ("a module owner", "implement", ids(&[&owner])),
        ("an unknown workflow", "implement", ids(&["w-nope"])),
        ("a duplicate", "implement", ids(&[&surveyed, &surveyed])),
        ("an explore workflow with basis", "research", ids(&[&surveyed])),
    ];
    for (what, template, basis) in cases {
        let mut request = work(template, what);
        request.basis = basis.clone();
        let err = bench.dispatch(&architect, request).await.expect_err(what);
        assert_eq!(err.code, INVALID_EXPLORE_BASIS, "{what}: {err}");
        assert_eq!(err.details.as_ref().map(|d| &d["basis"]), Some(&json!(basis.last())), "{what}: {err:?}");
    }
    assert_eq!(bench.count("workflows").await, rows, "refused dispatches write no row");
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_10_each_scope_clears_its_own_gate() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-10-scopes").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (_, _, architect, _) = goal_created(&created);
    let ledger = session_of(&bench.dispatch_module(&architect, module("ledger")).await.expect("ledger owner"));
    let billing = session_of(&bench.dispatch_module(&architect, module("billing")).await.expect("billing owner"));

    let probe = id_of(&bench.dispatch(&billing, work("research", "billing survey")).await.expect("billing explores"));
    let err = bench.dispatch(&billing, work("implement", "invoices")).await.expect_err("billing waits");
    assert_eq!(err.code, EXPLORATION_NOT_CLEARED, "{err}");
    assert!(err.message.contains(&probe), "{err}");

    bench.dispatch(&ledger, work("implement", "entries")).await.expect("ledger is not held up by billing");
    bench.dispatch(&architect, work("implement", "shared schema")).await.expect("the top scope is not held up by billing");
}
