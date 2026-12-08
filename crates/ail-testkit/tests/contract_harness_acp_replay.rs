use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ail_harness::{
    AcpAdapter, AdapterKind, HarnessAdapter, HarnessDef, HarnessError, InputBlock, McpLaunch, OpenSessionRequest,
    OsProcessTree, SessionConfig, TurnEvent, TurnEvents, TurnInput, TurnOutcome,
};
use ail_testkit::temp_dir;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::sleep;

const MOCK: &str = env!("CARGO_BIN_EXE_mock-acp-agent");
const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/acp");
const INSTANCE: &str = "dev-contract-harness-acp-replay";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    id: String,
    first_cost: Value,
    model: Option<String>,
    thought_level: Option<String>,
    first_reply: String,
    cancel_reply: String,
    resumed_reply: String,
    tools: usize,
    stops: Vec<String>,
}

#[derive(Deserialize)]
struct Cursor {
    next: usize,
    processes: u32,
    mismatch: Option<String>,
}

fn input(text: &str) -> TurnInput {
    TurnInput {
        turn_id: "turn".to_string(),
        human: true,
        blocks: vec![InputBlock::Text {
            text: text.to_string(),
        }],
        script_input: None,
    }
}

fn ignore() -> TurnEvents {
    Box::new(|_: TurnEvent| {})
}

fn frames(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .lines()
        .map(|line| serde_json::from_str(line).expect("a recorded frame is JSON"))
        .collect()
}

fn prompts(frames: &[Value]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| frame["direction"] == "outbound" && frame["message"]["method"] == "session/prompt")
        .map(|frame| {
            frame
                .pointer("/message/params/prompt/0/text")
                .and_then(Value::as_str)
                .expect("a recorded prompt has text")
                .to_string()
        })
        .collect()
}

fn cursor(state: &Path) -> Cursor {
    serde_json::from_slice(&fs::read(state).expect("the mock wrote its replay state")).expect("replay state JSON")
}

fn replay_def(id: &str, recording: &Path, state: &Path) -> HarnessDef {
    let official = ail_config::Official::embedded().expect("embedded official");
    let def = official
        .harness(id)
        .unwrap_or_else(|| panic!("official has no Harness definition {id}"));
    let Value::Object(mut spec) = serde_json::to_value(def).expect("encode the definition") else {
        panic!("a definition encodes to an object");
    };
    spec.remove("prep");
    spec.insert("program".to_string(), json!(MOCK));
    spec.insert(
        "args".to_string(),
        json!(["replay", recording.display().to_string(), state.display().to_string()]),
    );
    HarnessDef {
        kind: AdapterKind::Acp,
        name: id.to_string(),
        spec,
    }
}

fn cost_microusd(first_cost: &Value) -> Option<u64> {
    match first_cost {
        Value::Null => None,
        cost => {
            assert_eq!(cost["currency"], "USD", "first_cost currency");
            let amount = cost["amount"].as_f64().expect("first_cost.amount");
            Some((amount * 1_000_000.0).round() as u64)
        }
    }
}

fn check_turn(outcome: &TurnOutcome, stop: &str, reply: &str, what: &str) {
    assert_eq!(
        serde_json::to_value(outcome.stop_reason).unwrap(),
        json!(stop),
        "{what}: stop reason"
    );
    assert_eq!(outcome.raw, reply, "{what}: reply");
}

async fn replay(expected: &Expected) {
    let dir = temp_dir();
    let root = dir.path();
    let recording: PathBuf = Path::new(DATA).join(format!("{}.jsonl", expected.id));
    let state = root.join("replay.json");
    let draft = root.join("draft");
    fs::create_dir_all(&draft).unwrap();
    let recorded = frames(&recording);
    let prompt = prompts(&recorded);
    assert_eq!(prompt.len(), 3, "a recording has three prompts");

    let adapter = AcpAdapter::new(
        &replay_def(&expected.id, &recording, &state),
        Arc::new(OsProcessTree::new()),
        INSTANCE,
    )
    .expect("the official definition parses");
    let request = |resume: Option<String>| OpenSessionRequest {
        session_id: format!("s-replay-{}", expected.id),
        cwd: draft.clone(),
        draft_dir: draft.clone(),
        config: SessionConfig {
            mode: None,
            model: expected.model.clone(),
            thinking: expected.thought_level.clone(),
        },
        resume,
        mcp: McpLaunch {
            program: root.join("bin").join(format!("ail{}", std::env::consts::EXE_SUFFIX)),
            env: BTreeMap::from([
                ("AIL_MCP_ENDPOINT".to_string(), "127.0.0.1:9".to_string()),
                ("AIL_SESSION_AUTH".to_string(), "replay-session-auth".to_string()),
            ]),
        },
    };
    let mismatch = || cursor(&state).mismatch;

    let session = match adapter.open_session(request(None)).await {
        Ok(session) => session,
        Err(e) => panic!("open: {e:?}; mismatch: {:?}", mismatch()),
    };
    let first = session
        .run_turn(input(&prompt[0]), ignore())
        .await
        .unwrap_or_else(|e| panic!("first turn: {e:?}; mismatch: {:?}", mismatch()));
    check_turn(&first, &expected.stops[0], &expected.first_reply, "first turn");
    assert_eq!(
        first.usage.as_ref().and_then(|usage| usage.cost_microusd),
        cost_microusd(&expected.first_cost),
        "first turn cost"
    );
    assert_eq!(first.tool_spans.len(), expected.tools, "first turn tool calls");

    let (cancelled, cancel) = tokio::join!(session.run_turn(input(&prompt[1]), ignore()), async {
        sleep(Duration::from_millis(300)).await;
        session.cancel_turn().await
    });
    cancel.expect("cancel_turn");
    let cancelled = cancelled.unwrap_or_else(|e| panic!("cancelled turn: {e:?}; mismatch: {:?}", mismatch()));
    check_turn(&cancelled, &expected.stops[1], &expected.cancel_reply, "cancelled turn");

    let external = session.external_session_id().to_string();
    session.close().await.expect("close before the cold resume");
    let resumed = adapter
        .open_session(request(Some(external)))
        .await
        .unwrap_or_else(|e| panic!("cold resume: {e:?}; mismatch: {:?}", mismatch()));
    let third = resumed
        .run_turn(input(&prompt[2]), ignore())
        .await
        .unwrap_or_else(|e| panic!("resumed turn: {e:?}; mismatch: {:?}", mismatch()));
    check_turn(&third, &expected.stops[2], &expected.resumed_reply, "resumed turn");
    match resumed.close().await {
        Ok(_) | Err(HarnessError::SessionClosed) => {}
        Err(e) => panic!("close after the cold resume: {e:?}"),
    }
    assert!(!resumed.process_alive());

    let end = cursor(&state);
    assert_eq!(end.mismatch, None);
    assert_eq!(end.next, recorded.len(), "every recorded frame was replayed");
    assert_eq!(end.processes, 2, "one cold start");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_harness_acp_replay_recordings() {
    let expectations: Vec<Expected> =
        serde_json::from_str(&fs::read_to_string(Path::new(DATA).join("expectations.json")).unwrap())
            .expect("expectations.json");
    assert!(!expectations.is_empty());
    for expected in &expectations {
        eprintln!("replaying {}", expected.id);
        replay(expected).await;
    }
}
