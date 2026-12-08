mod support;

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use ail_testkit::contract_yaml;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use support::jobs::{PERMISSIONS, gated, go, session_cwd};
use support::live::{C1, C2, CALLER, Live, OWNER, RUST_TEST, STEPPER, Scene, text};
use support::{WAIT, contains};

const SCENARIO_LIMIT: Duration = Duration::from_secs(150);
const ROUTER: [&str; 3] = ["goal_manage", "workflow_dispatch", "workflow_control"];
const EMITTER: [&str; 3] = ["workspace_read", "workspace_write", "event_emit"];

type Scenario = Pin<Box<dyn Future<Output = Vec<Value>> + Send>>;

struct Seen {
    live: Live,
    pending: Vec<Value>,
    all: Vec<Value>,
}

impl Seen {
    async fn open(scene: &Scene) -> Seen {
        let mut live = Live::open(scene.control()).await;
        live.settle().await;
        Seen {
            live,
            pending: Vec::new(),
            all: Vec::new(),
        }
    }

    async fn expect(&mut self, expected: Value) -> Value {
        if let Some(at) = self.pending.iter().position(|frame| contains(frame, &expected)) {
            return self.pending.remove(at);
        }
        let deadline = Instant::now() + WAIT;
        loop {
            let Some(frame) = self.live.next(deadline).await else {
                panic!("no interaction like {expected} within {WAIT:?}; unclaimed: {:?}", self.pending);
            };
            if frame["t"] != json!("interaction") {
                continue;
            }
            self.all.push(frame.clone());
            if contains(&frame, &expected) {
                return frame;
            }
            self.pending.push(frame);
        }
    }
}

fn human() -> Value {
    json!({ "kind": "human" })
}

fn session(id: &str) -> Value {
    json!({ "kind": "session", "id": id })
}

fn workflow(id: &str) -> Value {
    json!({ "kind": "workflow", "id": id })
}

fn like(kind: &str, from: Value, to: Value, detail: Value) -> Value {
    json!({ "kind": kind, "from": from, "to": to, "detail": detail })
}

fn node_session(scene: &Scene, workflow: &str, node: &str) -> String {
    scene
        .world
        .desk_db()
        .query_row(
            "SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = ?2 AND owner = 'workflow'",
            [workflow, node],
            |row| row.get(0),
        )
        .unwrap_or_else(|e| panic!("the session of node {node} in {workflow}: {e}"))
}

async fn router_and_events() -> Vec<Value> {
    let scene = Scene::base("dev-f4-router", &[C1]).await;
    let mut seen = Seen::open(&scene).await;
    let event = scene
        .ok("POST", "/api/events", Some(json!({ "plugin": "tools", "kind": "ci.finished", "summary": "green" })))
        .await;
    let event_id = event["id"].clone();
    let no_router = json!({ "kind": "router", "session_id": null });
    let detail = json!({ "event_id": event_id, "event_kind": "ci.finished" });
    seen.expect(like("event.enqueued", json!({ "kind": "plugin", "id": "tools" }), no_router.clone(), detail)).await;
    scene.ok("POST", &format!("/api/events/{event_id}/drop"), Some(json!({ "reason": "seen" }))).await;
    let detail = json!({ "event_id": event_id, "reason": "seen" });
    seen.expect(like("event.dropped", human(), no_router, detail)).await;
    scene.ok("POST", "/api/router/messages", Some(json!({ "text": "what is running?" }))).await;
    let asked = like("event.enqueued", human(), json!({ "kind": "router" }), json!({ "event_kind": "user_request" }));
    let asked = seen.expect(asked).await;
    let router = text(&asked["to"]["session_id"]);
    let at_router = json!({ "kind": "router", "session_id": router });
    let delivered = seen.expect(like("event.delivered", json!({ "kind": "desk" }), at_router.clone(), json!({}))).await;
    assert!(delivered["detail"]["count"].as_u64().is_some_and(|count| count >= 1), "{delivered}");
    assert!(delivered["detail"]["turn_id"].is_string(), "{delivered}");

    let args = json!({ "kind": "Story", "title": "a story", "project": "app", "template": "tools/hold-flow" });
    let receipt = scene.tool_at(&router, scene.root.path(), &ROUTER, "goal_create", args).await;
    let receipt: Value = serde_json::from_str(&receipt).unwrap_or_else(|e| panic!("goal_create answered non-JSON ({e}): {receipt}"));
    let story = text(&receipt["workflow_ids"][0]);
    let detail = json!({ "graph": "execute", "template": "tools/hold-flow", "parent_workflow_id": null });
    let mut expected = like("workflow.dispatched", at_router, workflow(&story), detail);
    expected["goal_id"] = receipt["goal_id"].clone();
    seen.expect(expected).await;
    scene.close().await;
    seen.all
}

async fn session_controls() -> Vec<Value> {
    let mut scene = Scene::base("dev-f4-sessions", &[C1]).await;
    scene.playbook().await;
    let chat = scene.chat().await;
    let parent = scene.world.chat(C1, &CALLER).await;
    let mut seen = Seen::open(&scene).await;

    let quick = json!([{ "agent_message_chunk": "hi" }, { "end": "end_turn" }]);
    let turn = scene.world.say(&chat, quick.clone()).await;
    let mut expected = like("session.message", human(), session(&chat), json!({ "queued": false }));
    expected["goal_id"] = Value::Null;
    seen.expect(expected.clone()).await;
    scene.world.turn_ended(&chat, &turn).await;
    let long = scene.world.say(&chat, json!([{ "on_cancel": { "end": "cancelled" } }])).await;
    seen.expect(expected).await;
    scene
        .world
        .wait_get(&format!("/api/sessions/{chat}"), "the long turn runs", |status, body| {
            status == 200 && body["open_turn"] == json!(long)
        })
        .await;
    scene.ok("POST", &format!("/api/sessions/{chat}/messages"), Some(json!({ "text": quick.to_string() }))).await;
    seen.expect(like("session.message", human(), session(&chat), json!({ "queued": true }))).await;
    scene.ok("POST", &format!("/api/sessions/{chat}/cancel"), Some(json!({}))).await;
    seen.expect(like("session.cancel", human(), session(&chat), json!({}))).await;

    let (s1, goal) = (scene.name("<s1>"), scene.name("<g>"));
    scene.ok("POST", &format!("/api/sessions/{s1}/takeover"), Some(json!({}))).await;
    let mut expected = like("session.takeover", human(), session(&s1), json!({}));
    expected["goal_id"] = json!(goal);
    seen.expect(expected).await;
    scene.ok("POST", &format!("/api/sessions/{s1}/handback"), Some(json!({}))).await;
    seen.expect(like("session.handback", human(), session(&s1), json!({}))).await;

    scene.envelope(json!([{ "agent_message_chunk": "the notes are fine" }, { "end": "end_turn" }]));
    let args = json!({ "preset": "tools/helper", "request": "check the notes" });
    let called = scene.tool_json(&parent, &CALLER, "assistant_call", args).await;
    let (child, call) = (text(&called["session_id"]), text(&called["call_id"]));
    let detail = json!({ "call_id": call, "preset": "tools/helper" });
    seen.expect(like("subcall.started", session(&parent), session(&child), detail)).await;
    let detail = json!({ "call_id": call, "outcome": "returned" });
    seen.expect(like("subcall.ended", session(&child), session(&parent), detail)).await;
    scene.close().await;
    seen.all
}

async fn orchestration() -> Vec<Value> {
    let mut scene = Scene::base("dev-f4-orchestration", &[C1]).await;
    let mut seen = Seen::open(&scene).await;
    let body = json!({ "kind": "Playbook", "title": "two quick steps", "template": "tools/quick-two", "project": "app", "inputs": {} });
    let created = scene.ok("POST", "/api/goals", Some(body)).await;
    let playbook = text(&created["goal_id"]);
    let q1 = scene.row("SELECT workflow_id FROM sessions WHERE id = ?1", &text(&created["session_ids"][0]));
    let q2 = scene
        .world
        .desk_db()
        .query_row("SELECT id FROM workflows WHERE goal_id = ?1 AND id <> ?2", [&playbook, &q1], |row| {
            row.get::<_, String>(0)
        })
        .expect("the second node's workflow");
    for id in [&q1, &q2] {
        let detail = json!({ "graph": "execute", "template": "tools/quick-flow", "parent_workflow_id": null });
        let mut expected = like("workflow.dispatched", human(), workflow(id), detail);
        expected["goal_id"] = json!(playbook);
        seen.expect(expected).await;
    }
    let mut expected = like("workflow.unlocked", workflow(&q1), workflow(&q2), json!({}));
    expected["goal_id"] = json!(playbook);
    seen.expect(expected).await;

    scene.epic().await;
    let (goal, arch) = (scene.name("<g>"), scene.name("<arch>"));
    let detail = json!({ "template": "tools/plan-flow", "parent_workflow_id": null });
    seen.expect(like("workflow.dispatched", human(), workflow(&arch), detail)).await;
    let (owner, owner_session) = scene.module().await;
    let detail = json!({ "template": "tools/own-flow", "parent_workflow_id": arch });
    let mut expected = like("workflow.dispatched", workflow(&arch), workflow(&owner), detail);
    expected["goal_id"] = json!(goal);
    seen.expect(expected).await;
    seen.expect(like("workflow.verified", human(), workflow(&owner), json!({}))).await;
    let child = scene.dispatch_by(&owner_session, &OWNER, "tools/hold-flow", &[], None).await;
    let detail = json!({ "template": "tools/hold-flow", "parent_workflow_id": owner });
    seen.expect(like("workflow.dispatched", workflow(&owner), workflow(&child), detail)).await;

    scene.ok("POST", &format!("/api/workflows/{owner}/terminate"), Some(json!({ "reason": "start over" }))).await;
    seen.expect(like("workflow.terminated", human(), workflow(&owner), json!({ "cascade": false }))).await;
    let replaced = scene
        .ok("POST", &format!("/api/workflows/{owner}/replace"), Some(json!({ "adopt_children": true })))
        .await;
    let detail = json!({ "replaced": owner });
    seen.expect(like("workflow.replaced", human(), workflow(&text(&replaced["workflow_id"])), detail)).await;
    let again = scene
        .ok("POST", &format!("/api/goals/{goal}/architect-replace"), Some(json!({ "request": "plan it again" })))
        .await;
    let planner = text(&again["workflow_id"]);
    seen.expect(like("workflow.replaced", human(), workflow(&planner), json!({ "replaced": arch }))).await;
    scene.ok("POST", &format!("/api/goals/{goal}/terminate"), Some(json!({ "reason": "not needed" }))).await;
    seen.expect(like("workflow.terminated", human(), workflow(&child), json!({ "cascade": true }))).await;
    seen.expect(like("workflow.terminated", human(), workflow(&planner), json!({ "cascade": true }))).await;
    scene.close().await;
    seen.all
}

async fn reports_and_sends() -> Vec<Value> {
    let mut scene = Scene::base("dev-f4-reports", &[C1]).await;
    scene.playbook().await;
    let (goal, w1, s1) = (scene.name("<g>"), scene.name("<w1>"), scene.name("<s1>"));
    let owner = workflow(&w1);
    let mut seen = Seen::open(&scene).await;

    scene.ok("POST", &format!("/api/workflows/{w1}/send"), Some(json!({ "message": "how far along?" }))).await;
    let mut expected = like("workflow.sent", human(), owner.clone(), json!({ "interrupt": false }));
    expected["goal_id"] = json!(goal);
    seen.expect(expected).await;
    scene.settled(&s1).await;
    let (story, story_flow, story_session) = scene.goal("Story", "tools/step-flow").await;
    let story_session = story_session.expect("the story's session");
    scene.settled(&story_session).await;
    scene
        .tool(&story_session, &STEPPER, "event_emit", json!({ "kind": "build.note", "summary": "half way" }))
        .await;
    let detail = json!({ "event_kind": "build.note" });
    let mut expected = like("event.enqueued", workflow(&story_flow), json!({ "kind": "router" }), detail);
    expected["goal_id"] = json!(story);
    seen.expect(expected).await;

    let pushed = scene.review(&s1).await;
    let report = text(&pushed["report_id"]);
    let detail = json!({ "report_id": report, "report_kind": "review", "version": 1 });
    let mut expected = like("report.pushed", owner.clone(), human(), detail);
    expected["goal_id"] = json!(goal);
    seen.expect(expected).await;
    scene.tool(&s1, &STEPPER, "report_review", json!({ "action": "withdraw" })).await;
    let detail = json!({ "report_id": report, "version": 1 });
    seen.expect(like("report.withdrawn", owner.clone(), human(), detail)).await;

    let skipped = pushed_review(&scene, &mut seen, &s1, &owner).await;
    let story_owner = workflow(&story_flow);
    let deck = scene.present(&story_session).await;
    let deck = (text(&deck["report_id"]), json!(1));
    let detail = json!({ "report_id": deck.0, "report_kind": "presentation", "version": 1 });
    seen.expect(like("report.pushed", story_owner.clone(), human(), detail)).await;
    let answered = pushed_review(&scene, &mut seen, &story_session, &story_owner).await;

    for (report, route, body, owner) in [
        (&skipped, "skip", json!({}), &owner),
        (&deck, "feedback", json!({ "text": "nice deck" }), &story_owner),
        (&answered, "answer", json!({ "answer": "CSV" }), &story_owner),
    ] {
        let mut body = body;
        body["version"] = report.1.clone();
        scene.ok("POST", &format!("/api/reports/{}/{route}", report.0), Some(body)).await;
        let action = match route {
            "skip" => "skipped",
            "answer" => "answered",
            other => other,
        };
        let detail = json!({ "report_id": report.0, "version": report.1, "action": action });
        seen.expect(like("report.replied", human(), owner.clone(), detail)).await;
    }
    scene.close().await;
    seen.all
}

async fn pushed_review(scene: &Scene, seen: &mut Seen, session: &str, owner: &Value) -> (String, Value) {
    let pushed = scene.review(session).await;
    let report = text(&pushed["report_id"]);
    let detail = json!({ "report_id": report, "report_kind": "review" });
    let shown = seen.expect(like("report.pushed", owner.clone(), human(), detail)).await;
    (report, shown["detail"]["version"].clone())
}

async fn chain_and_closing() -> Vec<Value> {
    let mut scene = Scene::base("dev-f4-chain", &[C1]).await;
    let stray = scene.world.projects(C1).join("app").join("stray.txt");
    scene.put_file(&stray, "uncommitted\n");
    scene.epic().await;
    let goal = scene.name("<g>");
    let mut seen = Seen::open(&scene).await;

    let ship = scene.dispatch("tools/ship", &[], Some("261206-live-ship")).await;
    scene.ok("POST", &format!("/api/workflows/{ship}/verify"), Some(json!({}))).await;
    seen.expect(like("workflow.verified", human(), workflow(&ship), json!({}))).await;
    let detail = json!({ "from_node": "implement", "to_node": "review", "move": "next" });
    let mut expected = like("chain.moved", json!({ "kind": "session" }), workflow(&ship), detail);
    expected["goal_id"] = json!(goal);
    let moved = seen.expect(expected).await;
    assert_eq!(moved["from"], session(&node_session(&scene, &ship, "implement")), "{moved}");
    let project = json!({ "kind": "project", "name": "app" });
    for phase in ["started", "failed"] {
        let mut expected = like("workflow.closing", workflow(&ship), project.clone(), json!({ "phase": phase }));
        expected["goal_id"] = json!(goal);
        seen.expect(expected).await;
    }
    fs::remove_file(&stray).unwrap_or_else(|e| panic!("remove {}: {e}", stray.display()));
    scene.ok("POST", &format!("/api/workflows/{ship}/retry-closing"), Some(json!({}))).await;
    for phase in ["started", "landed"] {
        seen.expect(like("workflow.closing", workflow(&ship), project.clone(), json!({ "phase": phase }))).await;
    }
    scene.workflow_state(&ship, "done").await;

    let (story, strict, _) = scene.goal("Story", "tools/strict").await;
    let detail = json!({ "from_node": "review", "to_node": "implement", "move": "rollback" });
    let mut expected = like("chain.moved", json!({ "kind": "session" }), workflow(&strict), detail);
    expected["goal_id"] = json!(story);
    let moved = seen.expect(expected).await;
    assert_eq!(moved["from"], session(&node_session(&scene, &strict, "review")), "{moved}");
    scene.close().await;
    seen.all
}

async fn jobs_and_resources() -> Vec<Value> {
    let scene = Scene::base("dev-f4-jobs", &[C1]).await;
    let chat = scene.world.chat(C1, PERMISSIONS).await;
    let emitter = scene.world.chat(C1, &EMITTER).await;
    let cwd = session_cwd(&scene.world, &chat).await;
    let mut seen = Seen::open(&scene).await;
    let resource = json!({ "kind": "resource", "key": RUST_TEST, "client": C1 });

    let first = scene.run(&chat, &gated("cargo test", "j1", 0)).await;
    let mut expected = like("job.started", session(&chat), json!({ "kind": "job", "id": first }), json!({ "client": C1 }));
    expected["goal_id"] = Value::Null;
    seen.expect(expected).await;
    seen.expect(like("resource.granted", resource.clone(), session(&chat), json!({}))).await;
    let second = scene.run(&chat, &gated("cargo test", "j2", 0)).await;
    seen.expect(like("resource.queued", session(&chat), resource.clone(), json!({}))).await;
    scene.ok("POST", &format!("/api/jobs/{second}/kill"), Some(json!({}))).await;
    seen.expect(like("resource.cancelled", session(&chat), resource.clone(), json!({}))).await;
    let detail = json!({ "state": "killed", "exit_code": null });
    seen.expect(like("job.ended", json!({ "kind": "job", "id": second }), session(&chat), detail)).await;
    go(&cwd, "j1");
    let detail = json!({ "state": "exited", "exit_code": 0 });
    seen.expect(like("job.ended", json!({ "kind": "job", "id": first }), session(&chat), detail)).await;
    seen.expect(like("resource.released", session(&chat), resource, json!({}))).await;

    scene
        .tool(&emitter, &EMITTER, "event_emit", json!({ "kind": "chat.note", "summary": "from a chat" }))
        .await;
    let to = json!({ "kind": "router", "session_id": null });
    seen.expect(like("event.enqueued", session(&emitter), to, json!({ "event_kind": "chat.note" }))).await;
    scene.close().await;
    seen.all
}

async fn clients() -> Vec<Value> {
    let scene = Scene::base_with("dev-f4-clients", &[C1, C2], |config| config.supervised = true).await;
    let sha = scene.upload_artifact().await;
    let mut seen = Seen::open(&scene).await;
    let desk = json!({ "kind": "desk" });
    let c2 = json!({ "kind": "client", "name": C2 });

    scene.world.sever(C2).await;
    let mut expected = like("client.offline", c2.clone(), desk.clone(), json!({}));
    expected["goal_id"] = Value::Null;
    seen.expect(expected).await;
    scene.world.restore(C2).await;
    let online = seen.expect(like("client.online", c2, desk.clone(), json!({}))).await;
    assert!(online["detail"]["version"].as_str().is_some_and(|version| !version.is_empty()), "{online}");

    let (status, body) = scene
        .http("POST", &format!("/api/clients/{C1}/switch-version"), Some(json!({ "sha256": sha })))
        .await;
    assert_eq!(status, 200, "{body}");
    let detail = json!({ "switch_id": body["id"], "phase": "preflight" });
    seen.expect(like("client.switch", desk, json!({ "kind": "client", "name": C1 }), detail)).await;
    scene.switch_ended(C1).await;
    scene.close().await;
    seen.all
}

struct Contract {
    kinds: BTreeMap<String, (Vec<String>, Option<Vec<String>>, Option<Vec<String>>)>,
    entities: BTreeMap<String, BTreeSet<String>>,
}

fn names(value: &Value) -> Vec<String> {
    value.as_array().expect("a list").iter().map(text).collect()
}

fn ends(value: &Value) -> Option<Vec<String>> {
    let named = text(value);
    let kinds: Vec<String> = named.split(" | ").map(str::to_string).collect();
    kinds.iter().all(|kind| kind.is_ascii()).then_some(kinds)
}

fn contract() -> Contract {
    let live = serde_json::to_value(contract_yaml("api/live.yaml")).expect("live.yaml as JSON");
    let kinds = live["interaction_kinds"]
        .as_array()
        .expect("interaction_kinds")
        .iter()
        .map(|item| (text(&item["kind"]), (names(&item["detail"]), ends(&item["from"]), ends(&item["to"]))))
        .collect();
    let entities = live["entity_refs"]
        .as_array()
        .expect("entity_refs")
        .iter()
        .map(|item| {
            let mut fields: BTreeSet<String> = names(&item["fields"]).into_iter().collect();
            fields.insert("kind".to_string());
            (text(&item["kind"]), fields)
        })
        .collect();
    Contract { kinds, entities }
}

fn entity_ok(contract: &Contract, entity: &Value, allowed: &Option<Vec<String>>, frame: &Value) {
    let kind = text(&entity["kind"]);
    let fields = contract
        .entities
        .get(&kind)
        .unwrap_or_else(|| panic!("entity kind {kind} is not in entity_refs: {frame}"));
    let keys: BTreeSet<String> = entity.as_object().expect("an entity object").keys().cloned().collect();
    assert_eq!(&keys, fields, "entity fields follow entity_refs: {frame}");
    if let Some(allowed) = allowed {
        assert!(allowed.contains(&kind), "{kind} is not one of {allowed:?}: {frame}");
    }
}

fn frame_ok(contract: &Contract, frame: &Value) {
    let keys: BTreeSet<&str> = frame.as_object().expect("a frame object").keys().map(String::as_str).collect();
    let fields = BTreeSet::from(["t", "seq", "at", "kind", "from", "to", "goal_id", "detail"]);
    assert_eq!(keys, fields, "{frame}");
    assert!(frame["seq"].is_u64() && frame["at"].is_u64(), "{frame}");
    assert!(frame["goal_id"].is_null() || frame["goal_id"].is_string(), "{frame}");
    let kind = text(&frame["kind"]);
    let (detail, from, to) = contract
        .kinds
        .get(&kind)
        .unwrap_or_else(|| panic!("{kind} is not in interaction_kinds: {frame}"));
    let given: BTreeSet<String> = frame["detail"].as_object().expect("a detail object").keys().cloned().collect();
    let listed: BTreeSet<String> = detail.iter().cloned().collect();
    assert_eq!(given, listed, "detail keys follow interaction_kinds: {frame}");
    assert!(
        frame["detail"].as_object().expect("a detail object").values().all(|value| !value.is_object() && !value.is_array()),
        "detail is flat: {frame}"
    );
    entity_ok(contract, &frame["from"], from, frame);
    entity_ok(contract, &frame["to"], to, frame);
}

fn panic_text(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(text) => *text,
        Err(payload) => match payload.downcast::<&str>() {
            Ok(text) => text.to_string(),
            Err(_) => "a panic without text".to_string(),
        },
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn f_4_every_interaction_kind_comes_from_a_real_entry_with_its_origin() {
    let scenarios: Vec<(&str, Scenario)> = vec![
        ("router_and_events", Box::pin(router_and_events())),
        ("session_controls", Box::pin(session_controls())),
        ("orchestration", Box::pin(orchestration())),
        ("reports_and_sends", Box::pin(reports_and_sends())),
        ("chain_and_closing", Box::pin(chain_and_closing())),
        ("jobs_and_resources", Box::pin(jobs_and_resources())),
        ("clients", Box::pin(clients())),
    ];
    let mut runs = JoinSet::new();
    for (name, scenario) in scenarios {
        runs.spawn(async move {
            let limited = async move {
                tokio::time::timeout(SCENARIO_LIMIT, scenario)
                    .await
                    .unwrap_or_else(|_| panic!("the scenario did not finish within {SCENARIO_LIMIT:?}"))
            };
            (name, tokio::spawn(limited).await)
        });
    }
    let mut failed = Vec::new();
    let mut frames = Vec::new();
    while let Some(done) = runs.join_next().await {
        let (name, outcome) = done.expect("a scenario task");
        match outcome {
            Ok(seen) => frames.push((name, seen)),
            Err(err) => failed.push(format!("{name}: {}", panic_text(err.into_panic()))),
        }
    }
    failed.sort();
    assert!(failed.is_empty(), "{} scenario(s) failed:\n{}", failed.len(), failed.join("\n"));

    let contract = contract();
    let mut kinds = BTreeSet::new();
    for (name, seen) in &frames {
        let seqs: Vec<u64> = seen.iter().map(|frame| frame["seq"].as_u64().expect("a seq")).collect();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{name}: seq rises on one connection: {seqs:?}");
        for frame in seen {
            frame_ok(&contract, frame);
            kinds.insert(text(&frame["kind"]));
        }
    }
    let listed: BTreeSet<String> = contract.kinds.keys().cloned().collect();
    let missing: Vec<&String> = listed.difference(&kinds).collect();
    assert!(missing.is_empty(), "no real entry produced {missing:?}");
}
