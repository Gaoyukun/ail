mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_daemon::{AdapterSelect, BuiltinAdapters};
use ail_harness::{AdapterKind, HarnessAdapter, HarnessDef, HarnessError, InputBlock, TurnEventKind, TurnOutcome};
use ail_proto::fam::session::{ChatBlock, ChatBlockKind, StopReason};
use ail_testkit::{FakeHarness, FakeTurn, assert_event_contract, capture, temp_dir};
use serde_json::{Value, json};
use tokio::task::block_in_place;

use support::WAIT;
use support::mcp::{Shim, text};
use support::world::World;

const CLIENT: &str = "c1";
const PLUGIN: &str = "version: 1
roles:
  - {name: helper, prompt: prompts/helper.md, permissions: [workspace_read]}
  - {name: reviewer, prompt: prompts/helper.md, permissions: [workspace_read, report_review]}
  - {name: writer, prompt: prompts/helper.md, permissions: [workspace_write]}
";
const PROMPT: (&str, &str) = (".ail/prompts/helper.md", "Help the session that called you.");
const REQUEST: &str = "check src";
const PATH: &str = "src/lib.rs";

struct Adapters(FakeHarness, BuiltinAdapters);

impl AdapterSelect for Adapters {
    fn select(&self, def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
        match def.kind {
            AdapterKind::Acp => Ok(Arc::new(self.0.clone())),
            AdapterKind::Script => self.1.select(def),
        }
    }
}

struct Stage {
    world: World,
    fake: FakeHarness,
}

fn reply(text: &str, report: Option<Value>) -> FakeTurn {
    FakeTurn::outcome(
        vec![TurnEventKind::TextDelta { text: text.to_string() }],
        TurnOutcome {
            stop_reason: StopReason::EndTurn,
            blocks: vec![ChatBlock {
                kind: ChatBlockKind::AssistantMessage,
                summary: text.to_string(),
                content: json!({ "text": text }),
            }],
            raw: text.to_string(),
            usage: None,
            context: None,
            tool_spans: Vec::new(),
            report,
            prompt_resumes: 0,
        },
    )
}

fn texts(blocks: &[InputBlock]) -> String {
    blocks
        .iter()
        .map(|block| match block {
            InputBlock::Text { text } => text.as_str(),
            InputBlock::Image { .. } => "",
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("a tool name").to_string())
        .collect()
}

fn call(shim: &mut Shim, preset: &str) -> Value {
    block_in_place(|| {
        shim.call(
            "assistant_call",
            json!({ "preset": preset, "request": REQUEST, "paths": [PATH] }),
        )
    })
}

fn called(shim: &mut Shim, preset: &str) -> (String, String) {
    let result = call(shim, preset);
    assert_eq!(result["isError"], json!(false), "{result}");
    let shown = text(&result);
    assert!(shown.len() <= 1024, "assistant_call answers within 1 KiB: {shown}");
    let ids: Value = serde_json::from_str(shown).unwrap_or_else(|e| panic!("not JSON ({e}): {shown}"));
    let id = |key: &str| ids[key].as_str().unwrap_or_else(|| panic!("no {key} in {ids}")).to_string();
    (id("session_id"), id("call_id"))
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        let fake = FakeHarness::new("claude", true);
        let adapters = fake.clone();
        let owned = instance.to_string();
        let world = World::open_with(root, instance, &[CLIENT], move |config| {
            config.adapters = Arc::new(Adapters(adapters.clone(), BuiltinAdapters::new(&owned)));
        })
        .await;
        world.configure_files(CLIENT, CLIENT, PLUGIN, "", &[PROMPT]).await;
        Stage { world, fake }
    }

    async fn shim(&self, session: &str) -> Shim {
        let deadline = Instant::now() + WAIT;
        let opened = loop {
            if let Some(opened) = self.fake.opened().into_iter().find(|request| request.session_id == session) {
                break opened;
            }
            assert!(Instant::now() < deadline, "session {session} never reached the harness");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let endpoint = opened.mcp.env["AIL_MCP_ENDPOINT"]
            .parse()
            .unwrap_or_else(|e| panic!("{session}: AIL_MCP_ENDPOINT is no address: {e}"));
        let token = opened.mcp.env["AIL_SESSION_AUTH"].clone();
        block_in_place(|| Shim::start(endpoint, &token))
    }

    async fn settled(&self, session: &str, turns: usize, status: &str) -> Value {
        self.world
            .wait_get(
                &format!("/api/sessions/{session}"),
                &format!("{session} ends turn {turns} {status}"),
                |code, body| {
                    code == 200
                        && body["status"] == json!(status)
                        && body["turns"].as_array().is_some_and(|all| {
                            all.len() == turns && all.iter().all(|turn| !turn["outcome"].is_null())
                        })
                },
            )
            .await
    }

    async fn inputs(&self, count: usize) {
        let deadline = Instant::now() + WAIT;
        while self.fake.inputs().len() < count {
            assert!(Instant::now() < deadline, "the fake harness never got turn {count}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let (status, answer) = self.world.post(path, body).await;
        assert_eq!(status, 200, "POST {path}: {answer}");
        answer
    }

    fn call_row(&self, call_id: &str) -> (String, Option<String>, String, String) {
        self.world
            .desk_db()
            .query_row(
                "SELECT state, result, parent_session_id, preset FROM sub_session_calls WHERE id = ?1",
                [call_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap_or_else(|e| panic!("read call {call_id}: {e}"))
    }

    fn queued(&self, session: &str) -> i64 {
        self.world
            .desk_db()
            .query_row("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", [session], |row| row.get(0))
            .expect("count the inbox")
    }
}

fn returned(blocks: &[Value]) -> Vec<Value> {
    blocks
        .iter()
        .filter(|block| block["kind"] == json!("system_info") && block["origin_kind"] == json!("engine"))
        .map(|block| block["content"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_3_a_call_returns_after_its_wake_hands_back_fails_and_stays_quiet_afterwards() {
    let logs = capture();
    let instance = "dev-e08-3-subcall";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    let parent = stage.world.chat(CLIENT, &["workspace_read", "assistant_call"]).await;
    let mut caller = stage.shim(&parent).await;
    assert!(names(&block_in_place(|| caller.tools())).contains(&"assistant_call".to_string()));

    let waiting = json!({ "state": "progress", "summary": "waiting on the build", "wake_after_s": 1 });
    stage.fake.push_turn(reply("started the build", Some(waiting)));
    stage.fake.push_turn(reply("the build is green", None));
    stage.fake.push_turn(reply("noted", None));
    let (first, first_call) = called(&mut caller, "tools/helper");
    let parent_view = stage.settled(&parent, 1, "ready").await;
    assert_eq!(parent_view["turns"][0]["trigger"], json!("call_return"), "{parent_view}");
    let child = stage.settled(&first, 2, "ready").await;
    assert_eq!(
        [&child["owner"], &child["parent_session_id"], &child["role"], &child["permissions"]],
        [&json!("session"), &json!(parent), &json!("tools/helper"), &json!(["workspace_read"])]
    );
    let triggers: Vec<&Value> = child["turns"].as_array().expect("turns").iter().map(|turn| &turn["trigger"]).collect();
    assert_eq!(triggers, [&json!("instruction"), &json!("wake")], "the call waits for the child's own wake");
    assert_eq!(
        stage.call_row(&first_call),
        ("returned".to_string(), Some("the build is green".to_string()), parent.clone(), "tools/helper".to_string())
    );
    let inputs = stage.fake.inputs();
    assert_eq!(inputs.len(), 3);
    let request = texts(&inputs[0].blocks);
    assert!(request.contains(REQUEST) && request.contains(PATH), "the first turn carries the request: {request}");
    assert!(texts(&inputs[2].blocks).contains("the build is green"), "{:?}", inputs[2]);
    let back = returned(&stage.world.blocks(&parent).await);
    assert_eq!(
        back,
        [json!({
            "call_id": first_call,
            "session_id": first,
            "preset": "tools/helper",
            "state": "returned",
            "summary": "the build is green",
            "text": "the build is green",
        })]
    );

    stage.fake.push_turn(FakeTurn::until_cancelled(Vec::new()));
    let (second, second_call) = called(&mut caller, "tools/helper");
    stage.inputs(4).await;
    stage.post(&format!("/api/sessions/{second}/cancel"), json!({})).await;
    let held = stage.settled(&second, 1, "ready").await;
    assert_eq!((&held["schedulable"], &held["turns"][0]["outcome"]), (&json!(false), &json!("cancelled")));
    stage.fake.push_turn(reply("fixed it by hand", None));
    stage
        .post(&format!("/api/sessions/{second}/messages"), json!({ "text": "try the other branch" }))
        .await;
    stage.settled(&second, 2, "ready").await;
    assert_eq!(stage.call_row(&second_call).0, "pending", "a held child does not return");
    stage.fake.push_turn(reply("thanks", None));
    stage.post(&format!("/api/sessions/{second}/handback"), json!({})).await;
    stage.settled(&parent, 2, "ready").await;
    let (state, result, _, _) = stage.call_row(&second_call);
    assert_eq!((state.as_str(), result.as_deref()), ("returned", Some("fixed it by hand")));

    stage.fake.push_turn(FakeTurn::fails(
        Vec::new(),
        HarnessError::TurnFailed {
            reason: "crashed".to_string(),
            exit_code: Some(3),
            signal: None,
            output_tail: "the helper fell over".to_string(),
        },
    ));
    stage.fake.push_turn(reply("sorry to hear", None));
    let (third, third_call) = called(&mut caller, "tools/helper");
    stage.settled(&parent, 3, "ready").await;
    let failed = stage.settled(&third, 1, "failed").await;
    let error = failed["error"].as_str().expect("the failed child keeps its error").to_string();
    let (state, result, _, _) = stage.call_row(&third_call);
    assert_eq!((state.as_str(), result.as_deref()), ("failed", Some(error.as_str())));
    let back = returned(&stage.world.blocks(&parent).await);
    assert_eq!((&back[2]["state"], &back[2]["text"]), (&json!("failed"), &json!(error)), "{back:?}");

    let before = stage.fake.inputs().len();
    stage.fake.push_turn(reply("it was the cache", None));
    stage
        .post(&format!("/api/sessions/{first}/messages"), json!({ "text": "what made the build wait?" }))
        .await;
    stage.settled(&first, 3, "ready").await;
    assert_eq!(stage.fake.inputs().len(), before + 1, "only the child ran");
    stage.settled(&parent, 3, "ready").await;
    assert_eq!(stage.queued(&parent), 0, "a postmortem chat does not wake the parent");
    assert_eq!(stage.call_row(&first_call).1.as_deref(), Some("the build is green"));

    drop(caller);
    stage.world.close().await;
    let records = logs.named(instance, "session.subcall");
    for record in &records {
        assert_event_contract(record, "session.subcall");
    }
    let moves: Vec<(&Value, &Value, &Value, &Value)> = records
        .iter()
        .map(|record| (&record["call_id"], &record["parent_session_id"], &record["from"], &record["to"]))
        .collect();
    let (pending, caller_id) = (json!("pending"), json!(parent));
    assert_eq!(
        moves,
        [
            (&json!(first_call), &caller_id, &pending, &json!("returned")),
            (&json!(second_call), &caller_id, &pending, &json!("returned")),
            (&json!(third_call), &caller_id, &pending, &json!("failed")),
        ]
    );
    let created = logs.named(instance, "session.created");
    let children: Vec<&Value> = created
        .iter()
        .filter(|record| record["owner"] == json!("session"))
        .map(|record| &record["session_id"])
        .collect();
    assert_eq!(children, [&json!(first), &json!(second), &json!(third)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_3_sub_sessions_cannot_call_or_review_and_presets_cannot_overreach() {
    let logs = capture();
    let instance = "dev-e08-3-bounds";
    let root = temp_dir();
    let stage = Stage::open(root.path(), instance).await;
    let parent = stage
        .world
        .chat(CLIENT, &["workspace_read", "assistant_call", "report_review"])
        .await;
    let mut caller = stage.shim(&parent).await;

    for preset in ["tools/reviewer", "tools/writer"] {
        let result = call(&mut caller, preset);
        assert_eq!(result["isError"], json!(true), "{preset}: {result}");
        assert!(text(&result).starts_with("PERMISSION_FORBIDDEN"), "{preset}: {result}");
    }
    assert_eq!(stage.fake.opened().len(), 1, "a refused call opens nothing");
    let (status, listed) = stage.world.get("/api/sessions").await;
    assert_eq!((status, listed["items"].as_array().map(Vec::len)), (200, Some(1)), "{listed}");

    stage.fake.push_turn(reply("looked", None));
    stage.fake.push_turn(reply("ok", None));
    let (child, child_call) = called(&mut caller, "tools/helper");
    stage.settled(&parent, 1, "ready").await;
    assert_eq!(stage.call_row(&child_call).0, "returned");
    let mut inner = stage.shim(&child).await;
    let tools = names(&block_in_place(|| inner.tools()));
    for tool in ["assistant_call", "report_review"] {
        assert!(!tools.contains(&tool.to_string()), "a sub-session lists no {tool}: {tools:?}");
        let result = block_in_place(|| inner.call(tool, json!({ "preset": "tools/helper", "request": "again" })));
        assert_eq!(result["isError"], json!(true), "{tool}: {result}");
        assert!(text(&result).starts_with("AUTHZ_DENIED"), "{tool}: {result}");
    }
    assert_eq!(stage.fake.opened().len(), 2, "the sub-session started nothing");

    drop(inner);
    drop(caller);
    stage.world.close().await;
    let rejected = logs.named(instance, "session.rejected");
    for record in &rejected {
        assert_event_contract(record, "session.rejected");
    }
    let seen: Vec<(&Value, &Value, &Value)> = rejected
        .iter()
        .map(|record| (&record["owner"], &record["code"], &record["permission"]))
        .collect();
    let (owner, code) = (json!("session"), json!("PERMISSION_FORBIDDEN"));
    assert_eq!(
        seen,
        [
            (&owner, &code, &json!("\"report_review\"")),
            (&owner, &code, &json!("\"workspace_write\"")),
        ]
    );
}
