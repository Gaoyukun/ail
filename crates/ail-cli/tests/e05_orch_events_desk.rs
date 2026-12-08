mod support;

use ail_testkit::{assert_event_contract, capture, temp_dir};
use serde_json::{Value, json};

use support::world::{World, result_text, script_plugin};

const PLUGIN: &str = "mail-watch";
const CLIENT: &str = "c1";
const OUTPUT_MAX_BYTES: usize = 1024;

fn padded(bytes: usize) -> Value {
    let payload = json!({ "a": "x".repeat(bytes - r#"{"a":""}"#.len()) });
    assert_eq!(payload.to_string().len(), bytes);
    payload
}

fn notice(summary: &str) -> Value {
    json!({ "plugin": PLUGIN, "kind": "external.notice", "summary": summary })
}

fn ids(page: &Value) -> Vec<i64> {
    page["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items in {page}"))
        .iter()
        .map(|item| item["id"].as_i64().expect("an event id"))
        .collect()
}

fn refused(status: u16, body: &Value, want_status: u16, want_code: &str) {
    assert_eq!((status, body["code"].as_str()), (want_status, Some(want_code)), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_1_control_plane_takes_pages_and_drops_plugin_events() {
    let instance = "dev-e05-desk-plugin";
    let logs = capture();
    let root = temp_dir();
    let world = World::open(root.path(), instance, &[]).await;

    let mut first = notice("new mail");
    first["payload"] = json!({ "from": "ann" });
    first["idempotency_key"] = json!("mail-1");
    let (status, accepted) = world.post("/api/events", first.clone()).await;
    assert_eq!(status, 200, "{accepted}");
    assert_eq!(accepted["dedup_hit"], json!(false));
    let mail = accepted["id"].as_i64().expect("an event id");
    let (status, again) = world.post("/api/events", first).await;
    assert_eq!((status, again), (200, json!({ "id": mail, "dedup_hit": true })));

    let mut reserved = notice("x");
    reserved["kind"] = json!("workflow.done");
    let (status, body) = world.post("/api/events", reserved).await;
    refused(status, &body, 422, "RESERVED_EVENT_KIND");
    let mut large = notice("x");
    large["payload"] = padded(8_300);
    let (status, body) = world.post("/api/events", large).await;
    refused(status, &body, 422, "EVENT_TOO_LARGE");
    let mut forged = notice("x");
    forged["source"] = json!("engine");
    let (status, body) = world.post("/api/events", forged).await;
    refused(status, &body, 400, "INVALID_ARGUMENT");

    let mut posted = vec![mail];
    for n in 0..4 {
        let (status, body) = world.post("/api/events", notice(&format!("notice {n}"))).await;
        assert_eq!(status, 200, "{body}");
        posted.push(body["id"].as_i64().expect("an event id"));
    }
    let newest_first: Vec<i64> = posted.iter().rev().copied().collect();
    let (status, page) = world.get("/api/events?limit=2").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(ids(&page), newest_first[..2]);
    assert_eq!(page["has_more"], json!(true));
    let (_, page) = world.get(&format!("/api/events?limit=2&before={}", newest_first[1])).await;
    assert_eq!(ids(&page), newest_first[2..4]);
    let (_, page) = world.get(&format!("/api/events?limit=2&before={}", newest_first[3])).await;
    assert_eq!((ids(&page), page["has_more"].clone()), (vec![mail], json!(false)));
    let (status, body) = world.get("/api/events?limit=201").await;
    refused(status, &body, 400, "PAGE_LIMIT_EXCEEDED");
    let (status, body) = world.get("/api/events?limit=0").await;
    refused(status, &body, 400, "INVALID_ARGUMENT");
    let (status, body) = world.get("/api/events?state=lost").await;
    refused(status, &body, 400, "INVALID_ARGUMENT");
    let (status, page) = world.get_readonly("/api/events?target=router&state=pending").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(ids(&page), newest_first);
    let item = page["items"][4].clone();
    assert_eq!(
        (&item["source"], &item["origin_kind"], &item["source_ref"], &item["payload"], &item["target_workflow_id"]),
        (&json!("plugin"), &json!("plugin"), &json!(PLUGIN), &json!({ "from": "ann" }), &Value::Null)
    );

    let (status, dropped) = world.post(&format!("/api/events/{mail}/drop"), json!({ "reason": "spam" })).await;
    assert_eq!((status, dropped), (200, json!({ "id": mail, "state": "dropped" })));
    let (status, body) = world.post(&format!("/api/events/{mail}/drop"), json!({ "reason": "spam" })).await;
    refused(status, &body, 400, "INVALID_ARGUMENT");
    let (status, body) = world.post("/api/events/999999/drop", json!({ "reason": "spam" })).await;
    refused(status, &body, 404, "NOT_FOUND");
    let (status, body) = world.post("/api/events/mail/drop", json!({ "reason": "spam" })).await;
    refused(status, &body, 400, "INVALID_ARGUMENT");
    let (_, page) = world.get("/api/events?state=dropped").await;
    assert_eq!(ids(&page), [mail]);
    assert_eq!(page["items"][0]["drop_reason"], json!("spam"));

    let (status, body) = world.post("/api/router/messages", json!({ "text": "hello" })).await;
    refused(status, &body, 422, "CONFIG_INVALID");

    let ingested = logs.named(instance, "event.ingested");
    assert_eq!(ingested.len(), 6, "{ingested:?}");
    assert_event_contract(&ingested[0], "event.ingested");
    assert_eq!((&ingested[0]["source"], &ingested[0]["target"]), (&json!("plugin"), &json!("router")));
    assert_eq!(ingested[1]["dedup_hit"], json!(true));
    let rejected = logs.named(instance, "event.rejected");
    for record in &rejected {
        assert_event_contract(record, "event.rejected");
    }
    let codes: Vec<(Value, Value)> = rejected.iter().map(|r| (r["code"].clone(), r["bytes"].clone())).collect();
    assert_eq!(
        codes[..2],
        [(json!("RESERVED_EVENT_KIND"), json!(1)), (json!("EVENT_TOO_LARGE"), json!(8_301))]
    );
    let dropped = logs.named(instance, "event.dropped");
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_event_contract(&dropped[0], "event.dropped");
    assert_eq!(dropped[0]["reason"], json!("spam"));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_3_event_emit_and_router_messages_run_through_the_real_desk() {
    let instance = "dev-e05-desk-router";
    let logs = capture();
    let root = temp_dir();
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin("e05", 0)).await;

    let reader = world.chat(CLIENT, &["workspace_read"]).await;
    let denied = world
        .call(&reader, "event_emit", json!({ "kind": "note.progress", "summary": "hi" }))
        .await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(result_text(&denied).starts_with("AUTHZ_DENIED:"), "{denied}");

    let emitter = world.chat(CLIENT, &["workspace_read", "event_emit"]).await;
    let reserved = world
        .call(&emitter, "event_emit", json!({ "kind": "handoff", "summary": "take over" }))
        .await;
    assert_eq!(reserved["isError"], json!(true), "{reserved}");
    assert!(result_text(&reserved).starts_with("RESERVED_EVENT_KIND:"), "{reserved}");
    let large = world
        .call(&emitter, "event_emit", json!({ "kind": "note.progress", "summary": "x", "payload": padded(8_300) }))
        .await;
    assert_eq!(large["isError"], json!(true));
    assert!(result_text(&large).starts_with("EVENT_TOO_LARGE:"), "{}", result_text(&large));
    assert!(result_text(&large).len() <= OUTPUT_MAX_BYTES, "{}", result_text(&large));
    let sent = world
        .call(&emitter, "event_emit", json!({ "kind": "note.progress", "summary": "half way", "payload": { "step": 1 } }))
        .await;
    assert_eq!(sent["isError"], json!(false), "{sent}");
    assert!(result_text(&sent).len() <= OUTPUT_MAX_BYTES);
    let answer: Value = serde_json::from_str(result_text(&sent)).expect("the receipt is JSON");
    let emitted = answer["event_id"].as_i64().expect("the receipt names the event");
    let (_, page) = world.get("/api/events?target=router").await;
    let row = page["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == json!(emitted)).cloned())
        .unwrap_or_else(|| panic!("event {emitted} is not listed: {page}"));
    assert_eq!(
        (&row["source"], &row["origin_kind"], &row["source_ref"], &row["state"]),
        (&json!("session"), &json!("worker"), &json!(emitter), &json!("pending"))
    );
    let (status, _) = world.post(&format!("/api/events/{emitted}/drop"), json!({ "reason": "seen" })).await;
    assert_eq!(status, 200);

    let (status, asked) = world
        .post("/api/router/messages", json!({ "text": json!([{ "end": "end_turn" }]).to_string() }))
        .await;
    assert_eq!(status, 200, "{asked}");
    let question = asked["id"].as_i64().expect("the message is an event");
    let (_, sessions) = world.get("/api/sessions").await;
    let routers: Vec<Value> = sessions["items"]
        .as_array()
        .expect("sessions")
        .iter()
        .filter(|s| s["owner"] == json!("server"))
        .cloned()
        .collect();
    assert_eq!(routers.len(), 1, "{sessions}");
    assert_eq!(routers[0]["role"], json!("official/router"));
    let router = routers[0]["id"].as_str().expect("the Router id").to_string();
    let detail = world
        .wait_get(&format!("/api/sessions/{router}"), "the Router answers the message", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"].as_array().is_some_and(|turns| {
                    turns
                        .iter()
                        .any(|t| t["trigger"] == json!("event_batch") && t["outcome"] == json!("completed"))
                })
        })
        .await;
    assert_eq!(detail["schedulable"], json!(true), "{detail}");
    let turn = detail["turns"][0]["id"].clone();
    let (_, delivered) = world.get("/api/events?state=delivered").await;
    let row = delivered["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == json!(question)).cloned())
        .unwrap_or_else(|| panic!("the message was not delivered: {delivered}"));
    assert_eq!(
        (&row["source"], &row["origin_kind"], &row["consumed_session_id"], &row["consumed_turn_id"]),
        (&json!("user"), &json!("human"), &json!(router), &turn)
    );

    let (status, again) = world
        .post("/api/router/messages", json!({ "text": json!([{ "end": "end_turn" }]).to_string() }))
        .await;
    assert_eq!(status, 200, "{again}");
    world
        .wait_get(&format!("/api/sessions/{router}"), "the Router answers again", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"].as_array().is_some_and(|turns| {
                    turns.iter().filter(|t| t["outcome"] == json!("completed")).count() == 2
                })
        })
        .await;
    let (_, sessions) = world.get("/api/sessions").await;
    let servers = sessions["items"].as_array().expect("sessions").iter().filter(|s| s["owner"] == json!("server")).count();
    assert_eq!(servers, 1, "one Router serves every message");

    let consumed = logs.named(instance, "event.batch_consumed");
    assert!(!consumed.is_empty(), "no event.batch_consumed record");
    assert_event_contract(&consumed[0], "event.batch_consumed");
    assert_eq!((&consumed[0]["target"], &consumed[0]["batch_size"]), (&json!("router"), &json!(1)));
    let rejected = logs.named(instance, "event.rejected");
    let sources: Vec<(Value, Value)> = rejected.iter().map(|r| (r["source"].clone(), r["code"].clone())).collect();
    assert_eq!(
        sources,
        [(json!("session"), json!("RESERVED_EVENT_KIND")), (json!("session"), json!("EVENT_TOO_LARGE"))]
    );
    world.close().await;
}
