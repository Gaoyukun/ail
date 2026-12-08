mod support;

use ail_engine::zones::orchestration::OrchestrationCommand;
use ail_engine::zones::sessions::{
    NewSession, Note, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings, StartBy,
};
use ail_engine::{Actor, Command, Outcome};
use ail_testkit::{contract_yaml, temp_dir};
use serde_json::{Value, json};

use support::{Bench, applied, inbox_ops, only_effect, ops, turn_effect};

const CLIENT: &str = "c1";
const NODE_CLIENT: &str = "c2";

fn idle_ms() -> i64 {
    let minutes = contract_yaml("harness/defs.yaml")["globals"]["idle_close_minutes"]
        .as_i64()
        .expect("globals.idle_close_minutes");
    minutes * 60_000
}

async fn chat(bench: &Bench, external_session_id: &str) -> String {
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
    let id = session_id.clone();
    opened(bench, &id, external_session_id).await;
    id
}

async fn opened(bench: &Bench, id: &str, external_session_id: &str) -> Outcome {
    client(
        bench,
        SessionsCommand::Opened {
            session_id: id.to_string(),
            opened: OpenedInfo {
                external_session_id: external_session_id.to_string(),
                cwd: "/sessions/chat".to_string(),
                interactive: true,
                boot_duration_ms: 2,
                configs: Vec::new(),
                process_alive: true,
            },
        },
    )
    .await
}

async fn client(bench: &Bench, command: SessionsCommand) -> Outcome {
    bench
        .apply(Actor::Client(CLIENT.to_string()), Command::Sessions(command))
        .await
        .expect("the client report is applied")
}

async fn human(bench: &Bench, command: SessionsCommand) -> Outcome {
    bench.apply(Actor::Human, Command::Sessions(command)).await.expect("the human command is applied")
}

async fn row(bench: &Bench, id: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT status, process_alive, idle_close_at, close_sent_at, error FROM sessions WHERE id = ?1",
            id,
        )
        .await
        .remove(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_idle_tick_closes_once_and_the_backlog_cold_starts_after_closed() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-idle-tick").await;
    let id = chat(&bench, "ext-1").await;
    let due = bench.now() + idle_ms();
    assert_eq!(row(&bench, &id).await, [json!("ready"), json!(1), json!(due), Value::Null, Value::Null]);
    assert_eq!(bench.next_deadline().await, Some(due));

    bench.clock.advance(due - 1 - bench.now());
    assert!(bench.tick().await.effects.is_empty(), "nothing is due yet");
    bench.clock.advance(1);
    let ticked = bench.tick().await;
    assert!(matches!(only_effect(&ticked, CLIENT), SessionsEffect::Close { .. }), "{:?}", ticked.effects);
    assert_eq!(ticked.effects[0].id, format!("fx_close_{id}-{due}"));
    assert_eq!(row(&bench, &id).await, [json!("ready"), json!(1), Value::Null, json!(due), Value::Null]);
    assert_eq!(bench.next_deadline().await, None, "a close in flight is not due again");
    bench.clock.advance(idle_ms());
    assert!(bench.tick().await.effects.is_empty(), "the tick does not close twice");

    let waiting = human(&bench, SessionsCommand::Message { session_id: id.clone(), text: "later".to_string() }).await;
    let (_, notes) = applied(&waiting);
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1)]));
    assert!(waiting.effects.is_empty(), "{:?}", waiting.effects);
    let closed = client(&bench, SessionsCommand::Closed { session_id: id.clone(), killed_pids: vec![41] }).await;
    let SessionsEffect::Open { resume, .. } = only_effect(&closed, CLIENT) else {
        panic!("the backlog cold-starts the session: {:?}", closed.effects);
    };
    assert_eq!(resume.as_deref(), Some("ext-1"));

    let refused = client(
        &bench,
        SessionsCommand::OpenFailed {
            session_id: id.clone(),
            code: "RESUME_UNSUPPORTED".to_string(),
            message: "the agent resumes nothing".to_string(),
        },
    )
    .await;
    let (_, notes) = applied(&refused);
    assert!(
        notes.iter().any(|note| matches!(note, Note::ResumeRequired { reason, .. } if reason.starts_with("RESUME_UNSUPPORTED"))),
        "{notes:?}"
    );
    assert_eq!(row(&bench, &id).await[0], json!("failed"));
}

async fn node_row(bench: &Bench, id: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT s.status, s.task_state, s.process_alive, \
             (SELECT COUNT(*) FROM session_inbox i WHERE i.session_id = s.id), \
             (SELECT COUNT(*) FROM journal j WHERE j.session_id = s.id AND j.kind = 'session.cold_start') \
             FROM sessions s WHERE s.id = ?1",
            id,
        )
        .await
        .remove(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_idle_held_backlog_stays_cold_until_an_input_can_start_a_turn() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-idle-held").await;
    let (_, id) = bench.chat_node("held").await;
    bench
        .seed(format!(
            "UPDATE sessions SET task_state = 'waiting', process_alive = 0, external_session_id = 'ext-node', wake_at = {} \
             WHERE id = '{id}'",
            bench.now()
        ))
        .await;

    let woken = bench.tick().await;
    assert!(woken.effects.is_empty(), "a held wake opens nothing: {:?}", woken.effects);
    assert_eq!(node_row(&bench, &id).await, [json!("ready"), json!("waiting"), json!(0), json!(1), json!(0)]);

    let posted = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: id.clone(),
                by: StartBy::ReportReply,
                origin_kind: "architect".to_string(),
                body: json!({ "text": "go on" }),
            }),
        )
        .await
        .expect("a report reply goes into a waiting node");
    let SessionsEffect::Open { resume, .. } = only_effect(&posted, NODE_CLIENT) else {
        panic!("an input that starts a turn cold-starts the node: {:?}", posted.effects);
    };
    assert_eq!(resume.as_deref(), Some("ext-node"));
    assert_eq!(
        node_row(&bench, &id).await,
        [json!("running"), json!("active"), json!(0), json!(2), json!(1)],
        "the input that starts the turn moves task_state before the cold start"
    );
    let (_, notes) = applied(&posted);
    assert!(
        notes.iter().any(|note| matches!(
            note,
            Note::SessionState { field, from, to, .. } if field == "task_state" && from == "waiting" && to == "active"
        )),
        "{notes:?}"
    );

    let reopened = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: id.clone(),
                opened: OpenedInfo {
                    external_session_id: "ext-node".to_string(),
                    cwd: "/projects/app".to_string(),
                    interactive: true,
                    boot_duration_ms: 2,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the resumed node is open");
    let (turn_id, input) = turn_effect(&reopened, NODE_CLIENT);
    let kinds: Vec<(&str, &str)> = input.blocks.iter().map(|b| (b.kind.as_str(), b.origin_kind.as_str())).collect();
    assert_eq!(kinds, [("system_info", "engine"), ("event_envelope", "architect")]);
    let trigger = bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn_id).await;
    assert_eq!(trigger, [[json!("report_reply")]], "the report reply names the turn, not the held wake before it");
    assert_eq!(node_row(&bench, &id).await, [json!("running"), json!("active"), json!(1), json!(0), json!(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_idle_router_events_wait_out_the_close_then_cold_start_it_when_due() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-idle-router").await;
    let created = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::Server,
                role: "official/router".to_string(),
                permissions: vec!["workspace_read".to_string(), "goal_manage".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: CLIENT.to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create the Router");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, CLIENT) else {
        panic!("creating the Router opens it: {:?}", created.effects);
    };
    let router = session_id.clone();
    opened(&bench, &router, "ext-router").await;
    bench.clock.advance(idle_ms());
    let closing = bench.tick().await;
    assert!(matches!(only_effect(&closing, CLIENT), SessionsEffect::Close { .. }), "{:?}", closing.effects);

    bench
        .orchestrate(
            Actor::Plugin("mail-watch".to_string()),
            OrchestrationCommand::EventEmit {
                kind: "external.notice".to_string(),
                summary: "new mail".to_string(),
                payload: None,
                goal_id: None,
                dedup_key: None,
            },
        )
        .await
        .expect("the plugin event is queued");
    assert_eq!(bench.next_deadline().await, None, "a Router with a close in flight is not due");
    let closed = client(&bench, SessionsCommand::Closed { session_id: router.clone(), killed_pids: Vec::new() }).await;
    assert!(closed.effects.is_empty(), "an event inside its window opens nothing: {:?}", closed.effects);

    let due = bench.next_deadline().await.expect("the cold Router's events come due");
    assert!(due > bench.now());
    bench.clock.advance(due - bench.now());
    let woken = bench.tick().await;
    let SessionsEffect::Open { resume, .. } = only_effect(&woken, CLIENT) else {
        panic!("due events cold-start the Router: {:?}", woken.effects);
    };
    assert_eq!(resume.as_deref(), Some("ext-router"));
    assert_eq!(bench.next_deadline().await, None, "an opening Router is not due again");

    let reopened = opened(&bench, &router, "ext-router").await;
    let (turn_id, input) = turn_effect(&reopened, CLIENT);
    assert!(
        input.blocks.iter().any(|b| b.kind == "event_envelope" && b.origin_kind == "plugin"),
        "{:?}",
        input.blocks
    );
    let (_, notes) = applied(&reopened);
    assert!(
        notes.iter().any(|note| matches!(note, Note::EventBatch { turn_id: batch, .. } if batch == turn_id)),
        "{notes:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_idle_without_an_external_session_id_fails_instead_of_opening_anew() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-idle-no-external").await;
    let id = chat(&bench, "").await;
    human(&bench, SessionsCommand::Close { session_id: id.clone() }).await;
    client(&bench, SessionsCommand::Closed { session_id: id.clone(), killed_pids: Vec::new() }).await;

    let sent = human(&bench, SessionsCommand::Message { session_id: id.clone(), text: "hello".to_string() }).await;
    assert!(sent.effects.is_empty(), "no new session is opened: {:?}", sent.effects);
    let (_, notes) = applied(&sent);
    assert!(notes.iter().any(|note| matches!(note, Note::ResumeRequired { .. })), "{notes:?}");
    let failed = row(&bench, &id).await;
    assert_eq!(failed[0], json!("failed"));
    assert!(failed[4].as_str().is_some_and(|e| e.contains("external_session_id")), "{failed:?}");
}
