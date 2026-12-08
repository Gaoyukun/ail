mod support;

use std::fs;

use ail_engine::zones::sessions::{NewSession, Owner, SessionsCommand, SessionsReply, Settings};
use ail_engine::{Actor, Command, Reply};
use ail_store::{LogKind, ShardScope, Store, StoreConfig, StoreError};
use ail_testkit::{LogCapture, assert_event_contract, capture, temp_dir};
use rusqlite::params;
use serde_json::{Map, Value, json};

use support::world::{World, script_plugin};

const CLIENT: &str = "c1";
const NOTE: &str = "The user wants the billing export before the invoice redesign.";

async fn world(root: &std::path::Path, instance: &str, envelope_steps: Value) -> World {
    let world = World::open(root, instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin(instance, 0)).await;
    let path = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.json");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut scenario: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is not JSON ({e}): {text}", path.display()));
    scenario["envelope_steps"] = envelope_steps;
    fs::write(&path, scenario.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    world
}

async fn router(world: &World) -> String {
    let reply = world
        .desk
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::Server,
                role: "official/router".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: CLIENT.to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("the engine creates the Router");
    let Reply::Sessions(SessionsReply::Applied { session_id, .. }) = reply else {
        panic!("not a sessions reply: {reply:?}");
    };
    world
        .wait_get(&format!("/api/sessions/{session_id}"), "the Router opens", |status, body| {
            status == 200 && body["status"] == json!("ready")
        })
        .await;
    session_id
}

fn over_threshold(text: &str) -> Value {
    json!([
        { "agent_message_chunk": text },
        { "context_usage": { "used": 180_000, "size": 200_000 } },
        { "end": "end_turn" }
    ])
}

async fn settled(world: &World, id: &str, epoch: i64, turns: usize) -> Value {
    world
        .wait_get(&format!("/api/sessions/{id}"), &format!("the Router settles in context epoch {epoch}"), |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["context_epoch"] == json!(epoch)
                && body["turns"]
                    .as_array()
                    .is_some_and(|all| all.len() == turns && all.iter().all(|turn| !turn["outcome"].is_null()))
        })
        .await
}

fn methods(world: &World) -> Vec<String> {
    let log = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.wire.jsonl");
    fs::read_to_string(&log)
        .unwrap_or_else(|e| panic!("read {}: {e}", log.display()))
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("wire line {line}: {e}")))
        .filter_map(|frame| frame["method"].as_str().map(str::to_string))
        .collect()
}

fn count(methods: &[String], method: &str) -> usize {
    methods.iter().filter(|m| *m == method).count()
}

fn kinds(blocks: &[Value]) -> Vec<(&str, i64)> {
    blocks
        .iter()
        .map(|block| {
            (
                block["kind"].as_str().expect("block kind"),
                block["context_epoch"].as_i64().expect("block epoch"),
            )
        })
        .collect()
}

fn of_turn(blocks: &[Value], turn: &Value) -> Vec<Value> {
    blocks.iter().filter(|block| block["turn_id"] == *turn).cloned().collect()
}

fn records(logs: &LogCapture, instance: &str, event: &str, id: &str) -> Vec<Map<String, Value>> {
    logs.named(instance, event)
        .into_iter()
        .filter(|record| record["session_id"] == json!(id))
        .collect()
}

fn item<'a>(injection: &'a Value, name: &str) -> &'a Value {
    &injection["content"]["items"]
        .as_array()
        .expect("injected items")
        .iter()
        .find(|item| item["name"] == json!(name))
        .unwrap_or_else(|| panic!("no {name} item in {injection}"))["value"]
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_6_router_rotates_into_a_fresh_harness_context_with_the_same_session() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-6-rotate";
    let world = world(root.path(), instance, json!([{ "agent_message_chunk": NOTE }, { "end": "end_turn" }])).await;
    let id = router(&world).await;

    let t1 = world.say(&id, over_threshold("on it")).await;
    let session = settled(&world, &id, 1, 2).await;
    let turns = session["turns"].as_array().expect("turns");
    assert_eq!((&turns[0]["id"], &turns[1]["trigger"]), (&json!(t1), &json!("instruction")), "{turns:?}");
    let handoff = turns[1]["id"].clone();
    let rotated = records(&logs, instance, "session.epoch_rotated", &id);
    let [record] = rotated.as_slice() else {
        panic!("one rotation is logged: {rotated:?}");
    };
    assert_event_contract(record, "session.epoch_rotated");
    assert_eq!(record["epoch"], json!(1));
    let snapshot_ref = record["snapshot_ref"].as_str().expect("snapshot_ref").to_string();
    let wire = methods(&world);
    assert_eq!(count(&wire, "session/new"), 2, "the new epoch is a new Harness context: {wire:?}");
    assert_eq!(count(&wire, "session/load") + count(&wire, "session/resume"), 0, "never resumed: {wire:?}");
    let note: (i64, String) = world
        .desk_db()
        .query_row(
            "SELECT epoch, handoff_note FROM context_epochs WHERE session_id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the new epoch is recorded");
    assert_eq!(note, (1, NOTE.to_string()));

    let t2 = world.say(&id, json!([{ "agent_message_chunk": "fresh start" }, { "end": "end_turn" }])).await;
    let ended = world.turn_ended(&id, &t2).await;
    assert_eq!(ended["outcome"], json!("completed"), "{ended}");
    let blocks = world.blocks(&id).await;
    assert_eq!(
        kinds(&of_turn(&blocks, &json!(t1))),
        [("context_injection", 0), ("user_message", 0), ("assistant_message", 0)],
        "the old epoch stays readable"
    );
    assert_eq!(kinds(&of_turn(&blocks, &handoff)), [("event_envelope", 0), ("assistant_message", 0)]);
    let first = of_turn(&blocks, &json!(t2));
    assert_eq!(kinds(&first), [("context_injection", 1), ("user_message", 1), ("assistant_message", 1)]);
    let injection = &first[0];
    let names: Vec<&Value> = injection["content"]["items"]
        .as_array()
        .expect("injected items")
        .iter()
        .map(|item| &item["name"])
        .collect();
    assert_eq!(names, [&json!("scope_budget"), &json!("epoch_snapshot"), &json!("handoff_note")]);
    assert_eq!(item(injection, "handoff_note"), &json!(NOTE));
    assert_eq!(item(injection, "epoch_snapshot")["role"], json!("router"));
    assert_eq!(item(injection, "scope_budget")["scopes"], json!([]), "no Story is open");
    assert!(
        injection["content"]["files"].as_array().is_some_and(|files| !files.is_empty()),
        "the files are assembled again: {injection}"
    );
    for (turn, text) in [(json!(t1), "on it"), (handoff.clone(), NOTE)] {
        let turn = turn.as_str().expect("turn id");
        let (status, raw) = world.get_readonly(&format!("/api/sessions/{id}/turns/{turn}/raw")).await;
        assert_eq!(status, 200, "{raw}");
        assert!(raw["raw"].as_str().is_some_and(|raw| raw.contains(text)), "{raw}");
    }
    assert_eq!(count(&methods(&world), "session/new"), 2, "the next turn runs in the same new context");

    world.close().await;
    let store = Store::open(StoreConfig::new(&root.path().join("desk"), instance)).expect("reopen the desk store");
    let key = id.clone();
    let archived = store
        .read_log(LogKind::Transcripts, ShardScope::Session(id.clone()), move |shards| {
            let mut found = Vec::new();
            for shard in shards {
                let mut statement = shard
                    .conn
                    .prepare("SELECT epoch, content_hash FROM epoch_snapshots WHERE session_id = ?1")?;
                for row in statement.query_map(params![key], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))? {
                    found.push(row?);
                }
            }
            Ok::<_, StoreError>(found)
        })
        .await
        .expect("read the transcripts log");
    assert_eq!(archived, [(1, snapshot_ref)], "the snapshot is archived under snapshot_ref");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_6_router_keeps_its_context_when_the_handoff_note_fails() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-6-failed";
    let world = world(root.path(), instance, json!([{ "end": "end_turn" }])).await;
    let id = router(&world).await;

    world.say(&id, over_threshold("on it")).await;
    settled(&world, &id, 0, 2).await;
    let failed = records(&logs, instance, "session.epoch_handoff_failed", &id);
    let [record] = failed.as_slice() else {
        panic!("one failed handoff is logged: {failed:?}");
    };
    assert_eq!(
        (&record["level"], &record["epoch"], &record["reason"]),
        (&json!("warn"), &json!(1), &json!("the handoff turn wrote no note"))
    );
    assert!(records(&logs, instance, "session.epoch_rotated", &id).is_empty());

    let t3 = world.say(&id, json!([{ "agent_message_chunk": "still here" }, { "end": "end_turn" }])).await;
    world.turn_ended(&id, &t3).await;
    let blocks = world.turn_blocks(&id, &t3).await;
    assert_eq!(kinds(&blocks), [("user_message", 0), ("assistant_message", 0)], "the old context goes on");
    assert_eq!(count(&methods(&world), "session/new"), 1);
    let epochs: i64 = world
        .desk_db()
        .query_row("SELECT COUNT(*) FROM context_epochs WHERE session_id = ?1", params![id], |row| row.get(0))
        .expect("count epochs");
    assert_eq!(epochs, 0);
    world.close().await;
}
