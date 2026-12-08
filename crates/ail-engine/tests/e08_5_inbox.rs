mod support;

use ail_engine::zones::sessions::{
    Block, NewSession, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings, TurnEnd, TurnInput,
};
use ail_engine::{Actor, Command, Outcome};
use ail_store::LogBatch;
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, inbox_ops, input_block, only_effect, ops, turn_effect};

const CLIENT: &str = "c1";

async fn user_session(bench: &Bench) -> String {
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
    session_id.clone()
}

async fn open(bench: &Bench, session_id: &str) -> Outcome {
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.to_string(),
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
        .expect("the client reports the session open")
}

async fn send(bench: &Bench, session_id: &str, text: &str) -> Outcome {
    bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Message {
                session_id: session_id.to_string(),
                text: text.to_string(),
            }),
        )
        .await
        .expect("the message is taken")
}

async fn end(bench: &Bench, session_id: &str, turn_id: &str, input: TurnInput) -> Outcome {
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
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
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn end is applied")
}

async fn queued(bench: &Bench, session_id: &str) -> Value {
    bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", session_id).await[0][0].clone()
}

async fn trigger(bench: &Bench, turn_id: &str) -> Value {
    bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn_id).await[0][0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_inbox_merges_the_backlog_into_one_turn_in_order() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-merge").await;
    let id = user_session(&bench).await;

    let early = send(&bench, &id, "first").await;
    let (turn, notes) = applied(&early);
    assert_eq!(turn, None, "a session that is still opening holds the message");
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1)]));
    assert!(early.effects.is_empty(), "{:?}", early.effects);

    let opened = open(&bench, &id).await;
    let (turn, notes) = applied(&opened);
    assert_eq!(inbox_ops(&notes), ops(&[("deliver", 1)]));
    let (t1, input) = turn_effect(&opened, CLIENT);
    assert_eq!(turn.as_deref(), Some(t1), "the reply names the delivered turn");
    assert_eq!(
        (&input.blocks, &input.script),
        (&vec![input_block("user_message", "human", "first", json!({ "text": "first" }))], &None)
    );
    assert!(input.inject.is_some(), "the first turn of a chat asks for the context injection");
    assert_eq!(trigger(&bench, t1).await, json!("user_message"));
    let (t1, input) = (t1.to_string(), input.clone());

    bench
        .backlog(
            &id,
            &[
                ("instruction", "architect", json!({ "text": "plan the module" })),
                ("report_reply", "router", json!({ "text": "approved" })),
                ("call_return", "worker", json!({ "call_id": "call-7", "result": "ok" })),
                ("wake", "engine", json!({ "wake_at": 5 })),
                ("resume", "engine", json!({ "reason": "restart" })),
            ],
        )
        .await;
    let mid_turn = send(&bench, &id, "second").await;
    let (turn, notes) = applied(&mid_turn);
    assert_eq!(turn, None, "a message sent mid-turn waits for the turn to end");
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1)]));
    assert!(mid_turn.effects.is_empty(), "{:?}", mid_turn.effects);
    assert_eq!(queued(&bench, &id).await, json!(6));

    let ended = end(&bench, &id, &t1, input).await;
    let (_, notes) = applied(&ended);
    assert_eq!(inbox_ops(&notes), ops(&[("deliver", 6)]), "the whole backlog goes into one turn");
    let (t2, input) = turn_effect(&ended, CLIENT);
    assert_eq!(
        input.blocks,
        [
            input_block("system_info", "engine", "resume", json!({ "reason": "restart" })),
            input_block("event_envelope", "architect", "plan the module", json!({ "text": "plan the module" })),
            input_block("event_envelope", "router", "approved", json!({ "text": "approved" })),
            input_block("system_info", "worker", "call_return", json!({ "call_id": "call-7", "result": "ok" })),
            input_block("system_info", "engine", "wake", json!({ "wake_at": 5 })),
            input_block("user_message", "human", "second", json!({ "text": "second" })),
        ],
        "one input block per entry: the resume entry first, the rest in inbox order"
    );
    assert_eq!((&input.script, &input.inject), (&None, &None), "only the first turn asks for the injection");
    assert_eq!(trigger(&bench, t2).await, json!("resume"), "the turn takes the kind of the first delivered entry");
    assert_eq!(queued(&bench, &id).await, json!(0));
    let (t2, input) = (t2.to_string(), input.clone());

    let finished = end(&bench, &id, &t2, input).await;
    let (_, notes) = applied(&finished);
    assert!(inbox_ops(&notes).is_empty(), "{notes:?}");
    assert!(finished.effects.is_empty(), "an empty inbox starts no turn: {:?}", finished.effects);
    let [LogBatch::Transcripts(transcripts), LogBatch::Telemetry(_)] = finished.appends.as_slice() else {
        panic!("the turn appends one transcripts and one telemetry batch: {:?}", finished.appends);
    };
    let shown: Vec<(&str, Option<&str>, i64)> = transcripts
        .chat_blocks
        .iter()
        .map(|block| (block.kind.as_str(), block.origin_kind.as_deref(), block.seq))
        .collect();
    assert_eq!(
        shown,
        [
            ("system_info", Some("engine"), 3),
            ("event_envelope", Some("architect"), 4),
            ("event_envelope", Some("router"), 5),
            ("system_info", Some("worker"), 6),
            ("system_info", Some("engine"), 7),
            ("user_message", Some("human"), 8),
            ("assistant_message", None, 9),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_inbox_is_kept_through_a_manual_release_and_delivered_after_a_cold_start() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-release").await;
    let id = user_session(&bench).await;
    let opened = open(&bench, &id).await;
    assert!(opened.effects.is_empty(), "nothing is queued yet: {:?}", opened.effects);
    bench.backlog(&id, &[("instruction", "architect", json!({ "text": "later" }))]).await;

    let close = || bench.apply(Actor::Human, Command::Sessions(SessionsCommand::Close { session_id: id.clone() }));
    let closing = close().await.expect("close the session");
    let sent_at = bench.now();
    let (_, notes) = applied(&closing);
    assert!(inbox_ops(&notes).is_empty(), "a manual release keeps the inbox: {notes:?}");
    assert!(matches!(only_effect(&closing, CLIENT), SessionsEffect::Close { .. }), "{:?}", closing.effects);
    assert_eq!(closing.effects[0].id, format!("fx_close_{id}-{sent_at}"));
    assert_eq!(
        bench.rows("SELECT close_sent_at, idle_close_at FROM sessions WHERE id = ?1", &id).await,
        [[json!(sent_at), Value::Null]]
    );
    let again = close().await.expect("closing again while the close is in flight");
    assert!(again.effects.is_empty(), "the close is not sent twice: {:?}", again.effects);

    let waiting = send(&bench, &id, "after").await;
    let (turn, notes) = applied(&waiting);
    assert_eq!(turn, None);
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1)]));
    assert!(waiting.effects.is_empty(), "no turn while the close is in flight: {:?}", waiting.effects);
    assert_eq!(queued(&bench, &id).await, json!(2));

    let closed = bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Closed { session_id: id.clone(), killed_pids: vec![7] }),
        )
        .await
        .expect("the client reports the session closed");
    let cold_at = bench.now();
    let SessionsEffect::Open { resume, settings, .. } = only_effect(&closed, CLIENT) else {
        panic!("the backlog cold-starts the session: {:?}", closed.effects);
    };
    assert_eq!(resume.as_deref(), Some("ext-chat"));
    assert_eq!(settings, &Settings::default(), "empty configs reuse the settings the session was created with");
    assert_eq!(closed.effects[0].id, format!("fx_open_{id}-{cold_at}"));
    assert_eq!(
        bench.rows("SELECT status, process_alive, close_sent_at FROM sessions WHERE id = ?1", &id).await,
        [[json!("running"), json!(0), Value::Null]]
    );

    let resumed = open(&bench, &id).await;
    let (_, notes) = applied(&resumed);
    assert_eq!(inbox_ops(&notes), ops(&[("deliver", 2)]));
    let (_, input) = turn_effect(&resumed, CLIENT);
    assert_eq!(
        input.blocks,
        [
            input_block("event_envelope", "architect", "later", json!({ "text": "later" })),
            input_block("user_message", "human", "after", json!({ "text": "after" })),
        ]
    );
}
