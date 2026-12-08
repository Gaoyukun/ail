mod support;

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
";
const PROMPT: (&str, &str) = (".ail/prompts/helper.md", "Help the session that called you.");
const LIMIT: &str = "You've hit your usage limit · resets 5pm";
const FIRST_WAIT_MS: i64 = 10 * 60_000;

struct Adapters(FakeHarness, BuiltinAdapters);

impl AdapterSelect for Adapters {
    fn select(&self, def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
        match def.kind {
            AdapterKind::Acp => Ok(Arc::new(self.0.clone())),
            AdapterKind::Script => self.1.select(def),
        }
    }
}

fn reply(text: &str) -> FakeTurn {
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
            report: None,
            prompt_resumes: 0,
        },
    )
}

fn texts(blocks: &[InputBlock]) -> Vec<&str> {
    blocks
        .iter()
        .filter_map(|block| match block {
            InputBlock::Text { text } => Some(text.as_str()),
            InputBlock::Image { .. } => None,
        })
        .collect()
}

fn now_ms() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock is after 1970");
    i64::try_from(elapsed.as_millis()).expect("milliseconds fit in i64")
}

async fn shim(fake: &FakeHarness, session: &str) -> Shim {
    let deadline = Instant::now() + WAIT;
    let opened = loop {
        if let Some(opened) = fake.opened().into_iter().find(|request| request.session_id == session) {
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

fn call_state(world: &World, call_id: &str) -> String {
    world
        .desk_db()
        .query_row("SELECT state FROM sub_session_calls WHERE id = ?1", [call_id], |row| row.get(0))
        .unwrap_or_else(|e| panic!("read call {call_id}: {e}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_quota_the_session_detail_shows_the_backoff_and_a_retry_runs_at_once() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e08-4-quota";
    let fake = FakeHarness::new("claude", true);
    let adapters = fake.clone();
    let owned = instance.to_string();
    let world = World::open_with(root.path(), instance, &[CLIENT], move |config| {
        config.adapters = Arc::new(Adapters(adapters.clone(), BuiltinAdapters::new(&owned)));
    })
    .await;
    world.configure_files(CLIENT, CLIENT, PLUGIN, "", &[PROMPT]).await;
    let parent = world.chat(CLIENT, &["workspace_read", "assistant_call"]).await;
    let mut caller = shim(&fake, &parent).await;

    fake.push_turn(reply(&format!("Working on it.\n{LIMIT}")));
    let before = now_ms();
    let called = block_in_place(|| caller.call("assistant_call", json!({ "preset": "tools/helper", "request": "build m1", "paths": ["src/lib.rs"] })));
    assert_eq!(called["isError"], json!(false), "{called}");
    let ids: Value = serde_json::from_str(text(&called)).unwrap_or_else(|e| panic!("not JSON ({e}): {called}"));
    let child = ids["session_id"].as_str().unwrap_or_else(|| panic!("no session_id in {ids}")).to_string();
    let call_id = ids["call_id"].as_str().unwrap_or_else(|| panic!("no call_id in {ids}")).to_string();
    let backed = world
        .wait_get(&format!("/api/sessions/{child}"), "the helper backs off", |status, body| {
            status == 200 && body["status"] == json!("failed")
        })
        .await;
    let after = now_ms();
    assert_eq!(backed["error"], json!(format!("QUOTA_EXHAUSTED: {LIMIT}")), "{backed}");
    assert_eq!(backed["quota"]["retries"], json!(1), "{backed}");
    let retry_at = backed["quota"]["retry_at"].as_i64().unwrap_or_else(|| panic!("no retry_at in {backed}"));
    assert!(
        (before + FIRST_WAIT_MS..=after + FIRST_WAIT_MS).contains(&retry_at),
        "the first wait is 10 minutes: {retry_at} not in {before}..{after} + {FIRST_WAIT_MS}"
    );
    let (status, listed) = world.get("/api/sessions").await;
    assert_eq!(status, 200, "{listed}");
    let item = listed["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == json!(child)))
        .unwrap_or_else(|| panic!("{child} is not listed: {listed}"));
    assert_eq!(item["quota"], backed["quota"], "the list item has the same shape");
    assert_eq!(call_state(&world, &call_id), "pending", "the call waits out the backoff");

    fake.push_turn(reply("m1 is built"));
    fake.push_turn(reply("noted"));
    let (status, retried) = world.post(&format!("/api/sessions/{child}/retry"), json!({})).await;
    assert_eq!(status, 200, "{retried}");
    let done = world
        .wait_get(&format!("/api/sessions/{child}"), "the retried turn completes", |status, body| {
            status == 200
                && body["status"] == json!("ready")
                && body["turns"].as_array().is_some_and(|turns| turns.len() == 2 && turns[1]["outcome"] == json!("completed"))
        })
        .await;
    assert_eq!((&done["quota"], &done["error"]), (&Value::Null, &Value::Null), "{done}");
    assert_eq!(done["turns"][1]["trigger"], json!("resume"), "{done}");
    world
        .wait_get(&format!("/api/sessions/{parent}"), "the parent hears back", |status, body| {
            status == 200 && body["turns"].as_array().is_some_and(|turns| turns.iter().any(|t| t["trigger"] == json!("call_return")))
        })
        .await;
    assert_eq!(call_state(&world, &call_id), "returned");

    let inputs = fake.inputs();
    let [asked, resent, ..] = inputs.as_slice() else {
        panic!("the helper ran twice: {}", inputs.len());
    };
    let resent = texts(&resent.blocks);
    let request: Vec<&str> = texts(&asked.blocks).into_iter().filter(|text| text.contains("build m1")).collect();
    assert!(!request.is_empty(), "the first turn carries the request: {:?}", asked.blocks);
    for text in request {
        assert!(resent.contains(&text), "the retry sends {text} again: {resent:?}");
    }
    assert!(resent.iter().any(|text| text.contains("QUOTA_EXHAUSTED")), "the retry says why: {resent:?}");

    let backoff = logs
        .named(instance, "session.state")
        .into_iter()
        .find(|record| {
            record.get("session_id") == Some(&json!(child))
                && record.get("field") == Some(&json!("status"))
                && record.get("trigger") == Some(&json!("quota_exhausted"))
        })
        .unwrap_or_else(|| panic!("{child} logs the backoff"));
    assert_event_contract(&backoff, "session.state");
    world.close().await;
}
