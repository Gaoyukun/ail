use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ail_harness::{
    AcpAdapter, AdapterKind, HarnessAdapter, HarnessDef, InputBlock, McpLaunch, OpenSessionRequest,
    ProcessTree, SessionConfig, TreeChild, TreeCommand, TreeHandle, TreeProcess, TurnEvent,
    TurnEventKind, TurnEvents, TurnInput, TurnOutcome,
};
use ail_proto::fam::session::{ChatBlockKind, StopReason};
use ail_testkit::temp_dir;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

const INSTANCE: &str = "dev-e08-9-message-boundary";
const AGENT_SESSION: &str = "e08-9-scripted";

const CODEX_FIRST: &str =
    "我会先确认目标仓库，再在 README.md 末尾追加指定行，只核对差异，不跑构建或测试。";
const CODEX_REPORT: &str = "```ail-report\n{\"state\":\"done\",\"task_id\":\"261206-readme-smoke\",\"summary\":\"已在 README.md 末尾追加 `hello from codex`。提交仅包含这一行改动，未运行构建或测试。\"}\n```";
const CODEX_TOOLS: [&str; 8] = [
    "catalog_read",
    "catalog_read",
    "inspect",
    "inspect",
    "view",
    "edit",
    "run",
    "run",
];

const REPORT: &str = "```ail-report\n{\"state\":\"done\",\"summary\":\"checked\"}\n```";

struct ScriptedAgent {
    updates: Vec<Value>,
}

struct Alive(Arc<AtomicBool>);

struct Exited(oneshot::Receiver<()>);

impl TreeHandle for Alive {
    fn pids(&self) -> io::Result<Vec<u32>> {
        Ok(if self.0.load(Ordering::SeqCst) {
            vec![std::process::id()]
        } else {
            Vec::new()
        })
    }

    fn terminate(&self) -> io::Result<()> {
        Ok(())
    }
}

impl TreeChild for Exited {
    fn pid(&self) -> u32 {
        std::process::id()
    }

    fn wait(self: Box<Self>) -> BoxFuture<'static, io::Result<ExitStatus>> {
        let Exited(exited) = *self;
        Box::pin(async move {
            exited.await.map_err(|_| {
                io::Error::other("the scripted agent thread ended without reporting")
            })?;
            Ok(ExitStatus::default())
        })
    }
}

impl ProcessTree for ScriptedAgent {
    fn spawn(&self, _command: &TreeCommand) -> io::Result<TreeProcess> {
        let (agent_in, stdin) = io::pipe()?;
        let (stdout, agent_out) = io::pipe()?;
        let (stderr, agent_err) = io::pipe()?;
        let alive = Arc::new(AtomicBool::new(true));
        let running = Arc::clone(&alive);
        let (done, exited) = oneshot::channel();
        let updates = self.updates.clone();
        thread::spawn(move || {
            serve(agent_in, agent_out, &updates);
            drop(agent_err);
            done.send(())
                .expect("the adapter waits for the scripted agent until it is gone");
            running.store(false, Ordering::SeqCst);
        });
        Ok(TreeProcess {
            tree: Arc::new(Alive(alive)),
            child: Box::new(Exited(exited)),
            stdin,
            stdout,
            stderr,
        })
    }
}

fn serve(input: PipeReader, mut output: PipeWriter, updates: &[Value]) {
    let mut send = |frame: Value| {
        writeln!(output, "{frame}")
            .and_then(|()| output.flush())
            .expect("the scripted agent writes to the adapter");
    };
    for line in BufReader::new(input).lines() {
        let line = line.expect("the scripted agent reads from the adapter");
        let frame: Value = serde_json::from_str(&line).expect("the adapter writes JSON lines");
        let (Some(id), Some(method)) = (frame.get("id"), frame["method"].as_str()) else {
            continue;
        };
        let result = match method {
            "initialize" => json!({
                "protocolVersion": 1,
                "agentInfo": {"name": "e08-9-scripted", "version": "1.0.0"},
                "agentCapabilities": {},
            }),
            "session/new" => json!({"sessionId": AGENT_SESSION}),
            "session/prompt" => {
                for update in updates {
                    send(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {"sessionId": AGENT_SESSION, "update": update},
                    }));
                }
                json!({"stopReason": "end_turn"})
            }
            other => panic!("the scripted agent has no {other}: {line}"),
        };
        send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }
}

fn message(text: &str) -> Value {
    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
}

fn thought(text: &str) -> Value {
    json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": text}})
}

fn tool(id: &str, name: &str) -> [Value; 2] {
    [
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "kind": "execute",
            "title": format!("ail: {name}"),
            "status": "in_progress",
        }),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}),
    ]
}

async fn run(updates: Vec<Value>) -> (TurnOutcome, Vec<String>) {
    let dir = temp_dir();
    let draft = dir.path().join("draft");
    std::fs::create_dir_all(&draft).expect("create the draft directory");
    let def = HarnessDef {
        kind: AdapterKind::Acp,
        name: "scripted".to_string(),
        spec: Map::from_iter([("program".to_string(), json!("scripted-agent"))]),
    };
    let adapter = AcpAdapter::new(&def, Arc::new(ScriptedAgent { updates }), INSTANCE)
        .expect("a definition with only a program parses");
    let session = adapter
        .open_session(OpenSessionRequest {
            session_id: "s-e08-9".to_string(),
            cwd: draft.clone(),
            draft_dir: draft,
            config: SessionConfig::default(),
            resume: None,
            mcp: McpLaunch {
                program: dir.path().join("bin").join("ail"),
                env: BTreeMap::new(),
            },
        })
        .await
        .expect("open the scripted session");
    let deltas = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&deltas);
    let events: TurnEvents = Box::new(move |event: TurnEvent| {
        if let TurnEventKind::TextDelta { text } = event.event {
            seen.lock().expect("deltas mutex").push(text);
        }
    });
    let input = TurnInput {
        turn_id: "t-e08-9".to_string(),
        human: true,
        blocks: vec![InputBlock::Text {
            text: "go".to_string(),
        }],
        script_input: None,
    };
    let outcome = session
        .run_turn(input, events)
        .await
        .expect("the scripted turn");
    session.close().await.expect("close the scripted session");
    let deltas = deltas.lock().expect("deltas mutex").clone();
    (outcome, deltas)
}

fn shown(outcome: &TurnOutcome) -> Vec<(ChatBlockKind, &str, &Value)> {
    outcome
        .blocks
        .iter()
        .map(|block| (block.kind, block.summary.as_str(), &block.content))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_codex_report_after_tool_calls_starts_a_new_line_and_is_recognized() {
    let mut updates = vec![message(CODEX_FIRST)];
    for (n, name) in CODEX_TOOLS.into_iter().enumerate() {
        updates.extend(tool(&format!("call-{n}"), name));
    }
    updates.push(message(CODEX_REPORT));

    let (outcome, deltas) = run(updates).await;

    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    assert_eq!(outcome.tool_spans.len(), CODEX_TOOLS.len());
    assert_eq!(outcome.raw, format!("{CODEX_FIRST}\n{CODEX_REPORT}"));
    assert_eq!(
        deltas,
        [CODEX_FIRST, CODEX_REPORT],
        "TextDelta carries the chunks as sent"
    );
    assert_eq!(
        outcome.report,
        Some(json!({
            "state": "done",
            "task_id": "261206-readme-smoke",
            "summary": "已在 README.md 末尾追加 `hello from codex`。提交仅包含这一行改动，未运行构建或测试。",
        }))
    );
    assert_eq!(
        shown(&outcome),
        [
            (
                ChatBlockKind::AssistantMessage,
                CODEX_FIRST,
                &json!({"text": CODEX_FIRST})
            ),
            (
                ChatBlockKind::SystemInfo,
                "ail-report: done",
                &json!({"text": CODEX_REPORT})
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_report_after_a_thought_starts_a_new_line() {
    let (outcome, _) = run(vec![
        message("Checking the module."),
        thought("The module is fine."),
        message(REPORT),
    ])
    .await;

    assert_eq!(outcome.raw, format!("Checking the module.\n{REPORT}"));
    assert_eq!(
        outcome.report,
        Some(json!({"state": "done", "summary": "checked"}))
    );
    assert_eq!(
        shown(&outcome),
        [
            (
                ChatBlockKind::AssistantMessage,
                "Checking the module.",
                &json!({"text": "Checking the module."})
            ),
            (
                ChatBlockKind::SystemInfo,
                "ail-report: done",
                &json!({"text": REPORT})
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_message_already_ending_in_a_newline_gets_no_second_one() {
    let mut updates = vec![message("Checked the module.\n")];
    updates.extend(tool("call-0", "view"));
    updates.push(message("```ail-"));
    updates.push(message(
        "report\n{\"state\":\"done\",\"summary\":\"checked\"}\n```",
    ));

    let (outcome, _) = run(updates).await;

    assert_eq!(outcome.raw, format!("Checked the module.\n{REPORT}"));
    assert_eq!(
        outcome.report,
        Some(json!({"state": "done", "summary": "checked"}))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_short_polite_signoff_after_valid_ail_report_fence_is_accepted() {
    let fence = "```ail-report\n{\"state\":\"done\",\"verdict\":\"pass\",\"summary\":\"LGTM\"}\n```";
    let (outcome, _) = run(vec![message(&format!(
        "Review complete, no blocking issues.\n\n{fence}\n\nPlease take a look.\n"
    ))])
    .await;

    assert_eq!(
        outcome.report,
        Some(json!({"state": "done", "verdict": "pass", "summary": "LGTM"}))
    );
    assert_eq!(
        shown(&outcome),
        [
            (
                ChatBlockKind::AssistantMessage,
                "Review complete, no blocking issues.",
                &json!({"text": "Review complete, no blocking issues.\n\nPlease take a look."})
            ),
            (
                ChatBlockKind::SystemInfo,
                "ail-report: done",
                &json!({"text": fence})
            ),
        ]
    );
}
