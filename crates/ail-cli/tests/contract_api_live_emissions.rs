mod support;

use std::any::Any;
use std::collections::BTreeSet;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use ail_testkit::{FaultGit, contract_yaml};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use support::delete_client;
use support::jobs::{gated, go, wait_started};
use support::live::{C1, C2, Live, OWNER, RUST_TEST, Scene, hold_app_checkout, text};
use support::world::checkout_ok;

const PARALLEL: usize = 6;
const CASE_LIMIT: Duration = Duration::from_secs(120);
const WITHIN: Duration = Duration::from_secs(2);
const NONE_WITHIN: Duration = Duration::from_millis(300);
const LANGUAGE: &str = "/api/state/shell/global/language";

struct Case {
    id: String,
    setup: String,
    changed: Vec<Value>,
    after_checkout: Vec<Value>,
    status: Option<u16>,
    none: bool,
}

fn contract() -> (BTreeSet<String>, Vec<Case>) {
    let contract = serde_json::to_value(contract_yaml("api/live-emissions.yaml")).expect("live-emissions.yaml as JSON");
    let setups = contract["setups"].as_object().expect("setups").keys().cloned().collect();
    let cases = contract["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .map(|case| Case {
            id: text(&case["id"]),
            setup: text(&case["setup"]),
            changed: case["expect_changed"].as_array().cloned().unwrap_or_default(),
            after_checkout: case["expect_changed_after_checkout"].as_array().cloned().unwrap_or_default(),
            status: case["expect_status"].as_u64().map(|status| status as u16),
            none: case["expect_none"] == json!(true),
        })
        .collect();
    (setups, cases)
}

fn wanted(scene: &Scene, expected: &[Value]) -> Vec<(String, Option<String>)> {
    expected
        .iter()
        .map(|item| (text(&item["kind"]), scene.resolve(&item["id"])))
        .collect()
}

async fn base(case: &Case, instance: &str) -> Scene {
    match case.id.as_str() {
        "client-online" => {
            let scene = Scene::base(instance, &[C1, C2]).await;
            scene.world.sever(C2).await;
            scene
        }
        "client-delete" => {
            let scene = Scene::base(instance, &[C1]).await;
            scene.pair(C2).await;
            scene
        }
        "switch-version" => {
            let mut scene = Scene::base_with(instance, &[C1], |config| config.supervised = true).await;
            let sha = scene.upload_artifact().await;
            scene.set("<sha>", sha);
            scene
        }
        "state-delete" => {
            let scene = Scene::base(instance, &[C1]).await;
            scene.ok("PUT", LANGUAGE, Some(json!({ "value": "en" }))).await;
            scene
        }
        _ => Scene::base(instance, &[C1]).await,
    }
}

async fn playbook(instance: &str) -> Scene {
    let mut scene = Scene::base(instance, &[C1]).await;
    scene.playbook().await;
    scene
}

async fn epic(instance: &str) -> Scene {
    let mut scene = Scene::base(instance, &[C1]).await;
    scene.epic().await;
    scene
}

async fn faulted(case: &Case, instance: &str) -> Scene {
    let mut scene = Scene::base(instance, &[C1]).await;
    match case.id.as_str() {
        "workflow-retry-closing" => {
            let stray = scene.world.projects(C1).join("app").join("stray.txt");
            scene.put_file(&stray, "uncommitted\n");
            scene.epic().await;
            let workflow = scene.dispatch("tools/ship", &[], Some("261206-live-closing")).await;
            scene.ok("POST", &format!("/api/workflows/{workflow}/verify"), Some(json!({}))).await;
            scene.workflow_state(&workflow, "failed").await;
            let fault = scene.row("SELECT fault_kind FROM workflows WHERE id = ?1", &workflow);
            assert_eq!(fault, "closing_failed");
            fs::remove_file(&stray).unwrap_or_else(|e| panic!("remove {}: {e}", stray.display()));
            scene.set("<w>", workflow);
        }
        "workflow-retry-handoff" => {
            let (goal, workflow, _) = scene.goal("Story", "tools/tell-flow").await;
            scene.world.settled_goal(&goal, "failed").await;
            let fault = scene.row("SELECT fault_kind FROM workflows WHERE id = ?1", &workflow);
            assert_eq!(fault, "handoff_failed");
            let router = scene.router().await;
            scene.ok("POST", &format!("/api/sessions/{router}/takeover"), Some(json!({}))).await;
            scene.set("<g>", goal);
            scene.set("<w>", workflow);
        }
        "workflow-clear-fault" => {
            let (goal, workflow, _) = scene.goal("Story", "tools/hold-flow").await;
            let seeded = scene
                .world
                .desk_db()
                .execute(
                    "UPDATE workflows SET state = 'failed', fault_kind = 'orphan_blocked', fault_reason = 'seeded for the case', \
                     fault_at = 1 WHERE id = ?1",
                    [&workflow],
                )
                .expect("seed a fault");
            assert_eq!(seeded, 1);
            scene.set("<g>", goal);
            scene.set("<w>", workflow);
        }
        other => panic!("workflow_fault has no variant for case {other}"),
    }
    scene
}

async fn setup(case: &Case) -> (Scene, Option<Arc<FaultGit>>) {
    let instance = format!("dev-live-emit-{}", case.id);
    let instance = instance.as_str();
    let scene = match case.setup.as_str() {
        "bare" if case.id == "main-repo-register" => {
            let fault = hold_app_checkout();
            let held = fault.clone();
            let scene = Scene::bare(instance, &[C1], move |config| config.git = held.clone()).await;
            scene.prepare_main().await;
            return (scene, Some(fault));
        }
        "bare" => Scene::bare(instance, &[C1], |_| {}).await,
        "base" => base(case, instance).await,
        "playbook_running" => playbook(instance).await,
        "workflow_session" => {
            let scene = playbook(instance).await;
            if case.id == "session-handback-workflow" {
                let s1 = scene.name("<s1>");
                scene.ok("POST", &format!("/api/sessions/{s1}/takeover"), Some(json!({}))).await;
            }
            scene
        }
        "queued_job" => {
            let mut scene = playbook(instance).await;
            scene.queued_job().await;
            scene
        }
        "unverified_blocked" => {
            let mut scene = epic(instance).await;
            let before = scene.dispatch("tools/hold-flow", &[], None).await;
            let workflow = scene.dispatch("tools/hold-flow", std::slice::from_ref(&before), None).await;
            scene.set("<wp>", before);
            scene.set("<w>", workflow);
            scene
        }
        "unverified_ready" => {
            let mut scene = epic(instance).await;
            let workflow = scene.dispatch("tools/hold-flow", &[], None).await;
            scene.set("<w>", workflow);
            scene
        }
        "workflow_fault" => faulted(case, instance).await,
        "replace_tree" => {
            let mut scene = epic(instance).await;
            let (old, owner) = scene.module().await;
            let child = scene.dispatch_by(&owner, &OWNER, "tools/hold-flow", &[], None).await;
            let successor = scene.dispatch("tools/hold-flow", std::slice::from_ref(&old), None).await;
            scene.ok("POST", &format!("/api/workflows/{old}/terminate"), Some(json!({ "reason": "start over" }))).await;
            scene.set("<old>", old);
            scene.set("<child>", child);
            scene.set("<succ>", successor);
            scene
        }
        "epic" => epic(instance).await,
        "user_session" => {
            let mut scene = Scene::base(instance, &[C1]).await;
            let session = scene.chat().await;
            scene.set("<s>", session);
            scene
        }
        "failed_session" => {
            let mut scene = Scene::base(instance, &[C1]).await;
            let session = scene.chat().await;
            let steps = json!([{ "agent_message_chunk": "about to fail" }, { "error": { "code": -32603, "message": "internal" } }]);
            scene.world.say(&session, steps).await;
            scene
                .world
                .wait_get(&format!("/api/sessions/{session}"), "the turn fails the session", |status, body| {
                    status == 200 && body["status"] == json!("failed")
                })
                .await;
            scene.set("<s>", session);
            scene
        }
        "close_failed_session" => {
            let mut scene = Scene::base(instance, &[C1]).await;
            let session = scene.chat().await;
            let seeded = scene
                .world
                .desk_db()
                .execute(
                    "UPDATE sessions SET status = 'failed', close_failed = 1, idle_close_at = NULL WHERE id = ?1",
                    [&session],
                )
                .expect("seed a close_failed session");
            assert_eq!(seeded, 1);
            scene.set("<s>", session);
            scene
        }
        "waiting_review" => {
            let mut scene = playbook(instance).await;
            let pushed = scene.review(&scene.name("<s1>")).await;
            scene.set("<r>", text(&pushed["report_id"]));
            scene
        }
        "presentation" => {
            let mut scene = playbook(instance).await;
            let pushed = scene.present(&scene.name("<s1>")).await;
            scene.set("<r>", text(&pushed["report_id"]));
            scene
        }
        "event_pending" => {
            let mut scene = Scene::base(instance, &[C1]).await;
            let event = scene
                .ok("POST", "/api/events", Some(json!({ "plugin": "tools", "kind": "ci.finished", "summary": "green" })))
                .await;
            scene.set("<e>", event["id"].to_string());
            scene
        }
        "terminal" => {
            let mut scene = Scene::base(instance, &[C1]).await;
            let opened = scene
                .ok("POST", "/api/terminals", Some(json!({ "client": C1, "cols": 80, "rows": 24 })))
                .await;
            scene.set("<t>", text(&opened["id"]));
            scene
        }
        other => panic!("setup {other} has no builder"),
    };
    (scene, None)
}

async fn post(scene: &Scene, path: &str, body: Value) -> Option<(u16, Value)> {
    Some(scene.http("POST", path, Some(body)).await)
}

async fn act(id: &str, scene: &mut Scene) -> Option<(u16, Value)> {
    match id {
        "pair" => {
            scene.pair(C2).await;
            None
        }
        "client-online" => {
            scene.world.restore(C2).await;
            None
        }
        "client-offline" => {
            scene.world.sever(C1).await;
            None
        }
        "client-delete" => {
            let response = delete_client(&scene.world.desk, C2).await;
            Some((response.status, json!(response.body)))
        }
        "artifact-upload" => {
            scene.upload_artifact().await;
            None
        }
        "switch-version" => {
            let (status, body) = scene
                .http("POST", &format!("/api/clients/{C1}/switch-version"), Some(json!({ "sha256": scene.name("<sha>") })))
                .await;
            assert_eq!(status, 200, "{body}");
            Some((status, body))
        }
        "cfg-bindings" => Some(
            scene
                .http(
                    "PUT",
                    "/api/cfg/harness-bindings",
                    Some(json!({ "items": [
                        { "scope": "tier", "key": "default", "harness": "claude" },
                        { "scope": "role", "key": "tools/stepper", "harness": "claude", "model": "m2" }
                    ] })),
                )
                .await,
        ),
        "cfg-capacity" | "cfg-capacity-admits-job" => {
            let items = json!({ "items": [{ "resource": RUST_TEST, "client_name": C1, "capacity": 1 }] });
            Some(scene.http("PUT", "/api/cfg/resource-capacity", Some(items)).await)
        }
        "cfg-envelopes" => {
            let items = json!({ "items": [{ "project": "tools", "permissions": ["workspace_read"] }] });
            Some(scene.http("PUT", "/api/cfg/plugin-envelopes", Some(items)).await)
        }
        "state-put" => Some(scene.http("PUT", LANGUAGE, Some(json!({ "value": "zh" }))).await),
        "state-delete" => Some(scene.http("DELETE", LANGUAGE, None).await),
        "main-repo-register" => Some(scene.http("PUT", "/api/main-repo", Some(json!({ "client": C1, "name": "main" }))).await),
        "shortcut-run" => {
            let (status, body) = scene.http("POST", "/api/shortcuts/hello/run", Some(json!({}))).await;
            scene.set("<new>", text(&body["session_id"]));
            Some((status, body))
        }
        "goal-create" => {
            let body = json!({ "kind": "Playbook", "title": "two more steps", "template": "tools/two-step", "project": "app", "inputs": {} });
            let (status, created) = scene.http("POST", "/api/goals", Some(body)).await;
            let first = scene.row("SELECT workflow_id FROM sessions WHERE id = ?1", &text(&created["session_ids"][0]));
            scene.set("<new goal>", text(&created["goal_id"]));
            scene.set("<new n1>", first);
            Some((status, created))
        }
        "goal-terminate" => post(scene, &format!("/api/goals/{}/terminate", scene.name("<g>")), json!({ "reason": "not needed" })).await,
        "goal-architect-replace" => {
            let path = format!("/api/goals/{}/architect-replace", scene.name("<g>"));
            let (status, body) = scene.http("POST", &path, Some(json!({ "request": "plan it again" }))).await;
            scene.set("<new arch>", text(&body["workflow_id"]));
            Some((status, body))
        }
        "goal-budget" => post(scene, &format!("/api/goals/{}/budget", scene.name("<g>")), json!({ "execute_limit": 30 })).await,
        "workflow-send" => post(scene, &format!("/api/workflows/{}/send", scene.name("<w1>")), json!({ "message": "how far along?" })).await,
        "workflow-terminate" => {
            post(scene, &format!("/api/workflows/{}/terminate", scene.name("<w1>")), json!({ "reason": "not needed" })).await
        }
        "workflow-retry-closing" => post(scene, &format!("/api/workflows/{}/retry-closing", scene.name("<w>")), json!({})).await,
        "workflow-retry-handoff" => post(scene, &format!("/api/workflows/{}/retry-handoff", scene.name("<w>")), json!({})).await,
        "workflow-clear-fault" => post(scene, &format!("/api/workflows/{}/clear-fault", scene.name("<w>")), json!({})).await,
        "workflow-replace" => {
            let path = format!("/api/workflows/{}/replace", scene.name("<old>"));
            let (status, body) = scene.http("POST", &path, Some(json!({ "adopt_children": true }))).await;
            scene.set("<new>", text(&body["workflow_id"]));
            Some((status, body))
        }
        "workflow-verify-blocked" | "workflow-verify-ready" => {
            post(scene, &format!("/api/workflows/{}/verify", scene.name("<w>")), json!({})).await
        }
        "events-ingest" => post(scene, "/api/events", json!({ "plugin": "tools", "kind": "ci.finished", "summary": "green" })).await,
        "events-drop" => post(scene, &format!("/api/events/{}/drop", scene.name("<e>")), json!({ "reason": "seen" })).await,
        "router-message" => post(scene, "/api/router/messages", json!({ "text": "what is running?" })).await,
        "session-create" => {
            let body = json!({ "client": C1, "harness": "claude", "permissions": ["workspace_read"] });
            let (status, created) = scene.http("POST", "/api/sessions", Some(body)).await;
            scene.set("<new>", text(&created["session_id"]));
            Some((status, created))
        }
        "session-message" => {
            let steps = json!([{ "agent_message_chunk": "hi" }, { "end": "end_turn" }]).to_string();
            post(scene, &format!("/api/sessions/{}/messages", scene.name("<s>")), json!({ "text": steps })).await
        }
        "session-config" => {
            post(scene, &format!("/api/sessions/{}/config", scene.name("<s>")), json!({ "config_id": "model", "value": "m2" })).await
        }
        "session-close" => post(scene, &format!("/api/sessions/{}/close", scene.name("<s>")), json!({})).await,
        "session-confirm-close-failed" => {
            post(scene, &format!("/api/sessions/{}/confirm-close-failed", scene.name("<s>")), json!({})).await
        }
        "session-retry" => post(scene, &format!("/api/sessions/{}/retry", scene.name("<s>")), json!({})).await,
        "session-takeover-workflow" => post(scene, &format!("/api/sessions/{}/takeover", scene.name("<s1>")), json!({})).await,
        "session-handback-workflow" => post(scene, &format!("/api/sessions/{}/handback", scene.name("<s1>")), json!({})).await,
        "report-answer" => {
            post(scene, &format!("/api/reports/{}/answer", scene.name("<r>")), json!({ "version": 1, "answer": "CSV" })).await
        }
        "report-skip" => post(scene, &format!("/api/reports/{}/skip", scene.name("<r>")), json!({ "version": 1 })).await,
        "report-feedback" => {
            post(scene, &format!("/api/reports/{}/feedback", scene.name("<r>")), json!({ "version": 1, "text": "nice deck" })).await
        }
        "report-share" => {
            let path = format!("/api/reports/{}/versions/1/share", scene.name("<r>"));
            Some(scene.http("PUT", &path, Some(json!({ "shared": true }))).await)
        }
        "job-lifecycle" => {
            let job = scene.run(&scene.name("<s1>"), &gated("lifecycle", "lifecycle", 0)).await;
            scene.set("<j>", job);
            None
        }
        "job-kill" => post(scene, &format!("/api/jobs/{}/kill", scene.name("<j>")), json!({})).await,
        "terminal-create" => post(scene, "/api/terminals", json!({ "client": C1, "cols": 80, "rows": 24 })).await,
        "terminal-delete" => Some(scene.http("DELETE", &format!("/api/terminals/{}", scene.name("<t>")), None).await),
        "journal-manual" => post(scene, "/api/journal", json!({ "summary": "a note by hand", "goal_id": scene.name("<g>") })).await,
        "ui-bundle-upload" => {
            let (status, body) = scene.upload_ui("demo").await;
            Some((status, json!(body)))
        }
        "rejected-binding" => {
            let items = json!({ "items": [{ "scope": "tier", "key": "default", "harness": "no-such-harness" }] });
            Some(scene.http("PUT", "/api/cfg/harness-bindings", Some(items)).await)
        }
        "rejected-state-conflict" => {
            Some(scene.http("PUT", LANGUAGE, Some(json!({ "value": "zh", "if_version": 99 }))).await)
        }
        "rejected-unknown-session" => post(scene, "/api/sessions/s_missing/takeover", json!({})).await,
        "join-code-no-read-model" => post(scene, "/api/join-codes", json!({})).await,
        other => panic!("live-emissions.yaml case {other} has no test"),
    }
}

async fn then(case: &Case, scene: &Scene, live: &mut Live, fault: Option<Arc<FaultGit>>) {
    match case.id.as_str() {
        "main-repo-register" => {
            scene
                .world
                .wait_get("/api/main-repo", "the main client's configuration is accepted", |status, body| {
                    status == 200 && !body["snapshot"].is_null()
                })
                .await;
            scene
                .world
                .wait_get("/api/projects", "tools is checked out while app is held", |status, body| {
                    status == 200 && checkout_ok(body, "tools") && !checkout_ok(body, "app")
                })
                .await;
            live.settle().await;
            fault.expect("the checkouts are held").release();
            live.changed(&wanted(scene, &case.after_checkout), WITHIN).await;
            scene
                .world
                .wait_get("/api/projects", "app and tools are checked out", |status, body| {
                    status == 200 && checkout_ok(body, "app") && checkout_ok(body, "tools")
                })
                .await;
        }
        "job-lifecycle" => {
            let s1 = scene.name("<s1>");
            let cwd = scene.cwd(&s1).await;
            wait_started(&cwd, "lifecycle").await;
            live.settle().await;
            go(&cwd, "lifecycle");
            live.changed(&[("jobs".to_string(), Some(s1))], WITHIN).await;
        }
        "workflow-retry-closing" => scene.workflow_state(&scene.name("<w>"), "done").await,
        "switch-version" => {
            scene.switch_ended(C1).await;
        }
        _ => assert!(case.after_checkout.is_empty(), "{} has no checkout phase", case.id),
    }
}

async fn run(case: Case) {
    let (mut scene, fault) = setup(&case).await;
    let mut live = Live::open(scene.control()).await;
    live.settle().await;
    match (act(&case.id, &mut scene).await, case.status) {
        (Some((status, body)), Some(want)) => assert_eq!(status, want, "{body}"),
        (Some((status, body)), None) => assert!((200..300).contains(&status), "{status} {body}"),
        (None, want) => assert_eq!(want, None, "the action answers no status"),
    }
    if case.none {
        let frames = live.frames(NONE_WITHIN).await;
        let changed: Vec<&Value> = frames.iter().filter(|frame| frame["t"] == json!("changed")).collect();
        assert!(changed.is_empty(), "nothing changed, yet the page got {changed:?}");
    } else {
        live.changed(&wanted(&scene, &case.changed), WITHIN).await;
    }
    then(&case, &scene, &mut live, fault).await;
    scene.close().await;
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
async fn contract_api_live_emissions_every_case_of_live_emissions_yaml() {
    let (setups, cases) = contract();
    let gate = Arc::new(Semaphore::new(PARALLEL));
    let mut runs = JoinSet::new();
    for case in cases {
        assert!(setups.contains(&case.setup), "case {} names an unknown setup {}", case.id, case.setup);
        let gate = gate.clone();
        runs.spawn(async move {
            let _slot = gate.acquire_owned().await.expect("the gate stays open");
            let id = case.id.clone();
            let limited = async move {
                if tokio::time::timeout(CASE_LIMIT, run(case)).await.is_err() {
                    panic!("the case did not finish within {CASE_LIMIT:?}");
                }
            };
            (id, tokio::spawn(limited).await)
        });
    }
    let mut failed = Vec::new();
    while let Some(done) = runs.join_next().await {
        let (id, outcome) = done.expect("a case task");
        if let Err(err) = outcome {
            failed.push(format!("{id}: {}", panic_text(err.into_panic())));
        }
    }
    failed.sort();
    assert!(failed.is_empty(), "{} case(s) failed:\n{}", failed.len(), failed.join("\n"));
}
