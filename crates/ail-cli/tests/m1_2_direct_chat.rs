mod support;

use std::fs;
use std::path::PathBuf;

use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::world::{World, live_blocks, result_text, session_opens, slashed};

const CLIENT: &str = "c1";

#[tokio::test(flavor = "multi_thread")]
async fn m1_2_direct_chat_runs_tools_through_the_real_shim_then_cancels_and_closes() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-m1-2-chat", &[CLIENT]).await;
    let id = world.chat(CLIENT, &["workspace_read"]).await;
    let (status, opened) = world.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200, "{opened}");
    assert_eq!(opened["owner"], json!("user"));
    assert_eq!(opened["process_alive"], json!(true));
    let cwd = PathBuf::from(opened["cwd"].as_str().expect("the session cwd"));
    let note = cwd.join("note.txt");
    fs::write(&note, "written by the test\n").unwrap_or_else(|e| panic!("write {}: {e}", note.display()));

    let viewed = world.call(&id, "view", json!({ "path": slashed(&note) })).await;
    assert_eq!(viewed["isError"], json!(false), "{viewed}");
    assert!(result_text(&viewed).contains("written by the test"), "{viewed}");
    let refused = cwd.join("refused.txt");
    let denied = world
        .call(&id, "write", json!({ "path": slashed(&refused), "content": "no" }))
        .await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(result_text(&denied).starts_with("AUTHZ_DENIED:"), "{denied}");
    assert!(!refused.exists(), "a read-only chat writes nothing");

    let turn = world
        .say(&id, json!([{ "agent_message_chunk": "hi " }, { "agent_message_chunk": "there" }, { "end": "end_turn" }]))
        .await;
    let ended = world.turn_ended(&id, &turn).await;
    assert_eq!(ended["outcome"], json!("completed"), "{ended}");
    assert_eq!(ended["trigger"], json!("user_message"), "{ended}");

    world.turn_blocks(&id, &turn).await;
    let blocks = world.blocks(&id).await;
    let kinds: Vec<(&Value, &Value)> = blocks.iter().map(|b| (&b["kind"], &b["origin_kind"])).collect();
    let injected = (&json!("context_injection"), &json!("engine"));
    let user = (&json!("user_message"), &json!("human"));
    let assistant = (&json!("assistant_message"), &Value::Null);
    assert_eq!(kinds, [injected, user, assistant, user, assistant, user, assistant], "{blocks:?}");
    let last = blocks.last().expect("the chat answer");
    assert_eq!((&last["turn_id"], &last["content"]), (&json!(turn), &json!({ "text": "hi there" })));
    assert_eq!(live_blocks(world.readonly(), &id).await, blocks, "/api/live replays the REST blocks");

    let long = world.say(&id, json!([{ "on_cancel": { "end": "cancelled" } }])).await;
    world
        .wait_get(&format!("/api/sessions/{id}"), "the long turn runs", |status, body| {
            status == 200 && body["open_turn"] == json!(long)
        })
        .await;
    let (status, cancelled) = world.post(&format!("/api/sessions/{id}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{cancelled}");
    assert_eq!(cancelled["turn_id"], json!(long));
    let ended = world.turn_ended(&id, &long).await;
    assert_eq!(ended["outcome"], json!("cancelled"), "{ended}");

    let (status, closed) = world.post(&format!("/api/sessions/{id}/close"), json!({})).await;
    assert_eq!(status, 200, "{closed}");
    world
        .wait_get(&format!("/api/sessions/{id}"), "the chat closes", |status, body| {
            status == 200 && body["process_alive"] == json!(false)
        })
        .await;
    let steps = json!([{ "agent_message_chunk": "back" }, { "end": "end_turn" }]);
    let (status, late) = world.post(&format!("/api/sessions/{id}/messages"), json!({ "text": steps.to_string() })).await;
    assert_eq!((status, &late["turn_id"]), (200, &Value::Null), "the message waits for the cold start: {late}");
    let resumed = world
        .wait_get(&format!("/api/sessions/{id}"), "the late message cold-resumes the chat", |status, body| {
            status == 200 && body["status"] == json!("ready") && body["turns"][4]["outcome"] == json!("completed")
        })
        .await;
    assert_eq!(resumed["process_alive"], json!(true), "{resumed}");
    assert_eq!(
        session_opens(&root.path().join(format!("agents-{CLIENT}"))),
        ["session/new", "session/resume"],
        "the cold start resumes instead of starting anew"
    );
    world.close().await;
}
