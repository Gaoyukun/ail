mod support;

use std::collections::BTreeMap;

use ail_engine::zones::config::ConfigCommand;
use ail_engine::zones::orchestration::OrchestrationCommand;
use ail_engine::zones::sessions::{
    Block, NewSession, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings, ToolTiming, TurnEnd, TurnFailure,
    TurnInput, Usage,
};
use ail_engine::{Actor, Command, Outcome};
use ail_store::{LogBatch, SpanRow};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, only_effect, turn_effect};

const CLIENT: &str = "c1";
const NODE: &str = "c2";

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const CHECK_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: checker, executor: script, script: {mode: report_file, argv: [check], timeout_s: 30}, permissions: [workspace_read]}
workflows:
  - {name: check-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: check, role: checker}]}
";

fn usage() -> Usage {
    Usage {
        input_tokens: Some(1_200),
        cache_read_tokens: Some(800),
        cache_write_tokens: Some(64),
        output_tokens: Some(300),
        reasoning_tokens: Some(120),
        cost_microusd: Some(2_345),
    }
}

fn tool(call_id: &str, start_ms: u64, duration_ms: u64) -> ToolTiming {
    ToolTiming {
        call_id: call_id.to_string(),
        name: format!("tool-{call_id}"),
        start_ms,
        duration_ms,
        outcome: "ok".to_string(),
    }
}

fn end(duration_ms: u64, tools: Vec<ToolTiming>, report: Option<Value>) -> TurnEnd {
    TurnEnd {
        stop_reason: "end_turn".to_string(),
        blocks: vec![Block {
            kind: "assistant_message".to_string(),
            summary: "done".to_string(),
            content: json!({ "text": "done" }),
        }],
        raw: "done".to_string(),
        usage: Some(usage()),
        tool_spans: tools,
        report,
        duration_ms,
        ttft_ms: Some(450),
        process_alive: true,
        injection: None,
        context: None,
    }
}

async fn turn_spans(instance: &str, duration_ms: u64, tools: Vec<ToolTiming>) -> (i64, Vec<SpanRow>) {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), instance).await;
    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: CLIENT.to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create a user session");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, CLIENT) else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let session_id = session_id.clone();
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.clone(),
                opened: OpenedInfo {
                    external_session_id: "ext-chat".to_string(),
                    cwd: "/sessions/chat".to_string(),
                    interactive: true,
                    boot_duration_ms: 2,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the client reports the session open");
    let sent = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Message {
                session_id: session_id.clone(),
                text: "go".to_string(),
            }),
        )
        .await
        .expect("the message starts a turn");
    let (turn_id, input) = turn_effect(&sent, CLIENT);
    let (turn_id, input) = (turn_id.to_string(), input.clone());
    let started_at = bench.rows("SELECT started_at FROM turns WHERE id = ?1", &turn_id).await[0][0]
        .as_i64()
        .expect("the turn has a start");
    let ended = bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id,
                turn_id,
                input,
                inspected: None,
                end: end(duration_ms, tools, None),
            }),
        )
        .await
        .expect("the turn end is applied");
    let [LogBatch::Transcripts(_), LogBatch::Telemetry(telemetry)] = ended.appends.as_slice() else {
        panic!("a turn end appends its transcript and its telemetry: {:?}", ended.appends);
    };
    (started_at, telemetry.spans.clone())
}

fn total(spans: &[SpanRow], pick: fn(&SpanRow) -> Option<i64>) -> i64 {
    spans.iter().filter_map(pick).sum()
}

fn assert_usage_once(spans: &[SpanRow]) {
    let expected = usage();
    let picks: [(fn(&SpanRow) -> Option<i64>, Option<u64>); 6] = [
        (|span| span.input_tokens, expected.input_tokens),
        (|span| span.cache_read_tokens, expected.cache_read_tokens),
        (|span| span.cache_write_tokens, expected.cache_write_tokens),
        (|span| span.output_tokens, expected.output_tokens),
        (|span| span.reasoning_tokens, expected.reasoning_tokens),
        (|span| span.cost_microusd, expected.cost_microusd),
    ];
    for (pick, want) in picks {
        assert_eq!(total(spans, pick), want.map(|value| value as i64).unwrap_or(0), "the segments add up to the turn usage");
    }
    let carriers: Vec<&SpanRow> = spans.iter().filter(|span| span.input_tokens.is_some()).collect();
    assert_eq!(carriers.len(), 1, "the usage sits on one segment: {spans:?}");
    assert_eq!(carriers[0].started_at_ms, spans[0].started_at_ms, "the first segment carries the usage");
    assert_eq!(total(spans, |span| span.ttft_ms), 450);
    assert_eq!(spans[0].ttft_ms, Some(450), "ttft_ms counts from the start of the turn");
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_llm_turn_with_two_tool_calls_splits_into_joined_segments() {
    let (start, spans) = turn_spans("dev-db-3-turn-split", 10_000, vec![tool("call-2", 5_000, 3_000), tool("call-1", 1_000, 2_000)]).await;
    let shape: Vec<(&str, i64, i64, Option<&str>)> = spans
        .iter()
        .map(|span| (span.kind.as_str(), span.started_at_ms - start, span.ended_at_ms - start, span.call_id.as_deref()))
        .collect();
    assert_eq!(
        shape,
        [
            ("llm_call", 0, 1_000, None),
            ("tool_call", 1_000, 3_000, Some("call-1")),
            ("llm_call", 3_000, 5_000, None),
            ("tool_call", 5_000, 8_000, Some("call-2")),
            ("llm_call", 8_000, 10_000, None),
        ],
        "the llm_call segments fill the turn around the tool calls"
    );
    for pair in spans.windows(2) {
        assert_eq!(pair[0].ended_at_ms, pair[1].started_at_ms, "{:?} and {:?} join end to start", pair[0], pair[1]);
    }
    assert_eq!(spans.iter().map(|span| span.duration_ms).sum::<i64>(), 10_000, "the segments add up to the turn");
    for span in &spans {
        assert_eq!(span.ended_at_ms, span.started_at_ms + span.duration_ms, "{span:?}");
        assert_eq!(span.batch_id, None, "tool calls one after another are no parallel batch: {span:?}");
        assert_eq!(span.precision, "acp_event", "tool events bound every segment: {span:?}");
        assert_eq!(span.outcome, "ok");
    }
    assert_usage_once(&spans);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_parallel_tool_calls_share_a_batch_and_the_llm_call_fills_the_gaps() {
    let (start, spans) = turn_spans(
        "dev-db-3-turn-parallel",
        9_000,
        vec![tool("call-a", 1_000, 3_000), tool("call-c", 6_000, 1_000), tool("call-b", 2_000, 3_000)],
    )
    .await;
    let shape: Vec<(&str, i64, i64, Option<&str>)> = spans
        .iter()
        .map(|span| (span.kind.as_str(), span.started_at_ms - start, span.ended_at_ms - start, span.call_id.as_deref()))
        .collect();
    assert_eq!(
        shape,
        [
            ("llm_call", 0, 1_000, None),
            ("tool_call", 1_000, 4_000, Some("call-a")),
            ("tool_call", 2_000, 5_000, Some("call-b")),
            ("llm_call", 5_000, 6_000, None),
            ("tool_call", 6_000, 7_000, Some("call-c")),
            ("llm_call", 7_000, 9_000, None),
        ]
    );
    let batch = |call: &str| {
        spans
            .iter()
            .find(|span| span.call_id.as_deref() == Some(call))
            .and_then(|span| span.batch_id.clone())
    };
    let parallel = batch("call-a").expect("overlapping tool calls form a batch");
    assert_eq!(batch("call-b"), Some(parallel.clone()));
    assert!(parallel.starts_with(spans[0].turn_id.as_deref().expect("a turn id")), "{parallel}");
    assert_eq!(batch("call-c"), None, "a tool call alone is no batch");
    let llm: i64 = spans.iter().filter(|span| span.kind == "llm_call").map(|span| span.duration_ms).sum();
    assert_eq!(llm + 4_000 + 1_000, 9_000, "the llm_call segments and the busy tool time add up to the turn");
    assert_usage_once(&spans);
}

fn spans_of(outcome: &Outcome) -> Vec<SpanRow> {
    outcome
        .appends
        .iter()
        .flat_map(|batch| match batch {
            LogBatch::Telemetry(telemetry) => telemetry.spans.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn marks<'a>(spans: &'a [SpanRow], turn_id: &str) -> Vec<(&'a str, bool)> {
    for span in spans {
        assert_eq!(span.turn_id.as_deref(), Some(turn_id), "{span:?}");
    }
    spans.iter().map(|span| (span.kind.as_str(), span.is_postmortem)).collect()
}

fn two_tool_turn(postmortem: bool) -> Vec<(&'static str, bool)> {
    ["llm_call", "tool_call", "llm_call", "tool_call", "llm_call"]
        .map(|kind| (kind, postmortem))
        .to_vec()
}

async fn node_turn_ended(bench: &Bench, session_id: &str, turn: (&str, &TurnInput), tools: Vec<ToolTiming>, report: Option<Value>) -> Outcome {
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.to_string(),
                turn_id: turn.0.to_string(),
                input: turn.1.clone(),
                inspected: None,
                end: end(10_000, tools, report),
            }),
        )
        .await
        .expect("the node's turn end is applied")
}

async fn postmortem_mark(bench: &Bench, turn_id: &str) -> Value {
    bench.rows("SELECT is_postmortem FROM turns WHERE id = ?1", turn_id).await[0][0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_every_span_of_a_postmortem_turn_carries_its_mark() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-db-3-turn-postmortem").await;
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "5e4d".to_string()),
                ]),
                files: BTreeMap::from([
                    ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
                    ("tools/.ail/plugin.yaml".to_string(), CHECK_PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push the check-flow template");
    let router = Actor::Session(bench.router().await);
    let (workflow, session) = bench.node("pm", "worker", &["workspace_read"]).await;

    let sent = bench
        .orchestrate(
            router,
            OrchestrationCommand::WorkflowSend {
                workflow_id: workflow.clone(),
                message: "build the export".to_string(),
                node_id: None,
                interrupt: None,
                images: Vec::new(),
                idempotency_key: None,
            },
        )
        .await
        .expect("the Router sends the node its work");
    let (work, input) = turn_effect(&sent, NODE);
    assert_eq!(postmortem_mark(&bench, work).await, json!(0));
    let worked = node_turn_ended(
        &bench,
        &session,
        (work, input),
        vec![tool("work-1", 1_000, 2_000), tool("work-2", 5_000, 3_000)],
        Some(json!({ "state": "done", "summary": "exported" })),
    )
    .await;
    assert_eq!(marks(&spans_of(&worked), work), two_tool_turn(false), "the work turn is no postmortem");
    assert_eq!(bench.rows("SELECT state FROM workflows WHERE id = ?1", &workflow).await, [[json!("done")]]);

    let asked = bench.say(&session, "why did you pick CSV?").await;
    let (chat, input) = turn_effect(&asked, NODE);
    assert_eq!(postmortem_mark(&bench, chat).await, json!(1), "a chat with the done node is a postmortem");
    let answered = node_turn_ended(
        &bench,
        &session,
        (chat, input),
        vec![tool("chat-2", 5_000, 3_000), tool("chat-1", 1_000, 2_000)],
        None,
    )
    .await;
    assert_eq!(
        marks(&spans_of(&answered), chat),
        two_tool_turn(true),
        "the llm_call segments and both tool calls carry the turn's postmortem mark"
    );

    let again = bench.say(&session, "and the encoding?").await;
    let (failing, input) = turn_effect(&again, NODE);
    assert_eq!(postmortem_mark(&bench, failing).await, json!(1));
    let failed = bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session.clone(),
                turn_id: failing.to_string(),
                input: input.clone(),
                failure: TurnFailure {
                    code: "HARNESS_ERROR".to_string(),
                    message: "the provider answered 529 overloaded".to_string(),
                    reason: None,
                    exit_code: Some(1),
                    signal: None,
                    output_tail: "overloaded".to_string(),
                    duration_ms: Some(4),
                    process_alive: None,
                    injection: None,
                },
            }),
        )
        .await
        .expect("the failed turn is applied");
    assert_eq!(
        marks(&spans_of(&failed), failing),
        [("llm_call", true)],
        "the one span of a failed postmortem turn carries the mark too"
    );
}
