mod support;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ail_desk::{DeskHandle, Plane};
use ail_testkit::{Scratch, contract_yaml, http_get, temp_dir};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use support::{append_blocks, config, data_dir, four_planes_toml, hot_transcripts, seed_session, start};

const PLANES: [Plane; 2] = [Plane::Control, Plane::Readonly];
const MAIN_CLIENT: &str = "workstation";
const BUILDER: &str = "linux-builder";
const PAGE_BYTES: usize = 1024 * 1024;

const MAIN_YAML: &str = "version: 1\nprojects:\n  - {name: main, kind: main}\n  - {name: tools, kind: plugin}\n";

const PLUGIN_YAML: &str = "version: 1
roles:
  - {name: reviewer, prompt: prompts/reviewer.md, permissions: [workspace_read], tier: strong}
  - name: lint
    executor: script
    script: {mode: exit_code, argv: [sh, '{plugin}/scripts/lint.sh'], timeout_s: 600}
    permissions: []
workflows:
  - name: lint-gate
    role_class: worker
    graph: execute
    closing_mode: none
    budget_exempt: true
    chain:
      - {node: check, role: lint}
  - name: review-flow
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: build, role: official/implement}
      - {node: review, role: reviewer, rollback_to: build, max_rounds: 3}
goals:
  - name: nightly
    input_schema: {type: object, properties: {note: {type: string}}, additionalProperties: false}
    nodes:
      - {id: lint, workflow: lint-gate}
      - {id: review, workflow: review-flow, depends_on: [lint]}
";

fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock is after 1970");
    i64::try_from(since.as_millis()).expect("milliseconds since 1970 fit in i64")
}

fn desk_db(data: &Path) -> Connection {
    let db = Connection::open(data.join("desk.db")).expect("open desk.db");
    db.busy_timeout(Duration::from_secs(10)).expect("set busy_timeout");
    db.execute_batch("PRAGMA foreign_keys = OFF;").expect("foreign keys off");
    db
}

async fn desk(instance: &str) -> (DeskHandle, Scratch) {
    let root = temp_dir();
    let handle = start(config(root.path(), instance, &four_planes_toml(&[]))).await;
    (handle, root)
}

async fn get(addr: SocketAddr, path: &str) -> Value {
    let response = http_get(addr, path).await;
    assert_eq!(response.status, 200, "GET {path}: {}", response.body);
    response.json()
}

async fn refused(addr: SocketAddr, path: &str, status: u16, code: &str) {
    let response = http_get(addr, path).await;
    assert_eq!(response.status, status, "GET {path}: {}", response.body);
    assert_eq!(response.json()["code"], json!(code), "GET {path}: {}", response.body);
}

fn ids(page: &Value) -> Vec<Value> {
    page["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items in {page}"))
        .iter()
        .map(|item| item["id"].clone())
        .collect()
}

fn seqs(page: &Value) -> Vec<i64> {
    page["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items in {page}"))
        .iter()
        .map(|item| item["seq"].as_i64().expect("seq"))
        .collect()
}

fn keys(item: &Value) -> BTreeSet<&str> {
    item.as_object().unwrap_or_else(|| panic!("not an object: {item}")).keys().map(String::as_str).collect()
}

fn page_of(page: &Value) -> (Vec<Value>, Value) {
    (ids(page), page["has_more"].clone())
}

fn names(list: &[&str]) -> Vec<Value> {
    list.iter().map(|name| json!(name)).collect()
}

fn by_ref<'a>(list: &'a Value, reference: &str) -> &'a Value {
    list.as_array()
        .unwrap_or_else(|| panic!("not a list: {list}"))
        .iter()
        .find(|item| item["ref"] == json!(reference))
        .unwrap_or_else(|| panic!("no {reference} in {list}"))
}

fn seed_catalog(data: &Path) {
    let files: serde_json::Map<String, Value> = [
        ("main/.ail/main.yaml", MAIN_YAML),
        ("tools/.ail/plugin.yaml", PLUGIN_YAML),
        ("tools/.ail/prompts/reviewer.md", "Review the change."),
        ("tools/.ail/scripts/lint.sh", "exit 0"),
    ]
    .into_iter()
    .map(|(path, text)| (path.to_string(), json!(STANDARD.encode(text))))
    .collect();
    let content = json!({ "main_project": "main", "main_client": MAIN_CLIENT, "commits": {}, "files": files });
    let db = desk_db(data);
    db.execute(
        "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
         VALUES (?1, 'fp-workstation', 1, 'offline', 'linux', 'x86_64', '0.1.0', '[]', 1, 1)",
        [MAIN_CLIENT],
    )
    .expect("insert the main client");
    db.execute(
        "INSERT INTO config_snapshots (id, digest, content, received_at, status) VALUES (1, 'f2-snapshot', ?1, 1, 'active')",
        [content.to_string()],
    )
    .expect("insert the active configuration");
    Connection::open(data.join("cfg.db"))
        .expect("open cfg.db")
        .execute(
            "INSERT INTO harness_bindings (scope, key, harness, updated_at) VALUES ('tier', 'default', 'claude', 1)",
            [],
        )
        .expect("bind the default tier");
}

fn expected_harnesses() -> Vec<Value> {
    contract_yaml("harness/defs.yaml")["harnesses"]
        .as_mapping()
        .expect("defs.yaml maps harness names to definitions")
        .iter()
        .map(|(name, def)| {
            json!({
                "name": name.as_str().expect("harness name"),
                "default_mode": def.get("default_mode").and_then(|mode| mode.as_str()),
                "capacity": def.get("capacity").and_then(|capacity| capacity.as_u64()),
            })
        })
        .collect()
}

fn sorted_by_name(list: &Value) -> Vec<Value> {
    let mut items = list.as_array().unwrap_or_else(|| panic!("not a list: {list}")).clone();
    items.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    items
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_catalog_lists_playbook_inputs_template_chains_roles_and_harnesses() {
    let instance = "dev-f-2-catalog";
    let root = temp_dir();
    let toml = four_planes_toml(&[]);
    start(config(root.path(), instance, &toml)).await.shutdown().await.expect("shutdown");
    seed_catalog(&data_dir(root.path()));
    let handle = start(config(root.path(), instance, &toml)).await;

    let mut harnesses = expected_harnesses();
    harnesses.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    for plane in PLANES {
        let catalog = get(handle.addrs(plane)[0], "/api/catalog").await;
        assert_eq!(
            by_ref(&catalog["goals"], "tools/nightly"),
            &json!({
                "ref": "tools/nightly",
                "input_schema": {
                    "type": "object",
                    "properties": { "note": { "type": "string" } },
                    "additionalProperties": false
                },
                "nodes": [
                    { "id": "lint", "workflow": "tools/lint-gate", "depends_on": [] },
                    { "id": "review", "workflow": "tools/review-flow", "depends_on": ["lint"] }
                ]
            })
        );
        assert_eq!(
            by_ref(&catalog["workflows"], "tools/review-flow"),
            &json!({
                "ref": "tools/review-flow",
                "role_class": "worker",
                "graph": "execute",
                "closing_mode": "git_archive",
                "budget_exempt": false,
                "chain": [
                    { "node": "build", "role": "official/implement", "rollback_to": null, "max_rounds": null },
                    { "node": "review", "role": "tools/reviewer", "rollback_to": "build", "max_rounds": 3 }
                ]
            })
        );
        let gate = by_ref(&catalog["workflows"], "tools/lint-gate");
        assert_eq!((&gate["closing_mode"], &gate["budget_exempt"]), (&json!("none"), &json!(true)), "{gate}");

        let reviewer = by_ref(&catalog["roles"], "tools/reviewer");
        assert_eq!((&reviewer["executor"], &reviewer["tier"]), (&json!("llm"), &json!("strong")), "{reviewer}");
        assert_eq!(reviewer["permissions"], json!(["workspace_read"]), "{reviewer}");
        assert_eq!(reviewer["binding"]["harness"], json!("claude"), "{reviewer}");
        let lint = by_ref(&catalog["roles"], "tools/lint");
        assert_eq!((&lint["executor"], &lint["tier"]), (&json!("script"), &Value::Null), "{lint}");
        assert_eq!(lint["binding"]["harness"], json!("script-engine"), "{lint}");
        assert_eq!(by_ref(&catalog["roles"], "official/implement")["executor"], json!("llm"));

        assert_eq!(sorted_by_name(&catalog["harnesses"]), harnesses);
        assert_eq!((&catalog["main_project"], &catalog["main_client"]), (&json!("main"), &json!(MAIN_CLIENT)));
    }
    handle.shutdown().await.expect("shutdown");
}

struct SeededSession {
    id: &'static str,
    owner: &'static str,
    workflow: Option<&'static str>,
    node: Option<&'static str>,
    parent: Option<&'static str>,
    goal: Option<&'static str>,
    status: &'static str,
    queued_at: Option<i64>,
    task_state: Option<&'static str>,
    wake_at: Option<i64>,
    machine_set: &'static str,
    created_at: i64,
}

fn insert_session(db: &Connection, s: &SeededSession) {
    db.execute(
        "INSERT INTO sessions (id, owner, workflow_id, node_id, parent_session_id, goal_id, role, permissions, harness, \
         client, machine_set, interactive, cwd, status, queued_at, schedulable, process_alive, task_state, wake_at, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'tools/reviewer', '[]', 'claude', ?7, ?8, 1, '/home/user/work', ?9, ?10, ?11, 0, \
         ?12, ?13, ?14)",
        params![
            s.id,
            s.owner,
            s.workflow,
            s.node,
            s.parent,
            s.goal,
            MAIN_CLIENT,
            s.machine_set,
            s.status,
            s.queued_at,
            s.owner != "user",
            s.task_state,
            s.wake_at,
            s.created_at
        ],
    )
    .unwrap_or_else(|e| panic!("insert session {}: {e}", s.id));
}

fn seed_sessions(data: &Path, far: i64) {
    let plain = SeededSession {
        id: "",
        owner: "user",
        workflow: None,
        node: None,
        parent: None,
        goal: None,
        status: "ready",
        queued_at: None,
        task_state: None,
        wake_at: None,
        machine_set: "[]",
        created_at: 0,
    };
    let db = desk_db(data);
    for session in [
        SeededSession {
            id: "s_01",
            machine_set: r#"[{"name":"linux-builder","cwd":"/home/builder/src"}]"#,
            created_at: 1000,
            ..plain
        },
        SeededSession {
            id: "s_02",
            owner: "workflow",
            workflow: Some("w_a"),
            node: Some("implement"),
            goal: Some("g_a"),
            status: "queued",
            queued_at: Some(2500),
            task_state: Some("active"),
            created_at: 2000,
            ..plain
        },
        SeededSession {
            id: "s_03",
            owner: "workflow",
            workflow: Some("w_b"),
            node: Some("review"),
            goal: Some("g_a"),
            task_state: Some("waiting"),
            wake_at: Some(far),
            created_at: 3000,
            ..plain
        },
        SeededSession { id: "s_04", owner: "session", parent: Some("s_01"), created_at: 3000, ..plain },
        SeededSession { id: "s_05", owner: "server", status: "failed", created_at: 4000, ..plain },
    ] {
        insert_session(&db, &session);
    }
    db.execute(
        "INSERT INTO turns (id, session_id, seq, context_epoch, trigger, is_postmortem, started_at, ended_at, outcome, transcript_shard) \
         VALUES ('t_s_02-1', 's_02', 1, 0, 'user_message', 0, 2100, 2200, 'completed', \
         (SELECT id FROM shards WHERE log = 'transcripts' AND state = 'active' LIMIT 1))",
        [],
    )
    .expect("insert a completed turn");
    db.execute(
        "INSERT INTO turns (id, session_id, seq, context_epoch, trigger, is_postmortem, started_at, input) \
         VALUES ('t_s_02-2', 's_02', 2, 0, 'user_message', 0, 2300, ?1)",
        params![json!({
            "blocks": [{
                "kind": "user_message",
                "origin_kind": "human",
                "summary": "hello",
                "content": { "text": "hello" }
            }],
            "script": null,
            "handoff": false
        }).to_string()],
    )
    .expect("insert an open turn");
    for n in 1..=55_i64 {
        let kind = if n % 2 == 0 { "user_message" } else { "call_return" };
        db.execute(
            "INSERT INTO session_inbox (id, session_id, kind, origin_kind, body, interrupt, created_at) \
             VALUES (?1, 's_01', ?2, 'human', '{}', ?3, ?4)",
            params![n, kind, n == 55, 5000 + n],
        )
        .expect("insert an inbox entry");
    }
    for n in 1..=52_i64 {
        let ended = (n < 52).then_some(6000 + n);
        let state = if n < 52 { "returned" } else { "pending" };
        db.execute(
            "INSERT INTO sub_session_calls (id, parent_session_id, child_session_id, preset, state, created_at, ended_at) \
             VALUES (?1, 's_01', ?2, 'tools/helper', ?3, ?4, ?5)",
            params![format!("c_{n:02}"), format!("s_child_{n:02}"), state, 6000 + n, ended],
        )
        .expect("insert a sub-session call");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_sessions_list_newest_first_with_filters_before_and_has_more() {
    let (handle, root) = desk("dev-f-2-sessions").await;
    let far = now_ms() + 86_400_000;
    seed_sessions(&data_dir(root.path()), far);

    for plane in PLANES {
        let addr = handle.addrs(plane)[0];
        let all = get(addr, "/api/sessions").await;
        assert_eq!(page_of(&all), (names(&["s_05", "s_04", "s_03", "s_02", "s_01"]), json!(false)));
        let items = all["items"].as_array().expect("items");
        let oldest = &items[4];
        assert_eq!(
            oldest["machines"],
            json!([{ "name": MAIN_CLIENT, "cwd": "/home/user/work" }, { "name": BUILDER, "cwd": "/home/builder/src" }])
        );
        assert_eq!((&oldest["queued_at"], &oldest["wake_at"]), (&Value::Null, &Value::Null));
        assert_eq!((&items[3]["queued_at"], &items[3]["status"]), (&json!(2500), &json!("queued")));
        assert_eq!(items[2]["wake_at"], json!(far));
        assert_eq!(items[0]["machines"], json!([{ "name": MAIN_CLIENT, "cwd": "/home/user/work" }]));
        assert!(!keys(oldest).contains("inbox") && !keys(oldest).contains("sub_calls"), "{oldest}");

        assert_eq!(page_of(&get(addr, "/api/sessions?limit=2").await), (names(&["s_05", "s_04"]), json!(true)));
        assert_eq!(page_of(&get(addr, "/api/sessions?limit=2&before=s_04").await), (names(&["s_03", "s_02"]), json!(true)));
        assert_eq!(page_of(&get(addr, "/api/sessions?limit=2&before=s_02").await), (names(&["s_01"]), json!(false)));

        assert_eq!(ids(&get(addr, "/api/sessions?goal_id=g_a").await), names(&["s_03", "s_02"]));
        assert_eq!(ids(&get(addr, "/api/sessions?workflow_id=w_b").await), names(&["s_03"]));
        assert_eq!(ids(&get(addr, "/api/sessions?status=queued").await), names(&["s_02"]));
        assert_eq!(ids(&get(addr, "/api/sessions?owner=workflow&status=ready").await), names(&["s_03"]));
        assert_eq!(ids(&get(addr, "/api/sessions?owner=session").await), names(&["s_04"]));
        assert_eq!(page_of(&get(addr, "/api/sessions?goal_id=g_a&before=s_03").await), (names(&["s_02"]), json!(false)));
        assert_eq!(page_of(&get(addr, "/api/sessions?goal_id=g_none").await), (Vec::new(), json!(false)));

        refused(addr, "/api/sessions?status=sleeping", 400, "INVALID_ARGUMENT").await;
        refused(addr, "/api/sessions?before=s_none", 404, "NOT_FOUND").await;
        refused(addr, "/api/sessions?session_id=s_01", 400, "INVALID_ARGUMENT").await;
        refused(addr, "/api/sessions?limit=201", 400, "PAGE_LIMIT_EXCEEDED").await;
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_session_detail_carries_the_last_50_inbox_entries_and_sub_calls() {
    let (handle, root) = desk("dev-f-2-session-detail").await;
    seed_sessions(&data_dir(root.path()), now_ms() + 86_400_000);

    for plane in PLANES {
        let addr = handle.addrs(plane)[0];
        let detail = get(addr, "/api/sessions/s_01").await;
        assert_eq!((&detail["id"], &detail["turns"]), (&json!("s_01"), &json!([])), "{detail}");
        assert_eq!(detail["machines"][1], json!({ "name": BUILDER, "cwd": "/home/builder/src" }));

        let inbox = detail["inbox"].as_array().expect("inbox");
        let inbox_ids: Vec<i64> = inbox.iter().map(|entry| entry["id"].as_i64().expect("id")).collect();
        assert_eq!(inbox_ids, (6..=55).collect::<Vec<_>>(), "the newest 50, oldest first");
        assert_eq!(keys(&inbox[0]), BTreeSet::from(["id", "kind", "origin_kind", "body", "interrupt", "created_at"]));
        assert_eq!(
            inbox[49],
            json!({ "id": 55, "kind": "call_return", "origin_kind": "human", "body": {}, "interrupt": true, "created_at": 5055 })
        );
        assert_eq!(inbox[0]["interrupt"], json!(false));

        let running = get(addr, "/api/sessions/s_02").await;
        let running_turns = running["turns"].as_array().expect("turns");
        assert_eq!(running_turns.len(), 2, "{running}");
        assert_eq!(running_turns[0]["input_blocks"], json!([]));
        assert_eq!(
            running_turns[1]["input_blocks"],
            json!([{ "kind": "user_message", "origin_kind": "human", "summary": "hello", "content": { "text": "hello" } }])
        );

        let calls = detail["sub_calls"].as_array().expect("sub_calls");
        let call_ids: Vec<&str> = calls.iter().map(|call| call["id"].as_str().expect("id")).collect();
        let expected: Vec<String> = (3..=52).map(|n| format!("c_{n:02}")).collect();
        assert_eq!(call_ids, expected.iter().map(String::as_str).collect::<Vec<_>>(), "the newest 50, oldest first");
        assert_eq!(
            calls[49],
            json!({
                "id": "c_52",
                "child_session_id": "s_child_52",
                "preset": "tools/helper",
                "state": "pending",
                "created_at": 6052,
                "ended_at": null
            })
        );
        assert_eq!(calls[0]["ended_at"], json!(6003));

        let quiet = get(addr, "/api/sessions/s_05").await;
        assert_eq!((&quiet["inbox"], &quiet["sub_calls"]), (&json!([]), &json!([])), "{quiet}");
        refused(addr, "/api/sessions/s_none", 404, "NOT_FOUND").await;
    }
    handle.shutdown().await.expect("shutdown");
}

fn append_text_blocks(data: &Path, session: &str, blocks: &[(i64, usize)]) {
    let db = Connection::open(hot_transcripts(data)).expect("open the hot transcripts shard");
    for (seq, chars) in blocks {
        let content = json!(format!("{seq}").repeat(*chars)).to_string();
        let hash = ail_store::content_hash(content.as_bytes());
        db.execute(
            "INSERT OR IGNORE INTO blobs (hash, codec, size, data) VALUES (?1, 'raw', ?2, ?3)",
            params![hash, content.len() as i64, content.as_bytes()],
        )
        .expect("insert a blob");
        db.execute(
            "INSERT INTO chat_blocks (session_id, seq, turn_id, context_epoch, kind, origin_kind, summary, content_hash, at) \
             VALUES (?1, ?2, 't1', 0, 'assistant_message', NULL, ?3, ?4, ?2)",
            params![session, seq, format!("b{seq}"), hash],
        )
        .expect("insert a chat block");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_blocks_page_by_seq_cursor_from_the_tail_within_one_mebibyte() {
    let (handle, root) = desk("dev-f-2-blocks").await;
    let data = data_dir(root.path());
    for session in ["s_blocks", "s_big", "s_huge", "s_empty"] {
        seed_session(&data, session);
    }
    append_blocks(&data, "s_blocks", 1..=120);
    append_text_blocks(&data, "s_big", &[(1, 400_000), (2, 400_000), (3, 400_000), (4, 400_000)]);
    append_text_blocks(&data, "s_huge", &[(1, 1_200_000)]);
    let range = |from: i64, to: i64| (from..=to).collect::<Vec<_>>();

    for plane in PLANES {
        let addr = handle.addrs(plane)[0];
        let blocks = |query: &str| format!("/api/sessions/s_blocks/blocks{query}");
        let default = get(addr, &blocks("")).await;
        assert_eq!((seqs(&default), &default["has_more"]), (range(71, 120), &json!(true)), "no cursor is tail=true");
        assert_eq!(keys(&default), BTreeSet::from(["items", "has_more"]));
        assert_eq!(get(addr, &blocks("?tail=true")).await, default);
        let tail = get(addr, &blocks("?tail=true&limit=10")).await;
        assert_eq!((seqs(&tail), &tail["has_more"]), (range(111, 120), &json!(true)));
        let older = get(addr, &blocks("?before_seq=111&limit=10")).await;
        assert_eq!((seqs(&older), &older["has_more"]), (range(101, 110), &json!(true)));
        let oldest = get(addr, &blocks("?before_seq=11&limit=10")).await;
        assert_eq!((seqs(&oldest), &oldest["has_more"]), (range(1, 10), &json!(false)));
        let later = get(addr, &blocks("?after_seq=110&limit=5")).await;
        assert_eq!((seqs(&later), &later["has_more"]), (range(111, 115), &json!(true)));
        let last = get(addr, &blocks("?after_seq=115")).await;
        assert_eq!((seqs(&last), &last["has_more"]), (range(116, 120), &json!(false)));
        let whole = get(addr, &blocks("?after_seq=0&limit=200")).await;
        assert_eq!((seqs(&whole), &whole["has_more"]), (range(1, 120), &json!(false)));
        assert_eq!(whole["items"][0]["content"], json!("block 1 of s_blocks"));

        refused(addr, &blocks("?before_seq=5&after_seq=1"), 400, "INVALID_ARGUMENT").await;
        refused(addr, &blocks("?tail=true&after_seq=1"), 400, "INVALID_ARGUMENT").await;
        refused(addr, &blocks("?tail=true&before_seq=9"), 400, "INVALID_ARGUMENT").await;
        refused(addr, &blocks("?after=1"), 400, "INVALID_ARGUMENT").await;
        refused(addr, &blocks("?limit=201"), 400, "PAGE_LIMIT_EXCEEDED").await;
        refused(addr, "/api/sessions/s_none/blocks", 404, "NOT_FOUND").await;
        let empty = get(addr, "/api/sessions/s_empty/blocks").await;
        assert_eq!(empty, json!({ "items": [], "has_more": false }));

        let response = http_get(addr, "/api/sessions/s_big/blocks").await;
        assert!(response.body.len() <= PAGE_BYTES, "{} bytes", response.body.len());
        let big = response.json();
        assert_eq!((seqs(&big), &big["has_more"]), (vec![3, 4], &json!(true)), "the byte cap cuts the tail page");
        let rest = get(addr, "/api/sessions/s_big/blocks?before_seq=3").await;
        assert_eq!((seqs(&rest), &rest["has_more"]), (vec![1, 2], &json!(false)));
        let first = get(addr, "/api/sessions/s_big/blocks?after_seq=0").await;
        assert_eq!((seqs(&first), &first["has_more"]), (vec![1, 2], &json!(true)));
        let huge = get(addr, "/api/sessions/s_huge/blocks").await;
        assert_eq!((seqs(&huge), &huge["has_more"]), (vec![1], &json!(false)), "one block over the cap still comes back");
    }
    handle.shutdown().await.expect("shutdown");
}

fn seed_reports(data: &Path) {
    desk_db(data)
        .execute_batch(
            "INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, budget_exempt, \
               title, request, state, closing_state, created_at, finished_at)
             VALUES ('w_a', 'g_a', 'app', 'worker', 'execute', 'implement', 'official/implement', 'none', 1,
                     'Parser rewrite', 'rewrite the parser', 'done', 'done', 1, 2),
                    ('w_b', 'g_b', 'app', 'worker', 'execute', 'review', 'tools/review-flow', 'none', 1,
                     'Review pass', 'review the parser', 'done', 'done', 1, 2);
             INSERT INTO reports (id, workflow_id, session_id, kind, created_at)
             VALUES ('r_1', 'w_a', NULL, 'R', 1), ('r_2', 'w_a', NULL, 'P', 2),
                    ('r_3', 'w_b', NULL, 'R', 3), ('r_4', NULL, 's_chat', 'P', 4);
             INSERT INTO report_versions (report_id, version, kind, title, html_path, entry, state, answer, created_at, resolved_at)
             VALUES ('r_1', 1, 'R', 'Pick a format', 'reports/r_1-1', 'index.html', 'answered', 'CSV', 10, 11),
                    ('r_1', 2, 'R', 'Pick a name', 'reports/r_1-2', 'index.html', 'waiting', NULL, 12, NULL),
                    ('r_2', 1, 'P', 'Results', 'reports/r_2-1', 'index.html', NULL, NULL, 13, NULL),
                    ('r_3', 1, 'R', 'Ship it?', 'reports/r_3-1', 'index.html', 'skipped', NULL, 14, 15),
                    ('r_4', 1, 'P', 'Chat notes', 'reports/r_4-1', 'index.html', NULL, NULL, 16, NULL);",
        )
        .expect("seed workflows, reports and versions");
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_reports_list_compact_items_and_filters_by_host_kind_and_waiting() {
    let (handle, root) = desk("dev-f-2-reports").await;
    seed_reports(&data_dir(root.path()));

    for plane in PLANES {
        let addr = handle.addrs(plane)[0];
        let all = get(addr, "/api/reports").await;
        assert_eq!(page_of(&all), (names(&["r_1", "r_2", "r_3", "r_4"]), json!(false)));
        let order = seqs(&all);
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "ascending seq: {order:?}");
        let first = &all["items"][0];
        assert_eq!(
            keys(first),
            BTreeSet::from([
                "seq", "id", "kind", "workflow_id", "session_id", "goal_id", "name", "waiting", "version_count", "latest"
            ])
        );
        assert_eq!(
            (&first["kind"], &first["workflow_id"], &first["goal_id"], &first["name"]),
            (&json!("review"), &json!("w_a"), &json!("g_a"), &json!("Parser rewrite"))
        );
        assert_eq!((&first["waiting"], &first["version_count"]), (&json!(true), &json!(2)));
        assert_eq!((&first["latest"]["version"], &first["latest"]["title"]), (&json!(2), &json!("Pick a name")));
        let chat = &all["items"][3];
        assert_eq!(
            (&chat["session_id"], &chat["goal_id"], &chat["name"], &chat["waiting"]),
            (&json!("s_chat"), &Value::Null, &json!("s_chat"), &json!(false))
        );

        let listed = |query: &str| format!("/api/reports{query}");
        assert_eq!(ids(&get(addr, &listed("?workflow_id=w_a")).await), names(&["r_1", "r_2"]));
        assert_eq!(ids(&get(addr, &listed("?goal_id=g_b")).await), names(&["r_3"]));
        assert_eq!(ids(&get(addr, &listed("?session_id=s_chat")).await), names(&["r_4"]));
        assert_eq!(ids(&get(addr, &listed("?kind=review")).await), names(&["r_1", "r_3"]));
        assert_eq!(ids(&get(addr, &listed("?kind=presentation&workflow_id=w_a")).await), names(&["r_2"]));
        assert_eq!(ids(&get(addr, &listed("?waiting=true")).await), names(&["r_1"]));
        assert_eq!(ids(&get(addr, &listed("?waiting=false")).await), names(&["r_2", "r_3", "r_4"]));
        let newest = get(addr, &listed("?kind=review&limit=1")).await;
        assert_eq!(page_of(&newest), (names(&["r_3"]), json!(true)));
        let before = newest["items"][0]["seq"].as_i64().expect("seq");
        let older = get(addr, &listed(&format!("?kind=review&before_seq={before}"))).await;
        assert_eq!(page_of(&older), (names(&["r_1"]), json!(false)));

        refused(addr, &listed("?kind=draft"), 400, "INVALID_ARGUMENT").await;
        refused(addr, &listed("?waiting=yes"), 400, "INVALID_ARGUMENT").await;
        refused(addr, &listed("?state=waiting"), 400, "INVALID_ARGUMENT").await;

        let detail = get(addr, "/api/reports/r_1").await;
        assert_eq!((&detail["waiting"], &detail["version_count"]), (&json!(true), &json!(2)));
        let versions: Vec<&Value> = detail["versions"].as_array().expect("versions").iter().map(|v| &v["version"]).collect();
        assert_eq!(versions, [&json!(1), &json!(2)]);
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_clients_show_the_active_switch_and_switch_history_pages_by_before() {
    let (handle, root) = desk("dev-f-2-clients").await;
    desk_db(&data_dir(root.path()))
        .execute_batch(
            "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at)
             VALUES ('workstation', 'fp-workstation', 1, 'offline', 'windows', 'x86_64', '0.1.0', '[]', 1, 1),
                    ('linux-builder', 'fp-linux-builder', 0, 'switching', 'linux', 'x86_64', '0.1.0', '[]', 1, 1);
             INSERT INTO version_switches (id, client, from_version, to_version, artifact_sha256, phase, error, started_at, ended_at)
             VALUES (1, 'linux-builder', '0.0.8', '0.0.9', 'aa', 'done', NULL, 10, 20),
                    (2, 'linux-builder', '0.0.9', '0.1.0', 'bb', 'failed', 'handshake timed out', 30, 40),
                    (3, 'linux-builder', '0.1.0', '0.1.1', 'cc', 'draining', NULL, 50, NULL),
                    (4, 'workstation', '0.0.9', '0.1.0', 'dd', 'done', NULL, 60, 70);",
        )
        .expect("seed clients and version switches");

    for plane in PLANES {
        let addr = handle.addrs(plane)[0];
        let clients = get(addr, "/api/clients").await;
        let items = clients["items"].as_array().expect("items");
        let active: Vec<(&Value, &Value)> = items.iter().map(|item| (&item["name"], &item["active_switch"])).collect();
        assert_eq!(
            active,
            [
                (
                    &json!(BUILDER),
                    &json!({ "id": 3, "from_version": "0.1.0", "to_version": "0.1.1", "phase": "draining", "started_at": 50 })
                ),
                (&json!(MAIN_CLIENT), &Value::Null),
            ]
        );

        let history = |query: &str| format!("/api/clients/{BUILDER}/switches{query}");
        let newest = get(addr, &history("?limit=2")).await;
        assert_eq!(page_of(&newest), (vec![json!(3), json!(2)], json!(true)));
        assert_eq!(keys(&newest), BTreeSet::from(["items", "has_more"]));
        let older = get(addr, &history("?limit=2&before=2")).await;
        assert_eq!(page_of(&older), (vec![json!(1)], json!(false)));
        refused(addr, &history("?before_seq=2"), 400, "INVALID_ARGUMENT").await;
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_jobs_filter_by_session_id_state_and_active_with_has_more() {
    let (handle, root) = desk("dev-f-2-jobs").await;
    let data = data_dir(root.path());
    seed_session(&data, "s_a");
    seed_session(&data, "s_b");
    let now = now_ms();
    let db = desk_db(&data);
    for (n, (session, state)) in
        [("s_a", "exited"), ("s_a", "running"), ("s_b", "queued"), ("s_b", "killed"), ("s_a", "lost")].into_iter().enumerate()
    {
        let n = n as i64 + 1;
        let ended = matches!(state, "exited" | "killed" | "lost").then_some(now + n);
        let started = (state != "queued").then_some(now + n);
        db.execute(
            "INSERT INTO background_jobs (id, session_id, client, call_id, command, resource, state, exit_code, log_path, \
             created_at, started_at, ended_at) \
             VALUES (?1, ?2, 'c1', ?1, 'cargo test', NULL, ?3, ?4, 'job-logs/' || ?1 || '.log', ?5, ?6, ?7)",
            params![format!("j-{n}"), session, state, (state == "exited").then_some(0), now + n, started, ended],
        )
        .unwrap_or_else(|e| panic!("insert job j-{n}: {e}"));
    }
    drop(db);

    for plane in PLANES {
        let addr = handle.addrs(plane)[0];
        let jobs = |query: &str| format!("/api/jobs{query}");
        let all = get(addr, &jobs("")).await;
        assert_eq!(page_of(&all), (names(&["j-5", "j-4", "j-3", "j-2", "j-1"]), json!(false)));
        assert_eq!(page_of(&get(addr, &jobs("?limit=2")).await), (names(&["j-5", "j-4"]), json!(true)));
        assert_eq!(page_of(&get(addr, &jobs("?limit=2&before=j-4")).await), (names(&["j-3", "j-2"]), json!(true)));
        assert_eq!(page_of(&get(addr, &jobs("?limit=2&before=j-2")).await), (names(&["j-1"]), json!(false)));

        assert_eq!(ids(&get(addr, &jobs("?active=true")).await), names(&["j-3", "j-2"]));
        assert_eq!(ids(&get(addr, &jobs("?active=false")).await), names(&["j-5", "j-4", "j-1"]));
        assert_eq!(ids(&get(addr, &jobs("?state=killed")).await), names(&["j-4"]));
        assert_eq!(ids(&get(addr, &jobs("?session_id=s_a")).await), names(&["j-5", "j-2", "j-1"]));
        assert_eq!(ids(&get(addr, &jobs("?session_id=s_a&state=running")).await), names(&["j-2"]));
        assert_eq!(ids(&get(addr, &jobs("?session_id=s_b&active=true")).await), names(&["j-3"]));
        assert_eq!(page_of(&get(addr, &jobs("?active=true&limit=1")).await), (names(&["j-3"]), json!(true)));

        refused(addr, &jobs("?state=done"), 400, "INVALID_ARGUMENT").await;
        refused(addr, &jobs("?session=s_a"), 400, "INVALID_ARGUMENT").await;
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn f_2_events_answer_items_and_has_more_by_the_before_cursor() {
    let (handle, root) = desk("dev-f-2-events").await;
    desk_db(&data_dir(root.path()))
        .execute_batch(
            "INSERT INTO events (id, target_workflow_id, source, origin_kind, source_ref, kind, summary, bytes, state,
               drop_reason, created_at, resolved_at)
             VALUES (1, NULL, 'plugin', 'plugin', 'tools', 'notice', 'one', 3, 'dropped', 'seeded', 1, 2),
                    (2, 'w_a', 'plugin', 'plugin', 'tools', 'notice', 'two', 3, 'dropped', 'seeded', 3, 4),
                    (3, NULL, 'plugin', 'plugin', 'tools', 'notice', 'three', 5, 'dropped', 'seeded', 5, 6);",
        )
        .expect("seed events");

    for plane in PLANES {
        let addr = handle.addrs(plane)[0];
        let newest = get(addr, "/api/events?limit=2").await;
        assert_eq!(keys(&newest), BTreeSet::from(["items", "has_more"]));
        assert_eq!(page_of(&newest), (vec![json!(3), json!(2)], json!(true)));
        assert_eq!(page_of(&get(addr, "/api/events?limit=2&before=2").await), (vec![json!(1)], json!(false)));
        assert_eq!(page_of(&get(addr, "/api/events?target=router").await), (vec![json!(3), json!(1)], json!(false)));
        assert_eq!(ids(&get(addr, "/api/events?target=w_a&state=dropped").await), vec![json!(2)]);
        assert_eq!(page_of(&get(addr, "/api/events?state=pending").await), (Vec::new(), json!(false)));
    }
    handle.shutdown().await.expect("shutdown");
}
