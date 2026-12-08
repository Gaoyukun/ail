mod support;

use ail_engine::zones::orchestration::{
    GOAL_TERMINATED, GraphBudget, OrchestrationCommand, OrchestrationReply, SCOPE_WORKFLOW_BUDGET_EXCEEDED,
};
use ail_engine::zones::sessions::Note;
use ail_engine::{AUTHZ_DENIED, Actor, INVALID_ARGUMENT, NOT_FOUND, Reply};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, goal_created, module, receipt, work};

fn graph(used: i64, limit: i64) -> GraphBudget {
    GraphBudget {
        used,
        limit,
        remaining: limit - used,
    }
}

fn raise(goal_id: &str, module_name: Option<&str>, explore: Option<i64>, execute: Option<i64>) -> OrchestrationCommand {
    OrchestrationCommand::RaiseBudget {
        goal_id: goal_id.to_string(),
        module_name: module_name.map(str::to_string),
        explore_limit: explore,
        execute_limit: execute,
    }
}

async fn story(bench: &Bench, router: &str) -> String {
    let created = bench
        .orchestrate(
            Actor::Session(router.to_string()),
            OrchestrationCommand::CreateGoal {
                kind: "Story".to_string(),
                project: "app".to_string(),
                title: "fix the login form".to_string(),
                request: None,
                template: None,
                inputs: None,
                idempotency_key: None,
            },
        )
        .await
        .expect("create the Story");
    goal_created(&created).0
}

fn into(goal_id: &str, template: &str, title: &str) -> ail_engine::zones::orchestration::Dispatch {
    let mut request = work(template, title);
    request.goal_id = Some(goal_id.to_string());
    request
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_9_graphs_keep_separate_budgets_and_verify_is_exempt() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-9-graphs").await;
    let router = bench.router().await;
    let goal_id = story(&bench, &router).await;
    let scope_id = format!("{goal_id}/");

    for n in 2..=8 {
        let (id, state, _, exempt, budget) =
            receipt(&bench.dispatch(&router, into(&goal_id, "implement", &format!("part {n}"))).await.expect("within budget"));
        assert_eq!((state.as_str(), exempt), ("running", false), "{id}: no in-flight limit");
        assert_eq!((budget.scope_id.as_str(), budget.module_name.as_deref()), (scope_id.as_str(), None));
        assert_eq!((budget.execute.clone(), budget.explore.clone()), (graph(n, 8), graph(0, 4)), "{id}");
    }
    let rows = bench.count("workflows").await;
    let err = bench
        .dispatch(&router, into(&goal_id, "implement", "part 9"))
        .await
        .expect_err("the execute graph is full");
    assert_eq!(err.code, SCOPE_WORKFLOW_BUDGET_EXCEEDED, "{err}");
    assert_eq!(
        err.details,
        Some(json!({ "scope_id": scope_id, "module_name": null, "graph": "execute", "used": 8, "limit": 8, "goal_id": goal_id }))
    );
    assert_eq!(bench.count("workflows").await, rows);

    let (verify, state, _, exempt, budget) =
        receipt(&bench.dispatch(&router, into(&goal_id, "official/verify", "check it")).await.expect("verify is exempt"));
    assert_eq!((state.as_str(), exempt), ("running", true));
    assert_eq!(budget.execute, graph(8, 8), "verify is not counted");
    assert_eq!(bench.workflow(&verify).await["budget_scope_id"], json!(null));

    let (_, _, _, _, budget) =
        receipt(&bench.dispatch(&router, into(&goal_id, "research", "survey")).await.expect("explore has its own budget"));
    assert_eq!((budget.execute, budget.explore), (graph(8, 8), graph(1, 4)));
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_9_module_workers_spend_the_module_scope_and_nothing_is_refunded() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-9-module").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (goal_id, _, architect_session, _) = goal_created(&created);

    let (owner, _, owner_session, _, top) =
        receipt(&bench.dispatch_module(&architect_session, module("ledger")).await.expect("module owner"));
    assert_eq!((top.scope_id, top.module_name, top.execute), (format!("{goal_id}/"), None, graph(1, 20)));
    let owner_session = owner_session.expect("the module owner runs");
    let (inner, _, _, _, budget) =
        receipt(&bench.dispatch(&owner_session, work("implement", "entries")).await.expect("module worker"));
    assert_eq!(
        (budget.scope_id.as_str(), budget.module_name.as_deref(), budget.execute.clone()),
        (format!("{goal_id}/ledger").as_str(), Some("ledger"), graph(1, 20))
    );
    assert_eq!(bench.budget(&goal_id, None).await.execute, graph(1, 20), "module work stays out of the top scope");

    for id in [&inner, &owner] {
        bench.terminate(id).await;
    }
    assert_eq!(bench.budget(&goal_id, Some("ledger")).await.execute, graph(1, 20), "terminated work keeps its count");
    assert_eq!(bench.budget(&goal_id, None).await.execute, graph(1, 20), "a terminated owner keeps its count");
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_9_a_person_raises_a_full_budget() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-9-raise").await;
    let router = bench.router().await;
    let goal_id = story(&bench, &router).await;
    for n in 1..=4 {
        bench
            .dispatch(&router, into(&goal_id, "research", &format!("probe {n}")))
            .await
            .expect("within the explore budget");
    }
    let err = bench.dispatch(&router, into(&goal_id, "research", "probe 5")).await.expect_err("explore is full");
    assert_eq!(err.code, SCOPE_WORKFLOW_BUDGET_EXCEEDED, "{err}");

    let refusals = [
        (Actor::Session(router.clone()), raise(&goal_id, None, Some(6), None), AUTHZ_DENIED),
        (Actor::Human, raise(&goal_id, None, None, None), INVALID_ARGUMENT),
        (Actor::Human, raise(&goal_id, None, Some(3), None), INVALID_ARGUMENT),
        (Actor::Human, raise(&goal_id, None, Some(4), None), INVALID_ARGUMENT),
        (Actor::Human, raise(&goal_id, None, Some(6), Some(8)), INVALID_ARGUMENT),
        (Actor::Human, raise("g-nope", None, Some(6), None), NOT_FOUND),
        (Actor::Human, raise(&goal_id, Some("ledger"), Some(6), None), NOT_FOUND),
    ];
    for (actor, command, code) in refusals {
        let err = bench.orchestrate(actor, command.clone()).await.expect_err("refused");
        assert_eq!(err.code, code, "{command:?}: {err}");
    }
    assert_eq!(bench.budget(&goal_id, None).await.explore, graph(4, 4), "refused raises change nothing");

    let raised = bench.orchestrate(Actor::Human, raise(&goal_id, None, Some(5), Some(9))).await.expect("raise");
    let Reply::Orchestration(OrchestrationReply::BudgetRaised { budget, notes }) = &raised.reply else {
        panic!("not a raise: {:?}", raised.reply);
    };
    assert_eq!((budget.explore.clone(), budget.execute.clone()), (graph(4, 5), graph(1, 9)));
    assert_eq!(
        notes,
        &[
            Note::BudgetRaised {
                goal_id: goal_id.clone(),
                module_name: None,
                graph: "explore".to_string(),
                from: 4,
                to: 5,
            },
            Note::BudgetRaised {
                goal_id: goal_id.clone(),
                module_name: None,
                graph: "execute".to_string(),
                from: 8,
                to: 9,
            },
        ]
    );
    assert_eq!(
        bench.journal_of(&goal_id).await.iter().filter(|kind| *kind == "goal.budget_raised").count(),
        2
    );

    let (_, _, _, _, after) =
        receipt(&bench.dispatch(&router, into(&goal_id, "research", "probe 5")).await.expect("the raised graph dispatches again"));
    assert_eq!(after.explore, graph(5, 5));

    bench.terminate_goal(&goal_id).await;
    let err = bench.orchestrate(Actor::Human, raise(&goal_id, None, Some(7), None)).await.expect_err("terminated");
    assert_eq!(err.code, GOAL_TERMINATED, "{err}");
}
