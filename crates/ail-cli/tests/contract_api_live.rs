mod support;

use std::time::Duration;

use ail_testkit::contract_yaml;
use serde_json::json;

use support::live::{C1, Live, Scene};

const DESK_CASES: [&str; 12] = [
    "hello-first",
    "readonly-hello",
    "watch-history-then-new",
    "watch-after-seq",
    "watch-unknown-session",
    "watch-id-reused",
    "delta-not-replayed",
    "changes-coalesced-not-lost",
    "share-has-no-live",
    "interaction-human-takeover",
    "interaction-rejected-write-none",
    "interaction-not-replayed",
];

async fn clients_changed_carries_name(instance: &str) {
    let scene = Scene::bare(instance, &[C1], |_| {}).await;
    scene.world.sever(C1).await;
    let mut live = Live::open(scene.control()).await;
    live.settle().await;
    scene.world.restore(C1).await;
    live.changed(&[("clients".to_string(), Some(C1.to_string()))], Duration::from_secs(2)).await;
    scene.close().await;
}

async fn interaction_mcp_dispatch_attributed_to_caller(instance: &str) {
    let mut scene = Scene::base(instance, &[C1]).await;
    scene.epic().await;
    let mut live = Live::open(scene.control()).await;
    let workflow = scene.dispatch("tools/hold-flow", &[], None).await;
    let frame = live
        .interaction(&json!({ "kind": "workflow.dispatched", "to": { "kind": "workflow", "id": workflow } }))
        .await;
    assert_eq!(frame["from"], json!({ "kind": "workflow", "id": scene.name("<arch>") }), "{frame}");
    assert_eq!(frame["goal_id"], json!(scene.name("<g>")), "{frame}");
    scene.close().await;
}

async fn interaction_on_readonly(instance: &str) {
    let scene = Scene::base(instance, &[C1]).await;
    let mut live = Live::open(scene.world.readonly()).await;
    let posted = scene.ok("POST", "/api/router/messages", Some(json!({ "text": "what is running?" }))).await;
    let frame = live.interaction(&json!({ "kind": "event.enqueued", "to": { "kind": "router" } })).await;
    assert_eq!(frame["from"], json!({ "kind": "human" }), "{frame}");
    assert_eq!(frame["detail"], json!({ "event_id": posted["id"], "event_kind": "user_request" }), "{frame}");
    scene.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_api_live_cases_that_need_a_real_client() {
    let contract = contract_yaml("api/live.yaml");
    for case in contract["cases"].as_sequence().expect("cases list") {
        let id = case["id"].as_str().expect("case id");
        let instance = format!("dev-live-cli-{id}");
        match id {
            "clients-changed-carries-name" => clients_changed_carries_name(&instance).await,
            "interaction-mcp-dispatch-attributed-to-caller" => interaction_mcp_dispatch_attributed_to_caller(&instance).await,
            "interaction-on-readonly" => interaction_on_readonly(&instance).await,
            desk if DESK_CASES.contains(&desk) => {}
            other => panic!("live.yaml case {other} has no test"),
        }
    }
}
