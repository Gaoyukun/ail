mod support;

use ail_engine::zones::sessions::{
    HANDBACK_NO_DRIVER, NewSession, Note, Owner, SessionsCommand, SessionsEffect, Settings, StartBy, TASK_STATE_CONFLICT,
    TurnFailure, TurnInput,
};
use ail_engine::{Actor, Command, EngineError, INVALID_ARGUMENT, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, flip, flips, inbox_ops, input_block, only_effect, ops, tick_notes, transitions, turn_effect};

const NODE: &str = "c2";

async fn row(bench: &Bench, id: &str) -> Vec<Value> {
    bench.rows("SELECT schedulable, status, task_state FROM sessions WHERE id = ?1", id).await[0].clone()
}

async fn workflow(bench: &Bench, id: &str) -> Vec<Value> {
    bench.rows("SELECT state, fault_kind FROM workflows WHERE id = ?1", id).await[0].clone()
}

async fn turn_row(bench: &Bench, turn: &str) -> Vec<Value> {
    bench.rows("SELECT trigger, is_postmortem FROM turns WHERE id = ?1", turn).await[0].clone()
}

async fn queued(bench: &Bench, id: &str) -> Value {
    bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", id).await[0][0].clone()
}

async fn wake_at(bench: &Bench, id: &str) -> Value {
    bench.rows("SELECT wake_at FROM sessions WHERE id = ?1", id).await[0][0].clone()
}

fn rejected(notes: &[Note]) -> bool {
    notes.iter().any(|note| matches!(note, Note::ReportRejected { .. }))
}

fn progress() -> Option<Value> {
    Some(json!({ "state": "progress", "summary": "on it", "wake_after_s": 30 }))
}

async fn wake_now(bench: &Bench, id: &str) -> i64 {
    let at = bench.now();
    bench.seed(format!("UPDATE sessions SET wake_at = {at} WHERE id = '{id}'")).await;
    at
}

async fn instruct(bench: &Bench, id: &str, text: &str) -> (String, TurnInput) {
    bench.backlog(id, &[("instruction", "architect", json!({ "text": text }))]).await;
    wake_now(bench, id).await;
    let due = bench.tick().await;
    let (turn, input) = turn_effect(&due, NODE);
    (turn.to_string(), input.clone())
}

async fn takeover(bench: &Bench, id: &str) -> Result<Outcome, EngineError> {
    bench.control(SessionsCommand::Takeover { session_id: id.to_string() }).await
}

async fn handback(bench: &Bench, id: &str) -> Result<Outcome, EngineError> {
    bench.control(SessionsCommand::Handback { session_id: id.to_string() }).await
}

async fn reply(bench: &Bench, id: &str, text: &str) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: id.to_string(),
                by: StartBy::ReportReply,
                origin_kind: "human".to_string(),
                body: json!({ "report_id": "r_1", "action": "answer", "text": text }),
            }),
        )
        .await
}

fn human(text: &str) -> ail_engine::zones::sessions::InputBlock {
    input_block("user_message", "human", text, json!({ "text": text }))
}

fn answer(text: &str) -> ail_engine::zones::sessions::InputBlock {
    input_block("user_message", "human", text, json!({ "report_id": "r_1", "action": "answer", "text": text }))
}

async fn fail_turn(bench: &Bench, id: &str, turn_id: &str, input: TurnInput, alive: bool) -> Outcome {
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                failure: TurnFailure {
                    code: "AGENT_ERROR".to_string(),
                    message: "the agent crashed".to_string(),
                    reason: None,
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    duration_ms: Some(4),
                    process_alive: Some(alive),
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn failure is applied")
}

async fn closed(bench: &Bench, id: &str) -> Outcome {
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: id.to_string(),
                killed_pids: vec![41],
            }),
        )
        .await
        .expect("the client reports the old agent closed")
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_takeover_by_a_human_message_holds_engine_input_until_handback() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-talk").await;
    let (w, id) = bench.chat_node("talk").await;
    assert_eq!(row(&bench, &id).await, [json!(1), json!("ready"), json!("active")]);

    let first = bench.say(&id, "let me steer this").await;
    let (turn, notes) = applied(&first);
    assert_eq!(flips(&notes), flip(true, false, "human_message"));
    assert_eq!(
        transitions(&notes),
        ["workflow running->waiting by human_message", "goal running->waiting by workflow w_talk waiting"]
    );
    let (t1, input) = turn_effect(&first, NODE);
    assert_eq!(turn.as_deref(), Some(t1));
    assert_eq!(input.blocks, [human("let me steer this")]);
    assert_eq!(turn_row(&bench, t1).await, [json!("user_message"), json!(0)]);
    let (t1, input) = (t1.to_string(), input.clone());

    let ended = bench.finish(NODE, &id, &t1, input, "end_turn", None).await;
    let (_, notes) = applied(&ended);
    assert!(!rejected(&notes), "a chat turn carries no ail-report and is not judged: {notes:?}");
    assert!(ended.effects.is_empty(), "{:?}", ended.effects);
    assert_eq!(row(&bench, &id).await, [json!(0), json!("ready"), json!("active")], "the chat is over and the node is ready");
    assert_eq!(workflow(&bench, &w).await, [json!("waiting"), Value::Null]);

    bench.backlog(&id, &[("instruction", "architect", json!({ "text": "carry on" }))]).await;
    let woke = wake_now(&bench, &id).await;
    let due = bench.tick().await;
    assert_eq!(inbox_ops(&tick_notes(&due)), ops(&[("enqueue", 1)]), "engine input waits while a human holds the node");
    assert!(due.effects.is_empty(), "{:?}", due.effects);

    let second = bench.say(&id, "one more thing").await;
    let (_, notes) = applied(&second);
    assert!(flips(&notes).is_empty(), "{notes:?}");
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1), ("deliver", 1)]));
    let (t2, input) = turn_effect(&second, NODE);
    assert_eq!(input.blocks, [human("one more thing")], "only the human gets through");
    assert_eq!(queued(&bench, &id).await, json!(2));
    let (t2, input) = (t2.to_string(), input.clone());
    bench.finish(NODE, &id, &t2, input, "end_turn", None).await;

    let back = handback(&bench, &id).await.expect("hand the node back");
    let (turn, notes) = applied(&back);
    assert_eq!(flips(&notes), flip(false, true, "handback"));
    assert_eq!(inbox_ops(&notes), ops(&[("deliver", 2)]));
    assert_eq!(
        transitions(&notes),
        ["workflow waiting->running by handback", "goal waiting->running by workflow w_talk running"]
    );
    let (t3, input) = turn_effect(&back, NODE);
    assert_eq!(turn.as_deref(), Some(t3));
    assert_eq!(
        input.blocks,
        [
            input_block("event_envelope", "architect", "carry on", json!({ "text": "carry on" })),
            input_block("system_info", "engine", "wake", json!({ "wake_at": woke })),
        ],
        "the backlog goes in as one batch"
    );
    assert_eq!(turn_row(&bench, t3).await, [json!("instruction"), json!(0)], "the backlog drives the turn, not the handback");
    let (t3, input) = (t3.to_string(), input.clone());

    let judged = bench.finish(NODE, &id, &t3, input, "end_turn", progress()).await;
    assert!(!rejected(&applied(&judged).1));
    assert!(wake_at(&bench, &id).await.is_i64(), "the scheduled turn's report is judged again");
    assert_eq!(workflow(&bench, &w).await, [json!("running"), Value::Null]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_takeover_by_stop_and_by_the_control_port() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-stop").await;
    let (w, id) = bench.chat_node("stop").await;
    let (t1, input) = instruct(&bench, &id, "build it").await;

    let stopped = bench
        .control(SessionsCommand::Cancel { session_id: id.clone() })
        .await
        .expect("stop the turn");
    assert_eq!(flips(&applied(&stopped).1), flip(true, false, "cancel"));
    assert!(
        matches!(only_effect(&stopped, NODE), SessionsEffect::Cancel { turn_id, .. } if *turn_id == t1),
        "{:?}",
        stopped.effects
    );
    let ended = bench.finish(NODE, &id, &t1, input, "cancelled", None).await;
    assert!(!rejected(&applied(&ended).1));
    assert_eq!(row(&bench, &id).await, [json!(0), json!("ready"), json!("active")]);
    assert_eq!(workflow(&bench, &w).await, [json!("waiting"), Value::Null]);

    let (other_w, other) = bench.chat_node("port").await;
    let taken = takeover(&bench, &other).await.expect("take the node over");
    let (_, notes) = applied(&taken);
    assert_eq!(flips(&notes), flip(true, false, "takeover"));
    assert_eq!(
        transitions(&notes),
        ["workflow running->waiting by takeover", "goal running->waiting by workflow w_port waiting"]
    );
    assert!(taken.effects.is_empty(), "{:?}", taken.effects);
    let again = takeover(&bench, &other).await.expect("taking over a held node is a no-op");
    assert!(flips(&applied(&again).1).is_empty());
    assert_eq!(workflow(&bench, &other_w).await, [json!("waiting"), Value::Null]);

    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: "c1".to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create a user session");
    let SessionsEffect::Open { session_id: user, .. } = only_effect(&created, "c1") else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let user = user.clone();
    for refused in [takeover(&bench, &user).await, handback(&bench, &user).await] {
        let err = refused.expect_err("an owner = user session is never switched");
        assert_eq!(err.code, INVALID_ARGUMENT, "{err:?}");
    }
    assert_eq!(row(&bench, &user).await[0], json!(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_handback_with_a_driver_goes_back_to_ready_without_a_turn() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-driver").await;
    let later = bench.now() + 60_000;
    let cases: [(&str, &str, &str); 8] = [
        (
            "job",
            "INSERT INTO background_jobs (id, session_id, client, call_id, command, state, log_path, created_at, started_at) \
             VALUES ('j_{n}', '{s}', 'c2', 'call-1', 'cargo build', 'running', 'job-logs/j_{n}', 0, 0)",
            "running",
        ),
        (
            "review",
            "INSERT INTO reports (id, workflow_id, kind, created_at) VALUES ('r_{n}', '{w}', 'R', 0); \
             INSERT INTO report_versions (report_id, version, kind, title, question, state, created_at) \
             VALUES ('r_{n}', 1, 'R', 'pick one', 'A or B?', 'waiting', 0)",
            "running",
        ),
        ("wake", "UPDATE sessions SET wake_at = {later} WHERE id = '{s}'", "running"),
        (
            "call",
            "INSERT INTO sessions (id, owner, parent_session_id, role, permissions, harness, client, machine_set, interactive, \
             cwd, status, schedulable, process_alive, created_at) \
             VALUES ('s_{n}_child', 'session', '{s}', 'helper', '[]', 'claude', 'c2', '[]', 1, '/sessions/helper', 'running', 1, 1, 0); \
             INSERT INTO sub_session_calls (id, parent_session_id, child_session_id, preset, state, created_at) \
             VALUES ('call_{n}', '{s}', 's_{n}_child', 'helper', 'pending', 0)",
            "running",
        ),
        (
            "child",
            "INSERT INTO workflows (id, goal_id, project, parent_workflow_id, role_class, graph, intent, template, closing_mode, \
             budget_exempt, title, request, state, created_at) \
             VALUES ('w_{n}_child', 'g_{n}', 'app', '{w}', 'worker', 'execute', 'sub', 'tools/check-flow', 'none', 0, 'sub', '{}', \
             'running', 0)",
            "running",
        ),
        (
            "event",
            "INSERT INTO events (target_workflow_id, source, origin_kind, source_ref, kind, summary, bytes, state, created_at) \
             VALUES ('{w}', 'engine', 'engine', 'w_other', 'workflow.done', 'a child finished', 16, 'pending', 0)",
            "running",
        ),
        ("waiting", "UPDATE sessions SET task_state = 'waiting' WHERE id = '{s}'", "waiting"),
        ("blocked", "UPDATE sessions SET task_state = 'blocked' WHERE id = '{s}'", "blocked"),
    ];
    for (name, sql, state) in cases {
        let n = format!("drv_{name}");
        let (w, id) = bench.node(&n, "architect", &["workspace_read", "workflow_dispatch"]).await;
        takeover(&bench, &id).await.expect("take the node over");
        bench
            .seed(
                sql.replace("{n}", &n)
                    .replace("{s}", &id)
                    .replace("{w}", &w)
                    .replace("{later}", &later.to_string()),
            )
            .await;
        let back = handback(&bench, &id).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let (turn, notes) = applied(&back);
        assert_eq!(flips(&notes), flip(false, true, "handback"), "{name}");
        assert_eq!(turn, None, "{name}: handing back starts no turn");
        assert!(back.effects.is_empty(), "{name}: {:?}", back.effects);
        assert_eq!(row(&bench, &id).await[..2], [json!(1), json!("ready")], "{name}");
        assert_eq!(workflow(&bench, &w).await, [json!(state), Value::Null], "{name}: no driver_lost");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_handback_without_a_driver_is_refused_until_an_instruction_waits() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-nodriver").await;
    let (w, id) = bench.chat_node("idle").await;
    let chat = bench.say(&id, "stop here").await;
    let (t1, input) = turn_effect(&chat, NODE);
    let (t1, input) = (t1.to_string(), input.clone());
    let refused = handback(&bench, &id).await.expect_err("a chat turn is no driver");
    assert_eq!(refused.code, HANDBACK_NO_DRIVER, "{refused:?}");
    bench.finish(NODE, &id, &t1, input, "end_turn", None).await;

    let refused = handback(&bench, &id).await.expect_err("nothing would drive the node");
    assert_eq!(refused.code, HANDBACK_NO_DRIVER, "{refused:?}");
    assert_eq!(row(&bench, &id).await, [json!(0), json!("ready"), json!("active")], "the node stays taken over");
    assert_eq!(workflow(&bench, &w).await, [json!("waiting"), Value::Null], "the workflow stays waiting, no driver_lost");

    bench.backlog(&id, &[("instruction", "router", json!({ "text": "finish the docs" }))]).await;
    let back = handback(&bench, &id).await.expect("the queued instruction drives the node");
    let (_, notes) = applied(&back);
    assert_eq!(flips(&notes), flip(false, true, "handback"));
    assert_eq!(inbox_ops(&notes), ops(&[("deliver", 1)]));
    let (t2, input) = turn_effect(&back, NODE);
    assert_eq!(
        input.blocks,
        [input_block("event_envelope", "router", "finish the docs", json!({ "text": "finish the docs" }))]
    );
    assert_eq!(turn_row(&bench, t2).await, [json!("instruction"), json!(0)]);
    assert_eq!(workflow(&bench, &w).await, [json!("running"), Value::Null]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_takeover_leaves_done_and_terminated_sessions_alone() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-after").await;
    let (w, id) = bench.chat_node("after").await;
    let (t1, input) = instruct(&bench, &id, "write the summary").await;
    bench
        .finish(NODE, &id, &t1, input, "end_turn", Some(json!({ "state": "done", "summary": "written" })))
        .await;
    assert_eq!(row(&bench, &id).await, [json!(1), json!("ready"), json!("done")]);
    assert_eq!(workflow(&bench, &w).await, [json!("done"), Value::Null]);

    let chat = bench.say(&id, "why did you pick that?").await;
    let (_, notes) = applied(&chat);
    assert!(flips(&notes).is_empty(), "a finished node is not taken over: {notes:?}");
    assert!(transitions(&notes).is_empty(), "{notes:?}");
    let (t2, input) = turn_effect(&chat, NODE);
    assert_eq!(turn_row(&bench, t2).await, [json!("user_message"), json!(1)], "a postmortem turn");
    let (t2, input) = (t2.to_string(), input.clone());
    let ended = bench.finish(NODE, &id, &t2, input, "end_turn", None).await;
    let (_, notes) = applied(&ended);
    assert!(!rejected(&notes) && transitions(&notes).is_empty(), "{notes:?}");
    assert_eq!(row(&bench, &id).await, [json!(1), json!("ready"), json!("done")]);
    assert_eq!(workflow(&bench, &w).await, [json!("done"), Value::Null]);
    let err = takeover(&bench, &id).await.expect_err("there is nothing to take over");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err:?}");

    let (gone_w, gone) = bench.chat_node("gone").await;
    bench
        .seed(format!(
            "UPDATE sessions SET task_state = 'terminated' WHERE id = '{gone}'; \
             UPDATE workflows SET state = 'terminated', finished_at = 0 WHERE id = '{gone_w}'"
        ))
        .await;
    let chat = bench.say(&gone, "what happened?").await;
    assert!(flips(&applied(&chat).1).is_empty());
    let (t1, input) = turn_effect(&chat, NODE);
    assert_eq!(turn_row(&bench, t1).await, [json!("user_message"), json!(1)]);
    let (t1, input) = (t1.to_string(), input.clone());
    let ended = bench.finish(NODE, &gone, &t1, input, "end_turn", None).await;
    assert!(!rejected(&applied(&ended).1));
    assert_eq!(row(&bench, &gone).await, [json!(1), json!("ready"), json!("terminated")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_reply_goes_straight_in_and_restores_scheduling() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-reply").await;
    let (w, id) = bench.chat_node("reply").await;
    let chat = bench.say(&id, "wait for my answer").await;
    let (t1, input) = turn_effect(&chat, NODE);
    let (t1, input) = (t1.to_string(), input.clone());
    bench.finish(NODE, &id, &t1, input, "end_turn", None).await;
    bench.backlog(&id, &[("instruction", "architect", json!({ "text": "also update the docs" }))]).await;

    let answered = reply(&bench, &id, "go with B").await.expect("the report reply is taken");
    let (turn, notes) = applied(&answered);
    assert_eq!(flips(&notes), flip(false, true, "report_reply"));
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1), ("deliver", 2)]));
    assert_eq!(
        transitions(&notes),
        ["workflow waiting->running by TurnStart", "goal waiting->running by workflow w_reply running"]
    );
    let (t2, input) = turn_effect(&answered, NODE);
    assert_eq!(turn.as_deref(), Some(t2));
    assert_eq!(
        input.blocks,
        [
            input_block("event_envelope", "architect", "also update the docs", json!({ "text": "also update the docs" })),
            answer("go with B"),
        ],
        "the reply goes in with the backlog"
    );
    assert_eq!(row(&bench, &id).await, [json!(1), json!("running"), json!("active")]);
    let (t2, input) = (t2.to_string(), input.clone());
    let judged = bench.finish(NODE, &id, &t2, input, "end_turn", progress()).await;
    assert!(!rejected(&applied(&judged).1));
    assert!(wake_at(&bench, &id).await.is_i64(), "the turn after the reply is judged");
    assert_eq!(workflow(&bench, &w).await, [json!("running"), Value::Null]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_reply_during_a_chat_turn_waits_for_it_and_is_judged_after() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-midchat").await;
    let (_, id) = bench.chat_node("midchat").await;
    let chat = bench.say(&id, "hang on").await;
    let (t1, input) = turn_effect(&chat, NODE);
    let (t1, input) = (t1.to_string(), input.clone());

    let answered = reply(&bench, &id, "approved").await.expect("the report reply is taken");
    assert_eq!(flips(&applied(&answered).1), flip(false, true, "report_reply"));
    assert!(answered.effects.is_empty(), "one turn at a time: {:?}", answered.effects);

    let ended = bench.finish(NODE, &id, &t1, input, "end_turn", None).await;
    let (_, notes) = applied(&ended);
    assert!(!rejected(&notes), "the chat turn is still not judged: {notes:?}");
    let (t2, input) = turn_effect(&ended, NODE);
    assert_eq!(input.blocks, [answer("approved")]);
    assert_eq!(turn_row(&bench, t2).await, [json!("report_reply"), json!(0)]);
    let (t2, input) = (t2.to_string(), input.clone());
    let judged = bench.finish(NODE, &id, &t2, input, "end_turn", progress()).await;
    assert!(!rejected(&applied(&judged).1));
    assert!(wake_at(&bench, &id).await.is_i64());
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_reply_keeps_the_switch_of_failed_and_finished_sessions() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-unhealthy").await;
    let (_, broken) = bench.chat_node("broken").await;
    takeover(&bench, &broken).await.expect("take the node over");
    bench
        .seed(format!("UPDATE sessions SET status = 'failed', error = 'TURN_FAILED: boom' WHERE id = '{broken}'"))
        .await;
    let answered = reply(&bench, &broken, "go on").await.expect("the report reply is taken");
    let (_, notes) = applied(&answered);
    assert!(flips(&notes).is_empty(), "a failed session is not handed back: {notes:?}");
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1)]));
    assert!(answered.effects.is_empty(), "{:?}", answered.effects);
    assert_eq!(row(&bench, &broken).await[..2], [json!(0), json!("failed")]);
    assert_eq!(queued(&bench, &broken).await, json!(1), "the reply waits for the session to recover");

    let (_, gone) = bench.chat_node("ended").await;
    takeover(&bench, &gone).await.expect("take the node over");
    bench.seed(format!("UPDATE sessions SET task_state = 'terminated' WHERE id = '{gone}'")).await;
    let refused = reply(&bench, &gone, "thanks").await.expect_err("a terminated node takes no report reply");
    assert_eq!(refused.code, TASK_STATE_CONFLICT, "{refused:?}");
    assert_eq!(row(&bench, &gone).await[0], json!(0), "a session that left scheduling keeps its switch");
    assert_eq!(queued(&bench, &gone).await, json!(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_5_a_message_to_a_taken_over_failed_node_recovers_it_and_its_workflow_waits() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-5-revive").await;
    for alive in [true, false] {
        let name = format!("revive_{alive}");
        let (w, id) = bench.chat_node(&name).await;
        bench.seed(format!("UPDATE sessions SET external_session_id = 'ext-live' WHERE id = '{id}'")).await;
        let chat = bench.say(&id, "look at the parser").await;
        let (t1, input) = turn_effect(&chat, NODE);
        let (t1, input) = (t1.to_string(), input.clone());
        fail_turn(&bench, &id, &t1, input, alive).await;
        assert_eq!(row(&bench, &id).await, [json!(0), json!("failed"), json!("active")], "{name}");
        assert_eq!(workflow(&bench, &w).await, [json!("failed"), Value::Null], "{name}");

        let revived = bench.say(&id, "try again").await;
        let (turn, notes) = applied(&revived);
        assert_eq!(turn, None, "{name}: the agent is reopened before the chat turn");
        assert!(flips(&notes).is_empty(), "{name}: the node stays taken over: {notes:?}");
        assert_eq!(
            transitions(&notes),
            [
                "workflow failed->waiting by human_message".to_string(),
                format!("goal failed->waiting by workflow {w} waiting"),
            ],
            "{name}"
        );
        assert_eq!(workflow(&bench, &w).await, [json!("waiting"), Value::Null], "{name}");
        let opening = if alive {
            assert!(
                matches!(only_effect(&revived, NODE), SessionsEffect::Close { session_id } if *session_id == id),
                "{name}: the live agent is closed first: {:?}",
                revived.effects
            );
            assert_eq!(row(&bench, &id).await, [json!(0), json!("ready"), json!("active")], "{name}");
            closed(&bench, &id).await
        } else {
            revived
        };
        let SessionsEffect::Open { resume, .. } = only_effect(&opening, NODE) else {
            panic!("{name}: the node is cold-resumed: {:?}", opening.effects);
        };
        assert_eq!(resume.as_deref(), Some("ext-live"), "{name}");
        assert_eq!(row(&bench, &id).await, [json!(0), json!("running"), json!("active")], "{name}");
        assert_eq!(workflow(&bench, &w).await, [json!("waiting"), Value::Null], "{name}");

        let opened = bench.live_opened(NODE, &id).await;
        let (t2, input) = turn_effect(&opened, NODE);
        assert_eq!(input.blocks, [human("try again")], "{name}");
        assert_eq!(turn_row(&bench, t2).await, [json!("user_message"), json!(0)], "{name}");
        assert_eq!(workflow(&bench, &w).await, [json!("waiting"), Value::Null], "{name}");
    }
}
