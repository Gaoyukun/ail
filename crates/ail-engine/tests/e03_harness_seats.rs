mod support;

use ail_engine::zones::orchestration::OrchestrationCommand;
use ail_engine::zones::sessions::{
    NewSession, Note, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings, StartBy, TurnFailure, TurnInput,
};
use ail_engine::zones::tools::ToolsCommand;
use ail_engine::zones::tools::seats::{SeatNote, SeatsCommand};
use ail_engine::{Actor, Command, EffectAction, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, end_turn, goal_created, notes, only_effect};

const A: &str = "c2";
const B: &str = "c1";
const CLAUDE: &str = "core:harness:claude";
const SCRIPT: &str = "core:harness:script-engine";

async fn user(bench: &Bench, client: &str, harness: &str) -> String {
    open_chat(bench, Actor::Human, Owner::User, "user", &["workspace_read"], client, harness).await
}

async fn router(bench: &Bench) -> String {
    open_chat(bench, Actor::Engine, Owner::Server, "official/router", &["workspace_read", "goal_manage"], B, "claude").await
}

async fn open_chat(
    bench: &Bench,
    actor: Actor,
    owner: Owner,
    role: &str,
    permissions: &[&str],
    client: &str,
    harness: &str,
) -> String {
    let created = bench
        .apply(
            actor,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner,
                role: role.to_string(),
                permissions: permissions.iter().map(|p| p.to_string()).collect(),
                harness: harness.to_string(),
                settings: Settings::default(),
                client: client.to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create a chat session");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, client) else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let session_id = session_id.clone();
    let opened = bench
        .apply(
            Actor::Client(client.to_string()),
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
    assert!(opened.effects.is_empty(), "an idle chat opens without a turn: {:?}", opened.effects);
    session_id
}

async fn say(bench: &Bench, session_id: &str) -> Outcome {
    bench
        .say(session_id, &format!("hello from {session_id}"))
        .await
}

async fn instruct(bench: &Bench, session_id: &str) -> Outcome {
    bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: session_id.to_string(),
                by: StartBy::WorkflowSend,
                origin_kind: "architect".to_string(),
                body: json!({ "text": "go on" }),
            }),
        )
        .await
        .expect("the instruction is posted")
}

async fn cancel(bench: &Bench, session_id: &str) -> Outcome {
    bench
        .control(SessionsCommand::Cancel {
            session_id: session_id.to_string(),
        })
        .await
        .expect("the human stops the turn")
}

async fn admit(bench: &Bench) -> Outcome {
    bench
        .apply(Actor::Engine, Command::Tools(ToolsCommand::Seats(SeatsCommand::Admit)))
        .await
        .expect("admit the queues")
}

fn turn_of(outcome: &Outcome, session: &str) -> Option<(String, TurnInput)> {
    outcome.effects.iter().find_map(|effect| match &effect.action {
        EffectAction::Sessions(SessionsEffect::Turn {
            session_id,
            turn_id,
            input,
            ..
        }) if session_id == session => Some((turn_id.clone(), input.clone())),
        _ => None,
    })
}

fn started(outcome: &Outcome, session: &str) -> (String, TurnInput) {
    turn_of(outcome, session).unwrap_or_else(|| panic!("{session} starts a turn: {:?}", outcome.effects))
}

fn seats(outcome: &Outcome) -> Vec<SeatNote> {
    notes(outcome)
        .into_iter()
        .filter_map(|note| match note {
            Note::Seat(seat) => Some(seat),
            _ => None,
        })
        .collect()
}

fn queued_note(session: &str, client: &str, key: &str, position: i64) -> SeatNote {
    SeatNote::Queued {
        key: key.to_string(),
        client: client.to_string(),
        session_id: session.to_string(),
        position,
    }
}

fn granted_note(session: &str, client: &str, key: &str) -> SeatNote {
    SeatNote::Granted {
        key: key.to_string(),
        client: client.to_string(),
        session_id: session.to_string(),
    }
}

async fn status(bench: &Bench, session: &str) -> (Value, Value) {
    let row = bench.session(session).await;
    (row["status"].clone(), row["queued_at"].clone())
}

async fn running(bench: &Bench, client: &str, harness: &str) -> i64 {
    let rows = bench
        .rows(
            &format!("SELECT COUNT(*) FROM sessions WHERE client = '{client}' AND harness = '{harness}' AND status = 'running' AND ?1 = ?1"),
            "",
        )
        .await;
    rows[0][0].as_i64().expect("a count")
}

async fn finish_chat(bench: &Bench, client: &str, session: &str, turn: (String, TurnInput)) -> Outcome {
    bench.finish(client, session, &turn.0, turn.1, "end_turn", None).await
}

async fn process_gone(bench: &Bench, session: &str, turn: (String, TurnInput)) -> Outcome {
    bench
        .apply(
            Actor::Client(A.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session.to_string(),
                turn_id: turn.0,
                input: turn.1,
                failure: TurnFailure {
                    code: "HARNESS_EXITED".to_string(),
                    message: "the agent process is gone".to_string(),
                    reason: None,
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    duration_ms: None,
                    process_alive: Some(false),
                    injection: None,
                },
            }),
        )
        .await
        .expect("the client reports the turn that lost its process")
}

async fn finish_node(bench: &Bench, session: &str, turn: (String, TurnInput)) -> Outcome {
    bench
        .finish(A, session, &turn.0, turn.1, "end_turn", Some(json!({ "state": "done", "summary": "done" })))
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_workflow_and_user_sessions_share_two_seats_and_the_third_waits_in_fifo_order() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-1-seats").await;
    bench.set_capacities(&[(CLAUDE, A, 2)]);
    let (_, node) = bench.chat_node("seats").await;
    let u1 = user(&bench, A, "claude").await;
    let u2 = user(&bench, A, "claude").await;
    let u3 = user(&bench, A, "claude").await;
    let on_b = user(&bench, B, "claude").await;
    let codex = user(&bench, A, "codex").await;

    let node_turn = started(&instruct(&bench, &node).await, &node);
    let first = say(&bench, &u1).await;
    let u1_turn = started(&first, &u1);
    assert!(
        seats(&first).contains(&SeatNote::Hit {
            session_id: u1.clone(),
            client: A.to_string(),
            key: CLAUDE.to_string(),
            source: "turn".to_string(),
            trigger: "user_message".to_string(),
        }),
        "{:?}",
        seats(&first)
    );
    assert!(seats(&first).contains(&granted_note(&u1, A, CLAUDE)));

    let second = say(&bench, &u2).await;
    assert_eq!(applied(&second).0, None, "the third claude session on {A} gets no turn");
    assert!(second.effects.is_empty(), "{:?}", second.effects);
    assert!(seats(&second).contains(&queued_note(&u2, A, CLAUDE, 1)), "{:?}", seats(&second));
    let (state, queued_at) = status(&bench, &u2).await;
    assert_eq!(state, json!("queued"));
    assert!(queued_at.is_i64(), "{queued_at}");
    assert_eq!(
        bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", &u2).await,
        [[json!(1)]],
        "the queued message stays in the inbox"
    );
    let third = say(&bench, &u3).await;
    assert!(seats(&third).contains(&queued_note(&u3, A, CLAUDE, 2)), "{:?}", seats(&third));

    let elsewhere = say(&bench, &on_b).await;
    started(&elsewhere, &on_b);
    let other_harness = say(&bench, &codex).await;
    started(&other_harness, &codex);
    let goal = bench.create_goal(json!({ "target": "src" })).await.expect("create a script goal");
    let (_, _, script, _) = goal_created(&goal);
    let opened = bench
        .apply(
            Actor::Client(A.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: script.clone(),
                opened: OpenedInfo {
                    external_session_id: String::new(),
                    cwd: "/projects/app".to_string(),
                    interactive: false,
                    boot_duration_ms: 3,
                    configs: Vec::new(),
                    process_alive: false,
                },
            }),
        )
        .await
        .expect("the script node opens");
    let script_turn = started(&opened, &script);
    assert!(script_turn.1.blocks.is_empty(), "the first script turn has no inbox blocks");
    assert!(seats(&opened).contains(&granted_note(&script, A, SCRIPT)));
    assert_eq!(running(&bench, A, "claude").await, 2, "claude on {A} stays at its capacity");
    assert_eq!(running(&bench, A, "script-engine").await, 1);

    let ended = finish_node(&bench, &node, node_turn).await;
    let u2_turn = started(&ended, &u2);
    assert!(turn_of(&ended, &u3).is_none(), "{u3} still waits");
    let freed = seats(&ended);
    assert!(
        freed.contains(&SeatNote::Released {
            key: CLAUDE.to_string(),
            client: A.to_string(),
            session_id: node.clone(),
            next: 2,
        }),
        "{freed:?}"
    );
    assert!(freed.contains(&granted_note(&u2, A, CLAUDE)), "{freed:?}");
    assert_eq!(status(&bench, &u2).await, (json!("running"), Value::Null));
    assert_eq!(status(&bench, &u3).await.0, json!("queued"));
    assert_eq!(
        bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", &u2).await,
        [[json!(0)]],
        "the woken session's backlog is its turn"
    );

    let ended = finish_chat(&bench, A, &u1, u1_turn).await;
    started(&ended, &u3);
    assert_eq!(running(&bench, A, "claude").await, 2);
    let ended = finish_chat(&bench, A, &u2, u2_turn).await;
    assert!(ended.effects.is_empty(), "nothing else waits: {:?}", ended.effects);
    assert_eq!(running(&bench, A, "claude").await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_a_session_that_ends_its_turn_with_a_backlog_goes_behind_the_queue() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-1-backlog").await;
    bench.set_capacities(&[(CLAUDE, A, 1)]);
    let u1 = user(&bench, A, "claude").await;
    let u2 = user(&bench, A, "claude").await;
    let u1_turn = started(&say(&bench, &u1).await, &u1);
    say(&bench, &u2).await;
    let backlog = say(&bench, &u1).await;
    assert_eq!(applied(&backlog).0, None, "a running session only queues the message");

    let ended = finish_chat(&bench, A, &u1, u1_turn).await;
    started(&ended, &u2);
    assert!(turn_of(&ended, &u1).is_none(), "{:?}", ended.effects);
    assert!(seats(&ended).contains(&queued_note(&u1, A, CLAUDE, 1)), "{:?}", seats(&ended));
    assert_eq!(status(&bench, &u1).await.0, json!("queued"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_stopping_a_queued_turn_takes_it_out_of_the_queue_for_good() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-1-cancel").await;
    bench.set_capacities(&[(CLAUDE, A, 1)]);
    let u1 = user(&bench, A, "claude").await;
    let u2 = user(&bench, A, "claude").await;
    let u3 = user(&bench, A, "claude").await;
    let u1_turn = started(&say(&bench, &u1).await, &u1);
    say(&bench, &u2).await;
    say(&bench, &u3).await;

    let stopped = cancel(&bench, &u2).await;
    assert_eq!(applied(&stopped).0, None);
    assert!(stopped.effects.is_empty(), "nothing runs to cancel: {:?}", stopped.effects);
    assert_eq!(
        seats(&stopped),
        [SeatNote::Cancelled {
            key: CLAUDE.to_string(),
            client: A.to_string(),
            session_id: u2.clone(),
            reason: "cancel".to_string(),
        }]
    );
    assert_eq!(status(&bench, &u2).await, (json!("ready"), Value::Null));

    let ended = finish_chat(&bench, A, &u1, u1_turn).await;
    started(&ended, &u3);
    assert!(turn_of(&ended, &u2).is_none(), "the stopped session is not woken: {:?}", ended.effects);
    assert_eq!(status(&bench, &u2).await, (json!("ready"), Value::Null));
    assert_eq!(bench.rows("SELECT COUNT(*) FROM turns WHERE session_id = ?1", &u2).await, [[json!(0)]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_closing_a_running_session_or_losing_its_process_frees_the_seat_when_its_turn_ends() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-1-close").await;
    bench.set_capacities(&[(CLAUDE, A, 1)]);
    let u1 = user(&bench, A, "claude").await;
    let u2 = user(&bench, A, "claude").await;
    let u3 = user(&bench, A, "claude").await;
    let u1_turn = started(&say(&bench, &u1).await, &u1);
    say(&bench, &u2).await;
    say(&bench, &u3).await;

    let closing = bench
        .control(SessionsCommand::Close {
            session_id: u1.clone(),
        })
        .await
        .expect("close the running chat");
    assert!(matches!(only_effect(&closing, A), SessionsEffect::Close { .. }), "{:?}", closing.effects);
    assert_eq!(status(&bench, &u1).await.0, json!("running"), "the seat is held until the client ends the turn");
    let closed = process_gone(&bench, &u1, u1_turn).await;
    let u2_turn = started(&closed, &u2);
    assert!(
        seats(&closed).contains(&SeatNote::Released {
            key: CLAUDE.to_string(),
            client: A.to_string(),
            session_id: u1.clone(),
            next: 2,
        }),
        "{:?}",
        seats(&closed)
    );
    assert_ne!(status(&bench, &u1).await.0, json!("running"));

    let died = process_gone(&bench, &u2, u2_turn).await;
    started(&died, &u3);
    assert_eq!(running(&bench, A, "claude").await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_a_raised_capacity_admits_the_queue_heads_in_order() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-1-admit").await;
    bench.set_capacities(&[(CLAUDE, A, 1)]);
    let u1 = user(&bench, A, "claude").await;
    let u2 = user(&bench, A, "claude").await;
    let u3 = user(&bench, A, "claude").await;
    started(&say(&bench, &u1).await, &u1);
    say(&bench, &u3).await;
    say(&bench, &u2).await;

    assert!(admit(&bench).await.effects.is_empty(), "no seat is free yet");
    bench.set_capacities(&[(CLAUDE, A, 2)]);
    let admitted = admit(&bench).await;
    started(&admitted, &u3);
    assert!(turn_of(&admitted, &u2).is_none(), "{:?}", admitted.effects);
    assert_eq!(seats(&admitted), [granted_note(&u3, A, CLAUDE)]);
    bench.set_capacities(&[(CLAUDE, A, 3)]);
    started(&admit(&bench).await, &u2);
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_a_script_node_waits_for_a_script_engine_seat_before_its_first_turn() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-1-script").await;
    bench.set_capacities(&[(SCRIPT, A, 1)]);
    let (_, _, first, _) = goal_created(&bench.create_goal(json!({ "target": "a" })).await.expect("first goal"));
    let (_, _, second, _) = goal_created(&bench.create_goal(json!({ "target": "b" })).await.expect("second goal"));
    let open = |session: String| {
        Command::Sessions(SessionsCommand::Opened {
            session_id: session,
            opened: OpenedInfo {
                external_session_id: String::new(),
                cwd: "/projects/app".to_string(),
                interactive: false,
                boot_duration_ms: 3,
                configs: Vec::new(),
                process_alive: false,
            },
        })
    };
    let opened = bench.apply(Actor::Client(A.to_string()), open(first.clone())).await.expect("open the first node");
    assert!(opened.effects.is_empty(), "the second node is still booting on the only seat: {:?}", opened.effects);
    assert_eq!(status(&bench, &first).await.0, json!("queued"));
    let opened = bench.apply(Actor::Client(A.to_string()), open(second.clone())).await.expect("open the second node");
    let (turn_id, input) = started(&opened, &first);
    assert!(turn_of(&opened, &second).is_none(), "{:?}", opened.effects);
    assert!(input.blocks.is_empty());
    let script = input.script.clone().expect("script input");
    assert_eq!(script["trigger_message"], Value::Null, "{script}");
    assert_eq!(script["turn_seq"], json!(1));
    assert_eq!(status(&bench, &second).await.0, json!("queued"));

    let ended = end_turn(&bench, &first, &turn_id, input, json!({ "state": "done", "summary": "a" })).await;
    let (_, input) = started(&ended, &second);
    assert_eq!(input.script.expect("script input")["inputs"], json!({ "target": "b" }));
    assert_eq!(
        bench.rows("SELECT trigger FROM turns WHERE session_id = ?1", &second).await,
        [[json!("instruction")]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_an_event_batch_waits_for_a_seat_with_its_events_pending() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-1-events").await;
    bench.set_capacities(&[(CLAUDE, B, 1)]);
    let router = router(&bench).await;
    let chat = user(&bench, B, "claude").await;
    let chat_turn = started(&say(&bench, &chat).await, &chat);

    let asked = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterMessage { text: "what came in?".to_string() })
        .await
        .expect("the Router takes the message");
    assert!(turn_of(&asked, &router).is_none(), "{:?}", asked.effects);
    assert_eq!(
        seats(&asked),
        [
            SeatNote::Hit {
                session_id: router.clone(),
                client: B.to_string(),
                key: CLAUDE.to_string(),
                source: "turn".to_string(),
                trigger: "event_batch".to_string(),
            },
            queued_note(&router, B, CLAUDE, 1),
        ]
    );
    assert_eq!(status(&bench, &router).await.0, json!("queued"));
    assert_eq!(
        bench.rows("SELECT state, consumed_turn_id FROM events WHERE source = ?1", "user").await,
        [[json!("pending"), Value::Null]]
    );

    let freed = finish_chat(&bench, B, &chat, chat_turn).await;
    let (turn_id, input) = started(&freed, &router);
    assert!(seats(&freed).contains(&granted_note(&router, B, CLAUDE)), "{:?}", seats(&freed));
    assert_eq!(input.blocks[0].content, json!({ "text": "what came in?" }));
    assert_eq!(bench.rows("SELECT trigger FROM turns WHERE id = ?1", &turn_id).await, [[json!("event_batch")]]);
    assert_eq!(
        bench.rows("SELECT state, consumed_turn_id FROM events WHERE source = ?1", "user").await,
        [[json!("delivered"), json!(turn_id)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_2_a_turn_that_ends_to_wait_for_a_person_frees_its_seat_at_once() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-2-wait").await;
    bench.set_capacities(&[(CLAUDE, A, 1)]);
    let asking = user(&bench, A, "claude").await;
    let waiting = user(&bench, A, "claude").await;
    let turn = started(&say(&bench, &asking).await, &asking);
    say(&bench, &waiting).await;

    let ended = finish_chat(&bench, A, &asking, turn).await;
    started(&ended, &waiting);
    assert_eq!(status(&bench, &asking).await.0, json!("ready"), "the asking session waits for its person in ready");
    assert_eq!(running(&bench, A, "claude").await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_2_a_taken_over_idle_workflow_session_holds_no_seat() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-2-held").await;
    bench.set_capacities(&[(CLAUDE, A, 1)]);
    let (_, node) = bench.chat_node("held").await;
    let chat = user(&bench, A, "claude").await;
    let other = user(&bench, A, "claude").await;
    let node_turn = started(&instruct(&bench, &node).await, &node);
    say(&bench, &chat).await;
    bench
        .control(SessionsCommand::Takeover {
            session_id: node.clone(),
        })
        .await
        .expect("the human takes the node over");
    assert_eq!(bench.session(&node).await["schedulable"], json!(0));

    let ended = bench.finish(A, &node, &node_turn.0, node_turn.1, "end_turn", None).await;
    let chat_turn = started(&ended, &chat);
    assert_eq!(status(&bench, &node).await.0, json!("ready"));
    let ended = finish_chat(&bench, A, &chat, chat_turn).await;
    assert!(ended.effects.is_empty());

    started(&say(&bench, &other).await, &other);
    let held = say(&bench, &node).await;
    assert!(seats(&held).contains(&queued_note(&node, A, CLAUDE, 1)), "a held session needs a seat only for a turn");
}
