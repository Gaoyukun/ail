mod support;

use ail_engine::zones::sessions::{Injection, Owner};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, turn_effect};

const CLIENT: &str = "c2";

fn budget(scope_id: &str, goal_id: &str, module: Option<&str>, explore: (i64, i64), execute: (i64, i64)) -> Value {
    let graph = |(used, limit): (i64, i64)| json!({ "used": used, "limit": limit, "remaining": limit - used });
    json!({
        "scope_id": scope_id,
        "goal_id": goal_id,
        "module_name": module,
        "explore": graph(explore),
        "execute": graph(execute),
    })
}

async fn first_injection(bench: &Bench, session_id: &str) -> Injection {
    let said = bench.say(session_id, "where are we?").await;
    let (_, input) = turn_effect(&said, CLIENT);
    input.inject.clone().expect("the first turn of the epoch is injected")
}

fn scopes(inject: &Injection) -> &Value {
    let [item] = inject.items.as_slice() else {
        panic!("an orchestrator's first turn carries exactly its scope budget: {:?}", inject.items);
    };
    assert_eq!(item.name, "scope_budget");
    let rules = item.value["rules"].as_str().expect("the budget rules ride along");
    assert!(rules.contains("EXPLORATION_NOT_CLEARED"), "{rules}");
    &item.value["scopes"]
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_orchestrators_get_their_scope_budget_on_the_first_turn_and_others_do_not() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-budget").await;
    bench.set_capacities(&[("core:harness:claude", CLIENT, 8)]);
    bench.epic().await;
    bench
        .seed(
            "INSERT INTO goals (id, kind, title, state, created_at, finished_at) VALUES \
             ('g_story', 'Story', 'login', 'running', 3, NULL), ('g_shipped', 'Story', 'signup', 'completed', 4, 5); \
             INSERT INTO budget_scopes (id, goal_id, module_name, explore_limit, execute_limit) \
             VALUES ('g_story/', 'g_story', '', 4, 8), ('g_shipped/', 'g_shipped', '', 4, 8); \
             INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, budget_exempt, \
             budget_scope_id, title, request, state, created_at) VALUES \
             ('w_story', 'g_story', 'app', 'worker', 'execute', 'implement', 'official/worker', 'none', 0, 'g_story/', \
              'login', 'build login', 'running', 3);"
                .to_string(),
        )
        .await;
    let node = |workflow_id: &str| Owner::Workflow {
        workflow_id: workflow_id.to_string(),
        node_id: "plan".to_string(),
    };
    let router = bench.live_session(Owner::Server, CLIENT).await;
    let architect = bench.live_session(node("w_arch"), CLIENT).await;
    let module_owner = bench.live_session(node("w_mo"), CLIENT).await;
    let worker = bench.live_session(node("w_probe"), CLIENT).await;
    let user = bench.live_session(Owner::User, CLIENT).await;

    assert_eq!(
        scopes(&first_injection(&bench, &router).await),
        &json!([budget("g_story/", "g_story", None, (0, 4), (1, 8))]),
        "the Router sees its open Stories only"
    );
    assert_eq!(
        scopes(&first_injection(&bench, &architect).await),
        &json!([budget("g_epic/", "g_epic", None, (0, 20), (1, 20))]),
        "the Architect sees the Epic top level, where the Module Owner counts"
    );
    assert_eq!(
        scopes(&first_injection(&bench, &module_owner).await),
        &json!([budget("g_epic/m1", "g_epic", Some("m1"), (1, 20), (0, 20))]),
        "the Module Owner sees its module, where the explore child counts"
    );
    for id in [&worker, &user] {
        let inject = first_injection(&bench, id).await;
        assert!(inject.items.is_empty(), "{id} carries no scope budget: {:?}", inject.items);
        assert!(!inject.files.is_empty(), "{id} still gets its files");
    }
}
