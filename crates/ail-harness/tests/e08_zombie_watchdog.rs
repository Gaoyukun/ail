use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use ail_harness::{
    AcpAdapter, AdapterKind, HarnessAdapter, HarnessDef, HarnessError, InputBlock, McpLaunch,
    OpenSessionRequest, ProcessTree, SessionConfig, TreeChild, TreeCommand, TreeHandle,
    TreeProcess, TurnInput,
};
use ail_proto::fam::session::StopReason;
use ail_testkit::temp_dir;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

struct HungAgent {
    updates: Vec<Value>,
}

struct Alive {
    alive: Arc<AtomicBool>,
    kill_tx: std::sync::Mutex<Option<oneshot::Sender<()>>>,
}

struct Exited(oneshot::Receiver<()>);

impl TreeHandle for Alive {
    fn pids(&self) -> io::Result<Vec<u32>> {
        Ok(if self.alive.load(Ordering::SeqCst) {
            vec![std::process::id()]
        } else {
            Vec::new()
        })
    }

    fn terminate(&self) -> io::Result<()> {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(tx) = self.kill_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        Ok(())
    }
}

impl TreeChild for Exited {
    fn pid(&self) -> u32 {
        std::process::id()
    }

    fn wait(self: Box<Self>) -> BoxFuture<'static, io::Result<ExitStatus>> {
        let Exited(rx) = *self;
        Box::pin(async move {
            let _ = rx.await;
            Ok(ExitStatus::default())
        })
    }
}

impl ProcessTree for HungAgent {
    fn spawn(&self, _command: &TreeCommand) -> io::Result<TreeProcess> {
        let (agent_in, stdin) = io::pipe()?;
        let (stdout, mut agent_out) = io::pipe()?;
        let (stderr, _agent_err) = io::pipe()?;
        let alive = Arc::new(AtomicBool::new(true));
        let (kill_tx, kill_rx) = oneshot::channel();
        let updates = self.updates.clone();
        thread::spawn(move || {
            let mut send = |frame: Value| {
                let _ = writeln!(agent_out, "{frame}");
                let _ = agent_out.flush();
            };
            for line in BufReader::new(agent_in).lines() {
                let Ok(line) = line else { break };
                let Ok(frame) = serde_json::from_str::<Value>(&line) else { break };
                let Some(method) = frame.get("method").and_then(Value::as_str) else {
                    continue;
                };
                match method {
                    "initialize" => send(json!({
                        "jsonrpc": "2.0",
                        "id": frame["id"],
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": {"name": "hung-acp", "version": "1.0.0"},
                            "agentCapabilities": {}
                        }
                    })),
                    "session/new" => send(json!({
                        "jsonrpc": "2.0",
                        "id": frame["id"],
                        "result": {"sessionId": "s-zombie"}
                    })),
                    "session/prompt" => {
                        for u in &updates {
                            send(json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": {"sessionId": "s-zombie", "update": u}
                            }));
                        }
                        // Simulate catatonic ACP server that streamed chunks and never replies to session/prompt!
                        thread::sleep(Duration::from_secs(30));
                        break;
                    }
                    _ => {}
                }
            }
        });
        Ok(TreeProcess {
            tree: Arc::new(Alive {
                alive,
                kill_tx: std::sync::Mutex::new(Some(kill_tx)),
            }),
            child: Box::new(Exited(kill_rx)),
            stdin,
            stdout,
            stderr,
        })
    }
}

fn harness_def(report_grace_ms: u64, idle_timeout_ms: u64) -> HarnessDef {
    let spec: Map<String, Value> = serde_json::from_value(json!({
        "program": "hung-acp",
        "zombie_report_grace_ms": report_grace_ms,
        "turn_idle_timeout_ms": idle_timeout_ms,
    }))
    .unwrap();
    HarnessDef {
        name: "hung".to_string(),
        kind: AdapterKind::Acp,
        spec,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn zombie_acp_turn_with_complete_ail_report_harvests_report_losslessly_and_closes_hung_process() {
    let dir = temp_dir();
    let shim = dir.path().join("ail-mcp");
    std::fs::write(&shim, "").unwrap();
    let updates = vec![json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {
            "type": "text",
            "text": "Review complete, 0 P0.\n```ail-report\n{\"state\":\"done\",\"verdict\":\"pass\",\"summary\":\"PASS 0 P0\"}\n```"
        }
    })];
    let adapter = AcpAdapter::new(
        &harness_def(80, 5_000),
        Arc::new(HungAgent { updates }),
        "dev-zombie-harvest",
    )
    .unwrap();
    let session = adapter
        .open_session(OpenSessionRequest {
            session_id: "s1".to_string(),
            cwd: dir.path().to_path_buf(),
            draft_dir: dir.path().to_path_buf(),
            mcp: McpLaunch {
                program: shim,
                env: BTreeMap::new(),
            },
            config: SessionConfig::default(),
            resume: None,
        })
        .await
        .unwrap();

    let outcome = session
        .run_turn(
            TurnInput {
                turn_id: "t1".to_string(),
                human: false,
                script_input: None,
                blocks: vec![InputBlock::Text {
                    text: "review patch".to_string(),
                }],
            },
            Box::new(|_| {}),
        )
        .await
        .expect("zombie turn with valid ail-report harvests cleanly");

    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    assert_eq!(
        outcome.report,
        Some(json!({"state": "done", "verdict": "pass", "summary": "PASS 0 P0"}))
    );
    assert!(!session.process_alive(), "hung ACP process tree is terminated");
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_hung_acp_turn_without_report_fails_with_timeout_reason_and_closes_process() {
    let dir = temp_dir();
    let shim = dir.path().join("ail-mcp");
    std::fs::write(&shim, "").unwrap();
    let updates = vec![json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": "Starting analysis..."}
    })];
    let adapter = AcpAdapter::new(
        &harness_def(80, 120),
        Arc::new(HungAgent { updates }),
        "dev-zombie-timeout",
    )
    .unwrap();
    let session = adapter
        .open_session(OpenSessionRequest {
            session_id: "s2".to_string(),
            cwd: dir.path().to_path_buf(),
            draft_dir: dir.path().to_path_buf(),
            mcp: McpLaunch {
                program: shim,
                env: BTreeMap::new(),
            },
            config: SessionConfig::default(),
            resume: None,
        })
        .await
        .unwrap();

    let err = session
        .run_turn(
            TurnInput {
                turn_id: "t2".to_string(),
                human: false,
                script_input: None,
                blocks: vec![InputBlock::Text {
                    text: "analyze".to_string(),
                }],
            },
            Box::new(|_| {}),
        )
        .await
        .expect_err("silent hung turn without report times out");

    match err {
        HarnessError::TurnFailed { reason, .. } => assert_eq!(reason, "timeout"),
        other => panic!("expected TurnFailed timeout, got {other:?}"),
    }
    assert!(!session.process_alive());
}
