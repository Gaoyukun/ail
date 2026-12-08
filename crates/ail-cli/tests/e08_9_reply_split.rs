mod support;

use ail_testkit::{capture, temp_dir};
use serde_json::{Value, json};

use support::world::{World, live_blocks};

const CLIENT: &str = "c1";

fn shown(blocks: &[Value]) -> Vec<(&Value, &Value)> {
    blocks.iter().map(|block| (&block["kind"], &block["origin_kind"])).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_a_report_tail_splits_into_assistant_message_and_system_info_and_the_raw_stays_whole() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-9-split";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    let id = world.chat(CLIENT, &["workspace_read"]).await;

    let report = json!({ "state": "done", "summary": "checked the module" });
    let fence = format!("```ail-report\n{report}\n```");
    let raw = format!("Checked the module.\n\n{fence}\n");
    let steps = json!([
        { "agent_message_chunk": "Checked the module.\n\n```ail-" },
        { "agent_message_chunk": format!("report\n{report}\n```\n") },
        { "end": "end_turn" }
    ]);
    let turn = world.say(&id, steps.clone()).await;
    let ended = world.turn_ended(&id, &turn).await;
    assert_eq!((&ended["outcome"], &ended["report"]), (&json!("completed"), &report), "{ended}");
    let blocks = world.turn_blocks(&id, &turn).await;
    assert_eq!(
        shown(&blocks),
        [
            (&json!("context_injection"), &json!("engine")),
            (&json!("user_message"), &json!("human")),
            (&json!("assistant_message"), &Value::Null),
            (&json!("system_info"), &Value::Null),
        ],
        "{blocks:?}"
    );
    assert_eq!(blocks[1]["content"], json!({ "text": steps.to_string() }), "the human text stays pure");
    assert_eq!(blocks[2]["content"], json!({ "text": "Checked the module." }), "the report tail is stripped");
    assert_eq!(blocks[2]["summary"], json!("Checked the module."));
    assert_eq!(
        (&blocks[3]["summary"], &blocks[3]["content"]),
        (&json!("ail-report: done"), &json!({ "text": fence }))
    );
    let (status, kept) = world.get(&format!("/api/sessions/{id}/turns/{turn}/raw")).await;
    assert_eq!(status, 200, "{kept}");
    assert_eq!((&kept["raw"], &kept["truncated"]), (&json!(raw), &json!(false)), "the raw output is kept whole");
    let split: Vec<_> = logs
        .named(instance, "session.report_split")
        .into_iter()
        .filter(|record| record["turn_id"] == json!(turn))
        .collect();
    assert_eq!(split.len(), 1, "{split:?}");
    assert_eq!((&split[0]["level"], &split[0]["state"], &split[0]["blocks"]), (&json!("info"), &json!("done"), &json!(2)));

    let broken = "```ail-report\nnot json\n```";
    let second = world
        .say(&id, json!([{ "agent_message_chunk": format!("Tried.\n{broken}") }, { "end": "end_turn" }]))
        .await;
    let ended = world.turn_ended(&id, &second).await;
    assert_eq!((&ended["outcome"], &ended["report"]), (&json!("completed"), &Value::Null), "{ended}");
    let again = world.turn_blocks(&id, &second).await;
    assert_eq!(
        shown(&again),
        [
            (&json!("user_message"), &json!("human")),
            (&json!("assistant_message"), &Value::Null),
            (&json!("system_info"), &Value::Null),
        ],
        "{again:?}"
    );
    assert_eq!(again[1]["content"], json!({ "text": "Tried." }));
    assert_eq!(
        (&again[2]["summary"], &again[2]["content"]),
        (&json!("ail-report: invalid"), &json!({ "text": broken }))
    );
    let invalid: Vec<_> = logs
        .named(instance, "session.report_invalid")
        .into_iter()
        .filter(|record| record["turn_id"] == json!(second))
        .collect();
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert_eq!(invalid[0]["level"], json!("warn"));

    let all = world.blocks(&id).await;
    assert_eq!(live_blocks(world.readonly(), &id).await, all, "/api/live carries kind, origin_kind and summary too");
    world.close().await;
}
