mod support;

use ail_engine::zones::sessions::{
    Block, InjectFile, NewSession, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings, TurnEnd, TurnInput,
};
use ail_engine::{Actor, Command, EngineError, Outcome};
use ail_store::{ChatBlockRow, LogBatch};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, input_block, only_effect, turn_effect};

const PROJECT_CLIENT: &str = "c2";
const ORIGINS: [&str; 6] = ["router", "architect", "module_owner", "worker", "engine", "plugin"];

async fn session(bench: &Bench, project: Option<&str>) -> String {
    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: PROJECT_CLIENT.to_string(),
                project: project.map(str::to_string),
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create a user session");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, PROJECT_CLIENT) else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let session_id = session_id.clone();
    bench
        .apply(
            Actor::Client(PROJECT_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.clone(),
                opened: OpenedInfo {
                    external_session_id: "ext-chat".to_string(),
                    cwd: "/projects/app".to_string(),
                    interactive: true,
                    boot_duration_ms: 2,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the client reports the session open");
    session_id
}

async fn send(bench: &Bench, session_id: &str, text: &str) -> (String, TurnInput) {
    let sent = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Message {
                session_id: session_id.to_string(),
                text: text.to_string(),
            }),
        )
        .await
        .expect("the message is taken");
    let (turn_id, input) = turn_effect(&sent, PROJECT_CLIENT);
    (turn_id.to_string(), input.clone())
}

async fn end(
    bench: &Bench,
    session_id: &str,
    turn_id: &str,
    input: TurnInput,
    injection: Option<Block>,
) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Client(PROJECT_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                inspected: None,
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "done".to_string(),
                        content: json!({ "text": "done" }),
                    }],
                    raw: "done".to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report: None,
                    duration_ms: 5,
                    ttft_ms: None,
                    process_alive: true,
                    injection,
                },
            }),
        )
        .await
}

fn recorded(outcome: &Outcome) -> &[ChatBlockRow] {
    let [LogBatch::Transcripts(transcripts), LogBatch::Telemetry(_)] = outcome.appends.as_slice() else {
        panic!("the turn appends one transcripts and one telemetry batch: {:?}", outcome.appends);
    };
    &transcripts.chat_blocks
}

fn content(row: &ChatBlockRow) -> Value {
    serde_json::from_slice(&row.content).expect("block content is JSON")
}

fn injection_block() -> Block {
    Block {
        kind: "context_injection".to_string(),
        summary: "context: official/docs/glossary.md, README.md; 120 bytes".to_string(),
        content: json!({
            "files": [{ "path": "official/docs/glossary.md", "text": "glossary" }, { "path": "README.md", "text": "app" }],
            "items": [],
            "bytes": 120
        }),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_the_first_message_gets_its_own_context_injection_and_stays_a_pure_user_message() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-first").await;
    let id = session(&bench, Some("app")).await;

    let (t1, input) = send(&bench, &id, "hello").await;
    assert_eq!(input.blocks, [input_block("user_message", "human", "hello", json!({ "text": "hello" }))]);
    let asked = input.inject.clone().expect("the first turn asks for the context injection");
    let (official, project) = asked.files.split_first().expect("the official glossary leads the list");
    assert_eq!(official.path, "official/docs/glossary.md");
    let glossary = official.text.as_deref().expect("the Desk sends the official glossary text");
    assert!(glossary.contains("Deep Module") && glossary.contains("Frontier"), "{glossary}");
    let expected: Vec<InjectFile> = [
        ".ail/spec/glossary.md",
        "REVIEW.md",
        ".ail/spec/review.md",
        "HOSTS.md",
        ".ail/spec/hosts.md",
        "README.md",
        ".ail/spec/index.md",
    ]
    .iter()
    .map(|path| InjectFile {
        path: path.to_string(),
        text: None,
    })
    .collect();
    assert_eq!(project, expected.as_slice(), "project files are read where the project lives");
    assert_eq!((asked.file_limit, asked.total_limit), (16 * 1024, 48 * 1024));

    let ended = end(&bench, &id, &t1, input, Some(injection_block())).await.expect("the turn ends");
    let rows = recorded(&ended);
    let shown: Vec<(&str, Option<&str>, i64, &str)> = rows
        .iter()
        .map(|row| (row.kind.as_str(), row.origin_kind.as_deref(), row.seq, row.turn_id.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("context_injection", Some("engine"), 1, t1.as_str()),
            ("user_message", Some("human"), 2, t1.as_str()),
            ("assistant_message", None, 3, t1.as_str()),
        ],
        "the injection is its own block in the same turn, ahead of the message"
    );
    assert_eq!(rows[0].summary, injection_block().summary);
    assert_eq!(content(&rows[0]), injection_block().content);
    assert_eq!(content(&rows[1]), json!({ "text": "hello" }), "the human text is not mixed with the injection");

    let (t2, input) = send(&bench, &id, "again").await;
    assert_eq!(input.inject, None, "the epoch is already injected");
    let refused = end(&bench, &id, &t2, input, Some(injection_block()))
        .await
        .expect_err("an injection nobody asked for is refused");
    assert_eq!(refused.code, "INVALID_ARGUMENT", "{refused:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_a_session_without_a_project_asks_only_for_the_official_glossary() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-plain").await;
    let id = session(&bench, None).await;
    let (_, input) = send(&bench, &id, "hello").await;
    let asked = input.inject.expect("the first turn asks for the context injection");
    let paths: Vec<&str> = asked.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, ["official/docs/glossary.md"]);
    assert!(asked.items.is_empty(), "{:?}", asked.items);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_events_and_instructions_from_every_origin_become_event_envelopes() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-envelopes").await;
    let id = session(&bench, None).await;
    let (t1, input) = send(&bench, &id, "start").await;

    let entries: Vec<(&str, &str, Value)> = ORIGINS
        .iter()
        .map(|origin| ("instruction", *origin, json!({ "text": format!("from {origin}") })))
        .collect();
    bench.backlog(&id, &entries).await;
    let ended = end(&bench, &id, &t1, input, None).await.expect("the first turn ends");
    let (_, notes) = applied(&ended);
    let (t2, input) = turn_effect(&ended, PROJECT_CLIENT);
    let expected: Vec<_> = ORIGINS
        .iter()
        .map(|origin| {
            let text = format!("from {origin}");
            input_block("event_envelope", origin, &text, json!({ "text": text }))
        })
        .collect();
    assert_eq!(input.blocks, expected, "{notes:?}");
    let (t2, input) = (t2.to_string(), input.clone());

    let finished = end(&bench, &id, &t2, input, None).await.expect("the second turn ends");
    let rows = recorded(&finished);
    let shown: Vec<(&str, Option<&str>)> = rows
        .iter()
        .map(|row| (row.kind.as_str(), row.origin_kind.as_deref()))
        .collect();
    let mut wanted: Vec<(&str, Option<&str>)> = ORIGINS.iter().map(|origin| ("event_envelope", Some(*origin))).collect();
    wanted.push(("assistant_message", None));
    assert_eq!(shown, wanted, "each envelope keeps its origin_kind");
    for (row, origin) in rows.iter().zip(ORIGINS) {
        assert_eq!(content(row), json!({ "text": format!("from {origin}") }), "the whole envelope is kept");
    }
}
