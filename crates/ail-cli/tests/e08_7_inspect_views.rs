mod support;

use std::fs;

use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::world::{World, result_text};

const CLIENT: &str = "c1";
const EVENT_KIND: &str = "build.watch";
const WATCHING: &str = "watching the build";

const PLUGIN_YAML: &str = "version: 1
roles:
  - {name: watcher, prompt: prompts/watcher.md, permissions: [workspace_read, observe_detail, event_emit]}
workflows:
  - {name: watch-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: watch, role: watcher}]}
";

struct Story {
    goal: String,
    workflow: String,
    session: String,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

async fn opened(root: &std::path::Path, instance: &str) -> World {
    let world = World::open(root, instance, &[CLIENT]).await;
    world
        .configure_files(CLIENT, CLIENT, PLUGIN_YAML, "", &[(".ail/prompts/watcher.md", "Watch the build.")])
        .await;
    let path = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.json");
    let scenario = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut scenario: Value =
        serde_json::from_str(&scenario).unwrap_or_else(|e| panic!("{} is not JSON ({e}): {scenario}", path.display()));
    let report = json!({ "state": "progress", "summary": WATCHING, "wake_after_s": 1800 });
    scenario["envelope_steps"] = json!([
        { "mcp_call": { "name": "event_emit", "arguments": { "kind": EVENT_KIND, "summary": "the build started" } } },
        { "agent_message_chunk": format!("Watching.\n```ail-report\n{report}\n```") },
        { "end": "end_turn" }
    ]);
    fs::write(&path, scenario.to_string()).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    world
}

async fn story(world: &World, title: &str) -> Story {
    let (status, created) = world
        .post("/api/goals", json!({ "kind": "Story", "project": "app", "title": title, "template": "tools/watch-flow" }))
        .await;
    assert_eq!(status, 200, "{created}");
    let story = Story {
        goal: text(&created["goal_id"]),
        workflow: text(&created["workflow_ids"][0]),
        session: text(&created["session_ids"][0]),
    };
    world
        .wait_get(&format!("/api/sessions/{}", story.session), "the node reports progress", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"]
                    .as_array()
                    .is_some_and(|turns| turns.len() == 1 && turns[0]["report"]["state"] == json!("progress"))
        })
        .await;
    story
}

async fn shown(world: &World, session: &str, arguments: Value) -> Value {
    let result = world.call(session, "inspect", arguments.clone()).await;
    assert_eq!(result["isError"], json!(false), "inspect {arguments}: {result}");
    serde_json::from_str(result_text(&result)).unwrap_or_else(|e| panic!("inspect {arguments} is not JSON ({e}): {result}"))
}

async fn refused(world: &World, session: &str, arguments: Value, code: &str, part: &str) {
    let result = world.call(session, "inspect", arguments.clone()).await;
    assert_eq!(result["isError"], json!(true), "inspect {arguments}: {result}");
    let message = result_text(&result);
    assert!(message.starts_with(&format!("{code}:")) && message.contains(part), "inspect {arguments}: {result}");
}

fn seqs(view: &Value) -> Vec<i64> {
    view["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items in {view}"))
        .iter()
        .map(|item| item["seq"].as_i64().unwrap_or_else(|| panic!("no seq in {item}")))
        .collect()
}

fn emitted(world: &World, workflow: &str) -> Vec<i64> {
    let db = world.desk_db();
    let mut statement = db
        .prepare("SELECT id FROM events WHERE workflow_id = ?1 ORDER BY id")
        .expect("prepare the events query");
    statement
        .query_map([workflow], |row| row.get(0))
        .expect("read the events")
        .collect::<Result<Vec<i64>, _>>()
        .expect("event ids")
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_inspect_shows_every_view_of_a_goal_a_workflow_and_a_session() {
    let root = temp_dir();
    let world = opened(root.path(), "dev-e08-7-inspect-views").await;
    let a = story(&world, "watch build a").await;
    let user = world.chat(CLIENT, &["observe_detail"]).await;
    let events = emitted(&world, &a.workflow);
    assert_eq!(events.len(), 1, "the node emits one event");
    let (_, goal) = world.get(&format!("/api/goals/{}", a.goal)).await;

    let summary = shown(&world, &user, json!({ "target": a.goal })).await;
    assert_eq!(summary["kind"], json!("goal"), "{summary}");
    assert!(summary["summary"].to_string().contains(&a.workflow), "{summary}");
    let result = shown(&world, &user, json!({ "target": a.goal, "view": "result" })).await;
    assert_eq!(
        (&result["kind"], &result["result"]["goal_id"], &result["result"]["state"]),
        (&json!("goal"), &json!(a.goal), &goal["state"]),
        "{result}"
    );
    let listed = &result["result"]["workflows"];
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{result}");
    assert_eq!(
        (&listed[0]["workflow_id"], &listed[0]["report"]),
        (&json!(a.workflow), &json!({ "state": "progress", "summary": WATCHING })),
        "{result}"
    );
    let goal_events = shown(&world, &user, json!({ "target": a.goal, "view": "events" })).await;
    assert_eq!((&goal_events["kind"], &goal_events["next_after_seq"]), (&json!("goal"), &Value::Null), "{goal_events}");
    assert_eq!(seqs(&goal_events), events);
    assert_eq!(
        (&goal_events["items"][0]["kind"], &goal_events["items"][0]["goal_id"], &goal_events["items"][0]["workflow_id"]),
        (&json!(EVENT_KIND), &json!(a.goal), &json!(a.workflow)),
        "{goal_events}"
    );
    refused(&world, &user, json!({ "target": a.goal, "view": "transcript" }), "INVALID_ARGUMENT", "has no transcript").await;

    let summary = shown(&world, &user, json!({ "target": a.workflow })).await;
    assert_eq!(summary["kind"], json!("workflow"), "{summary}");
    assert!(summary["summary"].to_string().contains(&a.session), "{summary}");
    let result = shown(&world, &user, json!({ "target": a.workflow, "view": "result" })).await;
    assert_eq!(
        (&result["kind"], &result["result"]["workflow_id"], &result["result"]["latest_report"]["session_id"]),
        (&json!("workflow"), &json!(a.workflow), &json!(a.session)),
        "{result}"
    );
    assert_eq!(result["result"]["latest_report"]["report"]["summary"], json!(WATCHING), "{result}");
    let workflow_events = shown(&world, &user, json!({ "target": a.workflow, "view": "events" })).await;
    assert_eq!(workflow_events["kind"], json!("workflow"));
    assert_eq!(seqs(&workflow_events), events);
    let workflow_transcript = shown(&world, &user, json!({ "target": a.workflow, "view": "transcript" })).await;
    assert_eq!(
        (&workflow_transcript["kind"], &workflow_transcript["session_id"], &workflow_transcript["next_after_seq"]),
        (&json!("workflow"), &json!(a.session), &Value::Null),
        "{workflow_transcript}"
    );
    let instruction = workflow_transcript["items"]
        .as_array()
        .expect("transcript items")
        .iter()
        .find(|item| item["kind"] == json!("event_envelope"))
        .unwrap_or_else(|| panic!("the transcript holds the instruction: {workflow_transcript}"));
    assert_eq!(instruction["content"]["workflow_id"], json!(a.workflow), "{instruction}");

    let summary = shown(&world, &user, json!({ "target": a.session })).await;
    assert_eq!(
        (&summary["kind"], &summary["summary"]["id"], &summary["summary"]["task_state"]),
        (&json!("session"), &json!(a.session), &json!("active")),
        "{summary}"
    );
    let result = shown(&world, &user, json!({ "target": a.session, "view": "result" })).await;
    assert_eq!(
        (&result["kind"], &result["result"]["session_id"], &result["result"]["task_state"]),
        (&json!("session"), &json!(a.session), &json!("active")),
        "{result}"
    );
    assert_eq!(result["result"]["latest_report"]["report"]["state"], json!("progress"), "{result}");
    let session_events = shown(&world, &user, json!({ "target": a.session, "view": "events" })).await;
    assert_eq!(
        session_events,
        json!({ "kind": "session", "items": [], "next_after_seq": null }),
        "the node consumed no event"
    );
    let transcript = shown(&world, &user, json!({ "target": a.session, "view": "transcript" })).await;
    assert_eq!(transcript["items"], workflow_transcript["items"]);
    let all = seqs(&transcript);
    assert!(all.len() >= 2, "{transcript}");

    let mut paged = Vec::new();
    let mut after = 0;
    loop {
        let page = shown(&world, &user, json!({ "target": a.session, "view": "transcript", "after_seq": after, "limit": 1 })).await;
        let got = seqs(&page);
        assert_eq!(got.len(), 1, "{page}");
        paged.extend(got);
        match page["next_after_seq"].as_i64() {
            Some(next) => {
                assert_eq!(Some(&next), paged.last(), "{page}");
                after = next;
            }
            None => break,
        }
    }
    assert_eq!(paged, all, "one-item pages walk the whole transcript");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_inspect_refuses_bad_arguments_unknown_targets_and_missing_permission() {
    let root = temp_dir();
    let world = opened(root.path(), "dev-e08-7-inspect-args").await;
    let a = story(&world, "watch build a").await;
    let user = world.chat(CLIENT, &["observe_detail"]).await;
    let plain = world.chat(CLIENT, &["workspace_read"]).await;

    let cases = [
        (json!({ "target": a.session, "view": "transcript", "limit": 201 }), "PAGE_LIMIT_EXCEEDED", "exceeds 200"),
        (json!({ "target": a.session, "view": "events", "limit": 0 }), "INVALID_ARGUMENT", "at least 1"),
        (json!({ "target": a.session, "view": "events", "after_seq": -1 }), "INVALID_ARGUMENT", "negative"),
        (json!({ "target": a.session, "view": "summary", "after_seq": 1 }), "INVALID_ARGUMENT", "not summary"),
        (json!({ "target": a.goal, "view": "result", "limit": 5 }), "INVALID_ARGUMENT", "not result"),
        (json!({ "target": a.goal, "view": "board" }), "INVALID_ARGUMENT", "view must be one of"),
        (json!({ "target": a.goal, "depth": 2 }), "INVALID_ARGUMENT", "unknown parameter"),
        (json!({ "view": "summary" }), "INVALID_ARGUMENT", "target is required"),
        (json!({ "target": "w-nope" }), "NOT_FOUND", "w-nope"),
    ];
    for (arguments, code, part) in cases {
        refused(&world, &user, arguments, code, part).await;
    }
    refused(&world, &plain, json!({ "target": a.goal }), "AUTHZ_DENIED", "needs the observe_detail permission").await;
    let own = shown(&world, &plain, json!({ "target": "self" })).await;
    assert_eq!(own["session_id"], json!(plain), "self needs no permission: {own}");
    let own = shown(&world, &plain, json!({ "target": "self", "view": "result" })).await;
    assert_eq!((&own["kind"], &own["result"]["session_id"]), (&json!("session"), &json!(plain)), "{own}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_inspect_from_a_workflow_session_stays_inside_its_goal() {
    let root = temp_dir();
    let world = opened(root.path(), "dev-e08-7-inspect-scope").await;
    let a = story(&world, "watch build a").await;
    let b = story(&world, "watch build b").await;
    let (status, body) = world.post(&format!("/api/sessions/{}/takeover", b.session), json!({})).await;
    assert_eq!(status, 200, "{body}");

    for (target, kind) in [(&a.goal, "goal"), (&a.workflow, "workflow"), (&a.session, "session")] {
        for view in ["summary", "result", "events"] {
            refused(
                &world,
                &b.session,
                json!({ "target": target, "view": view }),
                "AUTHZ_DENIED",
                &format!("{kind} {target} lies outside goal {}", b.goal),
            )
            .await;
        }
    }
    let own = shown(&world, &b.session, json!({ "target": b.goal, "view": "result" })).await;
    assert_eq!(own["result"]["goal_id"], json!(b.goal), "{own}");
    let own = shown(&world, &b.session, json!({ "target": b.workflow, "view": "events" })).await;
    assert_eq!(seqs(&own), emitted(&world, &b.workflow), "{own}");
    let own = shown(&world, &b.session, json!({ "target": "self", "view": "result" })).await;
    assert_eq!((&own["kind"], &own["result"]["session_id"]), (&json!("session"), &json!(b.session)), "{own}");
    let own = shown(&world, &b.session, json!({ "target": "self", "view": "transcript", "limit": 1 })).await;
    assert_eq!((&own["session_id"], seqs(&own).len()), (&json!(b.session), 1), "{own}");
    let own = shown(&world, &b.session, json!({ "target": "self", "view": "events" })).await;
    assert_eq!(own["kind"], json!("session"), "{own}");
    let own = shown(&world, &b.session, json!({ "target": "self" })).await;
    assert_eq!((&own["session_id"], &own["owner"]), (&json!(b.session), &json!("workflow")), "{own}");
    world.close().await;
}
