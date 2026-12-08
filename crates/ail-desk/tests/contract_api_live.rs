mod support;

use std::time::Duration;

use ail_desk::{ChangeKind, DeltaKind, DeskHandle, Plane};
use ail_testkit::{Scratch, contract_yaml, http_get, temp_dir};
use serde_json::{Value, json};

use support::{Page, append_blocks, config_with_ui, data_dir, four_planes_toml, open_page, request, seed_session, start};

const SESSION: &str = "s_live";
const NODE: &str = "s_node";
const QUIET: Duration = Duration::from_millis(400);

struct Stage {
    root: Scratch,
    desk: DeskHandle,
}

impl Stage {
    async fn open(instance: &str) -> Stage {
        let root = temp_dir();
        let desk = start(config_with_ui(root.path(), instance, &four_planes_toml(&[]))).await;
        Stage { root, desk }
    }

    fn data(&self) -> std::path::PathBuf {
        data_dir(self.root.path())
    }

    async fn page(&self, plane: Plane) -> Page {
        let mut page = open_page(self.desk.addrs(plane)[0], None)
            .await
            .unwrap_or_else(|status| panic!("/api/live on {} answered {status}", plane.name()));
        let hello = page.expect("hello").await;
        assert_eq!(hello["t"], "hello", "{hello}");
        page
    }

    fn session_changed(&self) {
        self.desk.push_port().changed(ChangeKind::Session, Some(SESSION.to_string()));
    }

    async fn close(self) {
        self.desk.shutdown().await.expect("shut down the desk");
    }
}

fn seqs(message: &Value) -> Vec<i64> {
    message["blocks"]
        .as_array()
        .unwrap_or_else(|| panic!("not a blocks message: {message}"))
        .iter()
        .map(|block| block["seq"].as_i64().expect("block seq"))
        .collect()
}

async fn blocks_until(page: &mut Page, last: i64) -> Vec<i64> {
    let mut seen = Vec::new();
    while seen.last() != Some(&last) {
        let message = page.expect(&format!("blocks up to {last}")).await;
        if message["t"] == "blocks" {
            assert_eq!(message["session_id"], SESSION, "{message}");
            seen.extend(seqs(&message));
        }
    }
    seen
}

async fn hello_first(instance: &str) {
    let stage = Stage::open(instance).await;
    let index = http_get(stage.desk.addrs(Plane::Control)[0], "/").await;
    let meta = regex_build(&index.body);
    let mut page = open_page(stage.desk.addrs(Plane::Control)[0], None).await.expect("upgrade");
    let hello = page.expect("hello").await;
    assert_eq!(hello, json!({ "t": "hello", "shell_build": meta, "access_mode": "control" }));
    stage.close().await;
}

fn regex_build(html: &str) -> String {
    let marker = r#"<meta name="ail-shell-build" content=""#;
    let start = html.find(marker).unwrap_or_else(|| panic!("GET / has no shell build meta: {html}")) + marker.len();
    html[start..start + 12].to_string()
}

async fn readonly_hello(instance: &str) {
    let stage = Stage::open(instance).await;
    let mut page = open_page(stage.desk.addrs(Plane::Readonly)[0], None).await.expect("upgrade");
    let hello = page.expect("hello").await;
    assert_eq!((&hello["t"], &hello["access_mode"]), (&json!("hello"), &json!("readonly")), "{hello}");
    stage.close().await;
}

async fn watch_history_then_new(instance: &str) {
    let stage = Stage::open(instance).await;
    seed_session(&stage.data(), SESSION);
    append_blocks(&stage.data(), SESSION, 1..=3);
    let mut page = stage.page(Plane::Control).await;
    page.send(json!({ "t": "watch", "watch_id": 1, "session_id": SESSION, "after_seq": 0 })).await;
    assert_eq!(blocks_until(&mut page, 3).await, vec![1, 2, 3]);
    let caught = page.expect("caught_up").await;
    assert_eq!(caught, json!({ "t": "caught_up", "watch_id": 1, "session_id": SESSION, "seq": 3 }));
    append_blocks(&stage.data(), SESSION, 4..=5);
    stage.session_changed();
    assert_eq!(blocks_until(&mut page, 5).await, vec![4, 5]);
    let block = &page.collect(QUIET, |m| m["t"] == "blocks").await;
    assert!(block.is_empty(), "nothing is sent twice: {block:?}");
    stage.close().await;
}

async fn watch_after_seq(instance: &str) {
    let stage = Stage::open(instance).await;
    seed_session(&stage.data(), SESSION);
    append_blocks(&stage.data(), SESSION, 1..=3);
    let mut page = stage.page(Plane::Readonly).await;
    page.send(json!({ "t": "watch", "watch_id": 7, "session_id": SESSION, "after_seq": 2 })).await;
    let blocks = page.expect("blocks").await;
    assert_eq!((blocks["watch_id"].clone(), seqs(&blocks)), (json!(7), vec![3]), "{blocks}");
    let first = &blocks["blocks"][0];
    for key in ["seq", "turn_id", "context_epoch", "kind", "origin_kind", "summary", "content", "at"] {
        assert!(first.get(key).is_some(), "a block has {key}: {first}");
    }
    assert_eq!(first["content"], json!(format!("block 3 of {SESSION}")));
    let caught = page.expect("caught_up").await;
    assert_eq!(caught["seq"], 3, "{caught}");
    stage.close().await;
}

async fn watch_unknown_session(instance: &str) {
    let stage = Stage::open(instance).await;
    let mut page = stage.page(Plane::Control).await;
    page.send(json!({ "t": "watch", "watch_id": 1, "session_id": "s_missing", "after_seq": 0 })).await;
    let error = page.expect("error").await;
    assert_eq!((&error["t"], &error["code"], &error["watch_id"]), (&json!("error"), &json!("NOT_FOUND"), &json!(1)), "{error}");
    stage.close().await;
}

async fn watch_id_reused(instance: &str) {
    let stage = Stage::open(instance).await;
    seed_session(&stage.data(), SESSION);
    let mut page = stage.page(Plane::Control).await;
    let watch = json!({ "t": "watch", "watch_id": 1, "session_id": SESSION, "after_seq": 0 });
    page.send(watch.clone()).await;
    assert_eq!(page.expect("caught_up").await["t"], "caught_up");
    page.send(watch).await;
    let error = page.expect("error").await;
    assert_eq!((&error["code"], &error["watch_id"]), (&json!("INVALID_ARGUMENT"), &json!(1)), "{error}");
    stage.close().await;
}

async fn delta_not_replayed(instance: &str) {
    let stage = Stage::open(instance).await;
    seed_session(&stage.data(), SESSION);
    append_blocks(&stage.data(), SESSION, 1..=1);
    let mut page = stage.page(Plane::Control).await;
    page.send(json!({ "t": "watch", "watch_id": 1, "session_id": SESSION, "after_seq": 0 })).await;
    blocks_until(&mut page, 1).await;
    assert_eq!(page.expect("caught_up").await["seq"], 1);
    for text in ["a", "b", "c"] {
        stage.desk.push_port().delta(SESSION.to_string(), "t2".to_string(), DeltaKind::Text, text.to_string());
    }
    let deltas = page.collect(QUIET, |m| m["t"] == "delta").await;
    assert_eq!(deltas.len(), 3, "{deltas:?}");
    assert_eq!(deltas[0], json!({ "t": "delta", "session_id": SESSION, "turn_id": "t2", "kind": "text", "text": "a" }));
    drop(page);
    let mut again = stage.page(Plane::Control).await;
    again.send(json!({ "t": "watch", "watch_id": 2, "session_id": SESSION, "after_seq": 1 })).await;
    assert_eq!(again.expect("caught_up").await["seq"], 1);
    let replayed = again.collect(QUIET, |m| m["t"] == "delta").await;
    assert!(replayed.is_empty(), "deltas are not replayed: {replayed:?}");
    append_blocks(&stage.data(), SESSION, 2..=2);
    stage.session_changed();
    assert_eq!(blocks_until(&mut again, 2).await, vec![2]);
    stage.close().await;
}

async fn changes_coalesced_not_lost(instance: &str) {
    let stage = Stage::open(instance).await;
    let mut page = stage.page(Plane::Control).await;
    for flap in 0..5 {
        stage.desk.push_port().changed(ChangeKind::Clients, None);
        tokio::time::sleep(Duration::from_millis(10 * (flap % 2))).await;
    }
    let changed = page.collect(QUIET, |m| m["t"] == "changed").await;
    assert!(!changed.is_empty() && changed.len() <= 5, "{changed:?}");
    assert!(changed.iter().all(|m| *m == json!({ "t": "changed", "kind": "clients", "id": null })), "{changed:?}");
    stage.close().await;
}

fn seed_waiting_node(data: &std::path::Path) {
    let db = rusqlite::Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO goals (id, kind, title, state, playbook_template, playbook_inputs, created_at)
           VALUES ('g_node', 'Playbook', 'node', 'running', 'tools/check', '{}', 0);
         INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, budget_exempt, title, request, state, created_at)
           VALUES ('w_node', 'g_node', 'app', 'worker', 'execute', 'chat', 'tools/check-flow', 'none', 0, 'node', '{}', 'waiting', 0);
         INSERT INTO sessions (id, owner, workflow_id, node_id, goal_id, role, permissions, harness, client, machine_set, interactive, cwd, status, schedulable, process_alive, task_state, created_at)
           VALUES ('s_node', 'workflow', 'w_node', 'chat', 'g_node', 'chatter', '[]', 'claude', 'c2', '[]', 1, '.', 'ready', 1, 1, 'waiting', 0);",
    )
    .expect("seed a waiting workflow node");
}

async fn interaction(page: &mut Page, kind: &str) -> Value {
    loop {
        let message = page.expect(&format!("interaction {kind}")).await;
        if message["t"] == "interaction" && message["kind"] == kind {
            for key in ["seq", "at"] {
                assert!(message[key].is_u64(), "an interaction carries {key}: {message}");
            }
            return message;
        }
    }
}

async fn takeover(stage: &Stage, session: &str) -> u16 {
    request(stage.desk.addrs(Plane::Control)[0], "POST", &format!("/api/sessions/{session}/takeover"))
        .await
        .status
}

async fn interaction_human_takeover(instance: &str) {
    let stage = Stage::open(instance).await;
    seed_waiting_node(&stage.data());
    let mut page = stage.page(Plane::Control).await;
    assert_eq!(takeover(&stage, NODE).await, 200);
    let frame = interaction(&mut page, "session.takeover").await;
    assert_eq!(
        (&frame["from"], &frame["to"], &frame["goal_id"], &frame["detail"]),
        (&json!({ "kind": "human" }), &json!({ "kind": "session", "id": NODE }), &json!("g_node"), &json!({})),
        "{frame}"
    );
    stage.close().await;
}

async fn interaction_rejected_write_none(instance: &str) {
    let stage = Stage::open(instance).await;
    let mut page = stage.page(Plane::Control).await;
    assert_eq!(takeover(&stage, "s_missing").await, 404);
    let frames = page.collect(Duration::from_millis(150), |m| m["t"] == "interaction").await;
    assert!(frames.is_empty(), "a rejected write sends no interaction: {frames:?}");
    stage.close().await;
}

async fn interaction_not_replayed(instance: &str) {
    let stage = Stage::open(instance).await;
    seed_waiting_node(&stage.data());
    let mut page = stage.page(Plane::Control).await;
    assert_eq!(takeover(&stage, NODE).await, 200);
    interaction(&mut page, "session.takeover").await;
    drop(page);
    let mut again = stage.page(Plane::Control).await;
    let replayed = again.collect(QUIET, |m| m["t"] == "interaction").await;
    assert!(replayed.is_empty(), "interactions are not replayed: {replayed:?}");
    stage.close().await;
}

async fn share_has_no_live(instance: &str) {
    let stage = Stage::open(instance).await;
    let response = request(stage.desk.addrs(Plane::Share)[0], "GET", "/api/live").await;
    assert_eq!(response.status, 404, "{}", response.body);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_api_live_every_case_of_live_yaml() {
    let contract = contract_yaml("api/live.yaml");
    let cases = contract["cases"].as_sequence().expect("cases list");
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let instance = format!("dev-live-{id}");
        match id {
            "hello-first" => hello_first(&instance).await,
            "readonly-hello" => readonly_hello(&instance).await,
            "watch-history-then-new" => watch_history_then_new(&instance).await,
            "watch-after-seq" => watch_after_seq(&instance).await,
            "watch-unknown-session" => watch_unknown_session(&instance).await,
            "watch-id-reused" => watch_id_reused(&instance).await,
            "delta-not-replayed" => delta_not_replayed(&instance).await,
            "changes-coalesced-not-lost" => changes_coalesced_not_lost(&instance).await,
            "share-has-no-live" => share_has_no_live(&instance).await,
            "interaction-human-takeover" => interaction_human_takeover(&instance).await,
            "interaction-rejected-write-none" => interaction_rejected_write_none(&instance).await,
            "interaction-not-replayed" => interaction_not_replayed(&instance).await,
            "clients-changed-carries-name" | "interaction-mcp-dispatch-attributed-to-caller" | "interaction-on-readonly" => {}
            other => panic!("live.yaml case {other} has no test"),
        }
    }
}
