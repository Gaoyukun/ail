use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ail_harness::{
    AdapterKind, CLOSE_FAILED, HarnessAdapter, HarnessDef, HarnessError, InputBlock, McpLaunch,
    NON_INTERACTIVE_SESSION, OpenSessionRequest, OsProcessTree, ProcessTree, SCRIPT_ENGINE,
    SessionConfig, TreeCommand, TreeHandle, TreeProcess, TurnInput, TurnOutcome, ScriptEngine,
};
use ail_proto::fam::session::StopReason;
use ail_testkit::{
    FaultProcessTree, GRANDCHILD_MARKER, contract_yaml, free_loopback_port, process_alive,
    script_fixture, temp_dir,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

const GRANDCHILD_WAIT: Duration = Duration::from_secs(10);

struct Counting {
    inner: Arc<dyn ProcessTree>,
    spawned: AtomicUsize,
    trees: Mutex<Vec<Arc<dyn TreeHandle>>>,
}

impl ProcessTree for Counting {
    fn spawn(&self, command: &TreeCommand) -> io::Result<TreeProcess> {
        self.spawned.fetch_add(1, Ordering::SeqCst);
        let process = self.inner.spawn(command)?;
        self.trees
            .lock()
            .expect("trees mutex")
            .push(process.tree.clone());
        Ok(process)
    }
}

fn json_of(yaml: &serde_yaml::Value) -> Value {
    serde_json::to_value(yaml).expect("contract values convert to JSON")
}

fn default_input(id: &str, workdir: &Path) -> Value {
    json!({
        "goal_id": "g_contract",
        "workflow_id": "w_contract",
        "node_id": id,
        "turn_seq": 1,
        "round": 1,
        "workdir": workdir,
        "inputs": {},
        "prev_report": null,
        "trigger_message": "run",
    })
}

async fn serve_once(status: u16, body: String) -> (String, oneshot::Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a test server");
    let address = listener.local_addr().expect("server address");
    let (sent, received) = oneshot::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept the script's request");
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        let (head_end, length) = loop {
            let n = stream.read(&mut chunk).await.expect("read the request");
            assert!(n > 0, "the request ended before its headers");
            request.extend_from_slice(&chunk[..n]);
            if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&request[..at]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map(|value| value.trim().parse::<usize>().expect("content-length"))
                    .unwrap_or(0);
                break (at + 4, length);
            }
        };
        while request.len() < head_end + length {
            let n = stream.read(&mut chunk).await.expect("read the request body");
            assert!(n > 0, "the request ended before its body");
            request.extend_from_slice(&chunk[..n]);
        }
        let response = format!(
            "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write the response");
        stream.shutdown().await.expect("close the response");
        sent.send(request[head_end..head_end + length].to_vec())
            .expect("the test waits for the request body");
    });
    (format!("http://{address}/report"), received)
}

fn grandchild_in(id: &str, text: &str) -> u32 {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("grandchild "))
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("{id}: no grandchild pid in {text:?}"))
}

async fn grandchild_announced(cwd: &Path, id: &str) {
    let marker = cwd.join(GRANDCHILD_MARKER);
    let deadline = Instant::now() + GRANDCHILD_WAIT;
    while !marker.exists() {
        assert!(
            Instant::now() < deadline,
            "{id}: the fixture announced no grandchild in {GRANDCHILD_WAIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn check_report(id: &str, report: &Value, expected: &serde_yaml::Value) {
    let report = report
        .as_object()
        .unwrap_or_else(|| panic!("{id}: report {report} is not an object"));
    let expected = expected
        .as_mapping()
        .unwrap_or_else(|| panic!("{id}: expect.report is not a mapping"));
    let mut keys: Vec<String> = Vec::new();
    for (key, value) in expected {
        let key = key.as_str().expect("report keys are text");
        if key == "reason_ends_with" {
            let tail = value.as_str().expect("reason_ends_with is text");
            let reason = report["reason"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: report has no reason: {report:?}"));
            assert!(reason.ends_with(tail), "{id}: reason {reason:?} does not end with {tail:?}");
            keys.push("reason".to_string());
        } else {
            assert_eq!(report.get(key), Some(&json_of(value)), "{id}: report.{key}");
            keys.push(key.to_string());
        }
    }
    let mut got: Vec<String> = report.keys().cloned().collect();
    got.sort();
    keys.sort();
    assert_eq!(got, keys, "{id}: report keys");
}

async fn run_case(case: &serde_yaml::Value) {
    let id = case["id"].as_str().expect("case id");
    let mode = case["mode"].as_str().expect("case mode");
    let scratch = temp_dir();
    let tmp = scratch.path();
    let fixture = script_fixture();
    let argv: Vec<String> = case["argv"]
        .as_sequence()
        .map(|argv| {
            argv.iter()
                .map(|arg| {
                    arg.as_str()
                        .expect("argv items are text")
                        .replace("{tmp}", tmp.to_str().expect("UTF-8 temp dir"))
                        .replace("{fixture}", fixture.to_str().expect("UTF-8 fixture path"))
                })
                .collect()
        })
        .unwrap_or_else(|| vec![fixture.to_str().expect("UTF-8 fixture path").to_string()]);
    let input = match case.get("input") {
        Some(input) => json_of(input),
        None => default_input(id, tmp),
    };
    let mut server = None;
    let mut spec = Map::new();
    spec.insert("mode".into(), json!(mode));
    spec.insert(
        "timeout_ms".into(),
        json!(case["timeout_ms"].as_u64().unwrap_or(10_000)),
    );
    if let Some(rollback_to) = case["rollback_to"].as_str() {
        spec.insert("rollback_to".into(), json!(rollback_to));
    }
    if mode == "http" {
        let url = match &case["server"] {
            serde_yaml::Value::String(none) if none == "none" => {
                format!("http://127.0.0.1:{}/report", free_loopback_port())
            }
            answer => {
                let status = answer["status"].as_u64().expect("server.status") as u16;
                let body = answer["body"].as_str().expect("server.body").to_string();
                let (url, received) = serve_once(status, body).await;
                server = Some(received);
                url
            }
        };
        spec.insert("url".into(), json!(url));
    } else {
        spec.insert("argv".into(), json!(argv));
    }
    let inner: Arc<dyn ProcessTree> = match case["process_tree"].as_str() {
        Some("fault_survivor") => Arc::new(FaultProcessTree),
        None => Arc::new(OsProcessTree::new()),
        Some(other) => panic!("{id}: unknown process_tree {other}"),
    };
    let tree = Arc::new(Counting {
        inner,
        spawned: AtomicUsize::new(0),
        trees: Mutex::new(Vec::new()),
    });
    let def = HarnessDef {
        kind: AdapterKind::Script,
        name: SCRIPT_ENGINE.to_string(),
        spec,
    };
    let engine = ScriptEngine::new(&def, tree.clone()).unwrap_or_else(|e| panic!("{id}: {e}"));
    assert_eq!(engine.harness_id(), SCRIPT_ENGINE);
    assert!(!engine.interactive());
    let session = engine
        .open_session(OpenSessionRequest {
            session_id: format!("s_{id}"),
            cwd: tmp.to_path_buf(),
            draft_dir: tmp.to_path_buf(),
            config: SessionConfig::default(),
            resume: None,
            mcp: McpLaunch {
                program: PathBuf::from("ail"),
                env: BTreeMap::from([
                    ("AIL_MCP_ENDPOINT".to_string(), "127.0.0.1:9".to_string()),
                    ("AIL_SESSION_AUTH".to_string(), "contract".to_string()),
                ]),
            },
        })
        .await
        .unwrap_or_else(|e| panic!("{id}: open: {e}"));
    let human = case["turn"]["human_chat"].as_bool() == Some(true);
    let turn = TurnInput {
        turn_id: format!("t_{id}"),
        human,
        blocks: if human {
            vec![InputBlock::Text {
                text: "hello".to_string(),
            }]
        } else {
            Vec::new()
        },
        script_input: (!human).then(|| input.clone()),
    };
    let started = Instant::now();
    let result: Result<TurnOutcome, HarnessError> =
        match case["action"]["cancel_after_ms"].as_u64() {
            Some(ms) => {
                let run = session.run_turn(turn, Box::new(|_| {}));
                tokio::pin!(run);
                tokio::select! {
                    early = &mut run => panic!("{id}: the turn ended before the cancel: {early:?}"),
                    () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                }
                if case["expect"].get("grandchild_alive_after").is_some() {
                    tokio::select! {
                        early = &mut run => panic!("{id}: the turn ended before its grandchild started: {early:?}"),
                        () = grandchild_announced(tmp, id) => {}
                    }
                }
                session
                    .cancel_turn()
                    .await
                    .unwrap_or_else(|e| panic!("{id}: cancel: {e}"));
                run.await
            }
            None => session.run_turn(turn, Box::new(|_| {})).await,
        };
    let elapsed = started.elapsed();
    let expect = case["expect"]
        .as_mapping()
        .unwrap_or_else(|| panic!("{id}: expect is not a mapping"));
    for (key, value) in expect {
        let key = key.as_str().expect("expect keys are text");
        match key {
            "error" => {
                let code = value.as_str().expect("expect.error is a code");
                let error = result.as_ref().err().unwrap_or_else(|| panic!("{id}: expected {code}, got {result:?}"));
                assert_eq!(error.code(), code, "{id}: {error:?}");
                assert!([NON_INTERACTIVE_SESSION, CLOSE_FAILED].contains(&code), "{id}: {code}");
            }
            "spawned" => assert_eq!(
                tree.spawned.load(Ordering::SeqCst) > 0,
                value.as_bool().expect("spawned is a bool"),
                "{id}: spawned"
            ),
            "turn_failed" => match &result {
                Err(HarnessError::TurnFailed { reason, .. }) => {
                    assert_eq!(reason, value.as_str().expect("reason"), "{id}: {result:?}")
                }
                other => panic!("{id}: expected TURN_FAILED, got {other:?}"),
            },
            "exit_code" | "http_status" => match &result {
                Err(HarnessError::TurnFailed { exit_code, .. }) => assert_eq!(
                    *exit_code,
                    Some(value.as_i64().expect("an integer") as i32),
                    "{id}: {key}"
                ),
                other => panic!("{id}: expected TURN_FAILED with {key}, got {other:?}"),
            },
            "signal_or_status_present" => match &result {
                Err(HarnessError::TurnFailed {
                    exit_code, signal, ..
                }) => assert!(signal.is_some() || exit_code.is_some(), "{id}: {result:?}"),
                other => panic!("{id}: expected TURN_FAILED, got {other:?}"),
            },
            "output_tail_ends_with" => match &result {
                Err(HarnessError::TurnFailed { output_tail, .. }) => assert!(
                    output_tail.ends_with(value.as_str().expect("text")),
                    "{id}: output_tail {output_tail:?}"
                ),
                other => panic!("{id}: expected TURN_FAILED, got {other:?}"),
            },
            "grandchild_alive_after" => {
                let text = match &result {
                    Ok(outcome) => outcome.raw.clone(),
                    Err(HarnessError::TurnFailed { output_tail, .. }) => output_tail.clone(),
                    Err(other) => panic!("{id}: {other:?}"),
                };
                let grandchild = grandchild_in(id, &text);
                assert_eq!(
                    process_alive(grandchild),
                    value.as_bool().expect("a bool"),
                    "{id}: grandchild {grandchild}"
                );
            }
            "process_alive_after" => assert_eq!(
                session.process_alive(),
                value.as_bool().expect("a bool"),
                "{id}: process_alive"
            ),
            "finished_within_ms" => assert!(
                elapsed < Duration::from_millis(value.as_u64().expect("ms")),
                "{id}: took {elapsed:?}"
            ),
            "report" => {
                let outcome = result
                    .as_ref()
                    .unwrap_or_else(|e| panic!("{id}: expected a report, got {e:?}"));
                assert_eq!(outcome.stop_reason, StopReason::EndTurn, "{id}");
                let report = outcome
                    .report
                    .as_ref()
                    .unwrap_or_else(|| panic!("{id}: the outcome has no report"));
                check_report(id, report, value);
            }
            "usage" => {
                assert!(value.is_null(), "{id}: usage is expected null");
                let outcome = result.as_ref().unwrap_or_else(|e| panic!("{id}: {e:?}"));
                assert_eq!(outcome.usage, None, "{id}");
            }
            "stdin_json_equals_input" => {
                let copy = std::fs::read(tmp.join("stdin.json")).expect("the stdin copy");
                let echoed: Value = serde_json::from_slice(&copy).expect("stdin is one JSON line");
                assert_eq!(echoed, input, "{id}: stdin");
                assert_eq!(copy.iter().filter(|b| **b == b'\n').count(), 1, "{id}: one line");
            }
            "request_body_equals_input" => {
                let body = server
                    .take()
                    .expect("an http case has a server")
                    .await
                    .expect("the server saw the request");
                let posted: Value = serde_json::from_slice(&body).expect("the body is JSON");
                assert_eq!(posted, input, "{id}: request body");
            }
            "stop" => {
                let outcome = result.as_ref().unwrap_or_else(|e| panic!("{id}: {e:?}"));
                assert_eq!(value.as_str(), Some("cancelled"), "{id}");
                assert_eq!(outcome.stop_reason, StopReason::Cancelled, "{id}");
            }
            "surviving_pids_non_empty" => match &result {
                Err(HarnessError::CloseFailed { surviving_pids }) => assert_eq!(
                    !surviving_pids.is_empty(),
                    value.as_bool().expect("a bool"),
                    "{id}"
                ),
                other => panic!("{id}: expected CLOSE_FAILED, got {other:?}"),
            },
            other => panic!("{id}: the test does not know expect.{other}"),
        }
    }
    let survived = matches!(result, Err(HarnessError::CloseFailed { .. }));
    if !survived {
        assert!(!session.process_alive(), "{id}: process_alive after the turn");
        for handle in tree.trees.lock().expect("trees mutex").iter() {
            assert!(handle.pids().expect("list the tree").is_empty(), "{id}: tree not empty");
        }
    }
    if let Ok(outcome) = &result {
        assert_eq!(outcome.usage, None, "{id}: usage");
        assert_eq!(outcome.blocks.len(), 1, "{id}: one assistant block");
    }
    if id == "03b-exit0-exit-code-no-rollback" {
        let outcome = result.as_ref().expect("03b succeeds");
        assert!(outcome.raw.contains("all green"), "{id}: raw {:?}", outcome.raw);
    }
    if !survived {
        session.close().await.unwrap_or_else(|e| panic!("{id}: close: {e}"));
        let after = session.close().await.err().expect("a second close fails");
        assert_eq!(after.code(), "SESSION_CLOSED", "{id}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e08_10_contract_harness_script_cases() {
    let contract = contract_yaml("harness/script-engine.yaml");
    let cases = contract["cases"]
        .as_sequence()
        .expect("harness/script-engine.yaml has cases");
    assert!(!cases.is_empty());
    for case in cases {
        run_case(case).await;
    }
}
