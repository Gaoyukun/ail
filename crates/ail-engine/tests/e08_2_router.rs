mod support;

use ail_engine::zones::sessions::{NewSession, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings};
use ail_engine::{Actor, Command};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, ROUTER, applied, flip, flips, inbox_ops, input_block, only_effect, ops, turn_effect};

const CLIENT: &str = "c1";

async fn router(bench: &Bench) -> String {
    let created = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::Server,
                role: ROUTER.to_string(),
                permissions: vec!["workspace_read".to_string(), "observe_board".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: CLIENT.to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("the engine creates the Router");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, CLIENT) else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let id = session_id.clone();
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: id.clone(),
                opened: OpenedInfo {
                    external_session_id: "ext-router".to_string(),
                    cwd: "/sessions/router".to_string(),
                    interactive: true,
                    boot_duration_ms: 2,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the client reports the Router open");
    id
}

async fn schedulable(bench: &Bench, id: &str) -> Value {
    bench.rows("SELECT schedulable FROM sessions WHERE id = ?1", id).await[0][0].clone()
}

async fn queued(bench: &Bench, id: &str) -> Value {
    bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", id).await[0][0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_2_router_chat_keeps_scheduling_and_every_source_flowing() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-2-chat").await;
    let id = router(&bench).await;
    assert_eq!(schedulable(&bench, &id).await, json!(1), "the Router starts scheduled");

    bench
        .backlog(
            &id,
            &[
                ("wake", "engine", json!({ "wake_at": 5 })),
                ("instruction", "architect", json!({ "text": "module m1 is blocked" })),
                ("instruction", "plugin", json!({ "text": "ci failed" })),
            ],
        )
        .await;
    let first = bench.say(&id, "what is going on?").await;
    let (turn, notes) = applied(&first);
    assert!(flips(&notes).is_empty(), "a human message never pauses the Router: {notes:?}");
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1), ("deliver", 4)]));
    let (t1, input) = turn_effect(&first, CLIENT);
    assert_eq!(turn.as_deref(), Some(t1));
    assert_eq!(
        input.blocks,
        [
            input_block("system_info", "engine", "wake", json!({ "wake_at": 5 })),
            input_block("event_envelope", "architect", "module m1 is blocked", json!({ "text": "module m1 is blocked" })),
            input_block("event_envelope", "plugin", "ci failed", json!({ "text": "ci failed" })),
            input_block("user_message", "human", "what is going on?", json!({ "text": "what is going on?" })),
        ],
        "the human message goes out with everything already queued"
    );
    assert_eq!(schedulable(&bench, &id).await, json!(1));
    let (t1, input) = (t1.to_string(), input.clone());

    bench
        .backlog(
            &id,
            &[
                ("call_return", "worker", json!({ "call_id": "call-1", "result": "ok" })),
                ("instruction", "plugin", json!({ "text": "deploy done" })),
            ],
        )
        .await;
    let more = bench.say(&id, "and then?").await;
    assert!(flips(&applied(&more).1).is_empty());
    assert!(more.effects.is_empty(), "the next message waits for the turn: {:?}", more.effects);
    let ended = bench.finish(CLIENT, &id, &t1, input, "end_turn", None).await;
    let (_, notes) = applied(&ended);
    assert!(flips(&notes).is_empty(), "{notes:?}");
    assert_eq!(inbox_ops(&notes), ops(&[("deliver", 3)]));
    let (t2, input) = turn_effect(&ended, CLIENT);
    assert_eq!(
        input.blocks,
        [
            input_block("system_info", "worker", "call_return", json!({ "call_id": "call-1", "result": "ok" })),
            input_block("event_envelope", "plugin", "deploy done", json!({ "text": "deploy done" })),
            input_block("user_message", "human", "and then?", json!({ "text": "and then?" })),
        ]
    );
    let t2 = t2.to_string();

    let stopped = bench
        .control(SessionsCommand::Cancel { session_id: id.clone() })
        .await
        .expect("stop the Router's turn");
    assert!(flips(&applied(&stopped).1).is_empty(), "stopping the Router's turn does not pause it either");
    assert!(
        matches!(only_effect(&stopped, CLIENT), SessionsEffect::Cancel { turn_id, .. } if *turn_id == t2),
        "{:?}",
        stopped.effects
    );
    assert_eq!(schedulable(&bench, &id).await, json!(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_2_router_pauses_only_through_the_control_port() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-2-pause").await;
    let id = router(&bench).await;

    let paused = bench
        .control(SessionsCommand::Takeover { session_id: id.clone() })
        .await
        .expect("pause the Router");
    assert_eq!(flips(&applied(&paused).1), flip(true, false, "takeover"));
    assert!(paused.effects.is_empty(), "{:?}", paused.effects);
    let again = bench
        .control(SessionsCommand::Takeover { session_id: id.clone() })
        .await
        .expect("pausing a paused Router is a no-op");
    assert!(flips(&applied(&again).1).is_empty());

    bench
        .backlog(
            &id,
            &[
                ("wake", "engine", json!({ "wake_at": 5 })),
                ("instruction", "architect", json!({ "text": "module m1 is blocked" })),
            ],
        )
        .await;
    let chat = bench.say(&id, "hold on").await;
    let (_, notes) = applied(&chat);
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1), ("deliver", 1)]));
    let (t1, input) = turn_effect(&chat, CLIENT);
    assert_eq!(
        input.blocks,
        [input_block("user_message", "human", "hold on", json!({ "text": "hold on" }))],
        "while paused only the human gets through"
    );
    let (t1, input) = (t1.to_string(), input.clone());
    let ended = bench.finish(CLIENT, &id, &t1, input, "end_turn", None).await;
    assert!(ended.effects.is_empty(), "engine input stays queued: {:?}", ended.effects);
    assert_eq!(queued(&bench, &id).await, json!(2));

    let back = bench
        .control(SessionsCommand::Handback { session_id: id.clone() })
        .await
        .expect("resume the Router");
    let (turn, notes) = applied(&back);
    assert_eq!(flips(&notes), flip(false, true, "handback"));
    assert_eq!(inbox_ops(&notes), ops(&[("deliver", 2)]));
    let (t2, input) = turn_effect(&back, CLIENT);
    assert_eq!(turn.as_deref(), Some(t2));
    assert_eq!(
        input.blocks,
        [
            input_block("system_info", "engine", "wake", json!({ "wake_at": 5 })),
            input_block("event_envelope", "architect", "module m1 is blocked", json!({ "text": "module m1 is blocked" })),
        ]
    );
    assert_eq!(schedulable(&bench, &id).await, json!(1));
}
