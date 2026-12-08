mod support;

use ail_engine::zones::sessions::{
    NewSession, Note, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings, StartBy, TASK_STATE_CONFLICT,
    TurnInput,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, EngineError, Outcome};
use ail_store::{HotDb, StoreError};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{
    Bench, applied, end_turn, goal_created, inbox_ops, input_block, only_effect, opened, ops, script_input, tick_notes,
    transitions, turn_effect,
};

struct Node {
    workflow_id: String,
    id: String,
}

async fn exec(bench: &Bench, sql: &str, args: &[&str]) {
    let sql = sql.to_string();
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    bench
        .store
        .write(HotDb::Desk, move |tx| {
            tx.execute(&sql, rusqlite::params_from_iter(args.iter()))?;
            Ok::<_, StoreError>(())
        })
        .await
        .expect("write desk.db the way the owning module will");
}

async fn push_review(bench: &Bench, node: &Node) {
    exec(
        bench,
        "INSERT INTO reports (id, workflow_id, kind, created_at) VALUES ('r_' || ?1, ?1, 'R', 0)",
        &[node.workflow_id.as_str()],
    )
    .await;
    exec(
        bench,
        "INSERT INTO report_versions (report_id, version, kind, title, question, pushed_by_session, state, created_at) \
         VALUES ('r_' || ?1, 1, 'R', 'pick', 'which one?', ?2, 'waiting', 0)",
        &[node.workflow_id.as_str(), node.id.as_str()],
    )
    .await;
}

async fn withdraw_review(bench: &Bench, node: &Node) {
    exec(
        bench,
        "UPDATE report_versions SET state = 'withdrawn', withdrawn_reason = 'moot', resolved_at = 1 WHERE report_id = 'r_' || ?1",
        &[node.workflow_id.as_str()],
    )
    .await;
}

async fn post(bench: &Bench, session_id: &str, by: StartBy, text: &str) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: session_id.to_string(),
                by,
                origin_kind: "architect".to_string(),
                body: json!({ "text": text }),
            }),
        )
        .await
}

async fn terminate(bench: &Bench, session_id: &str) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Terminate {
                session_id: session_id.to_string(),
            }),
        )
        .await
}

async fn task_state(bench: &Bench, session_id: &str) -> Value {
    bench.rows("SELECT task_state FROM sessions WHERE id = ?1", session_id).await[0][0].clone()
}

async fn status(bench: &Bench, session_id: &str) -> Vec<Vec<Value>> {
    bench.rows("SELECT status, task_state FROM sessions WHERE id = ?1", session_id).await
}

async fn queued(bench: &Bench, session_id: &str) -> Value {
    bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", session_id).await[0][0].clone()
}

async fn trigger(bench: &Bench, turn_id: &str) -> Value {
    bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn_id).await[0][0].clone()
}

async fn wake_at(bench: &Bench, session_id: &str) -> Value {
    bench.rows("SELECT wake_at FROM sessions WHERE id = ?1", session_id).await[0][0].clone()
}

fn task_moves(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::SessionState {
                field, from, to, trigger, ..
            } if field == "task_state" => Some(format!("{from}->{to} by {trigger}")),
            _ => None,
        })
        .collect()
}

fn rejected(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::ReportRejected { code, .. } => Some(code.clone()),
            _ => None,
        })
        .collect()
}

fn by_name(by: StartBy) -> &'static str {
    match by {
        StartBy::ReportReply => "report_reply",
        StartBy::WorkflowSend => "workflow_send",
        StartBy::Revise => "revise",
    }
}

fn report(state: &str) -> Value {
    match state {
        "progress" => json!({ "state": "progress", "summary": "later", "wake_after_s": 30 }),
        "waiting" => json!({ "state": "waiting", "summary": "asked the human" }),
        "blocked" => json!({ "state": "blocked", "summary": "stuck", "reason": "the spec is silent" }),
        "done" => json!({ "state": "done", "summary": "checked" }),
        other => panic!("no report for {other}"),
    }
}

fn running(outcome: &Outcome) -> (String, TurnInput) {
    let (turn_id, input) = turn_effect(outcome, "c2");
    (turn_id.to_string(), input.clone())
}

async fn fresh_node(bench: &Bench) -> (Node, String, TurnInput) {
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, workflow_id, id, _) = goal_created(&created);
    let (turn, script) = opened(bench, &id).await;
    (Node { workflow_id, id }, turn, script_input(script))
}

async fn node_in(bench: &Bench, state: &str) -> Node {
    let (node, turn, input) = fresh_node(bench).await;
    let report = match state {
        "active" | "terminated" => report("progress"),
        "waiting" => {
            push_review(bench, &node).await;
            report("waiting")
        }
        other => report(other),
    };
    end_turn(bench, &node.id, &turn, input, report).await;
    if state == "terminated" {
        terminate(bench, &node.id).await.expect("terminate the node");
    }
    assert_eq!(status(bench, &node.id).await, [[json!("ready"), json!(state)]]);
    node
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_state_turn_start_cells() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-start").await;
    let cells = [
        ("active", StartBy::ReportReply, true),
        ("active", StartBy::WorkflowSend, true),
        ("active", StartBy::Revise, true),
        ("waiting", StartBy::ReportReply, true),
        ("waiting", StartBy::WorkflowSend, true),
        ("waiting", StartBy::Revise, false),
        ("blocked", StartBy::ReportReply, false),
        ("blocked", StartBy::WorkflowSend, true),
        ("blocked", StartBy::Revise, false),
        ("done", StartBy::ReportReply, false),
        ("done", StartBy::WorkflowSend, true),
        ("done", StartBy::Revise, true),
        ("terminated", StartBy::ReportReply, false),
        ("terminated", StartBy::WorkflowSend, false),
        ("terminated", StartBy::Revise, false),
    ];
    for (state, by, starts) in cells {
        let cell = format!("{state} x TurnStart by {}", by_name(by));
        let node = node_in(&bench, state).await;
        let result = post(&bench, &node.id, by, "go on").await;
        if starts {
            let outcome = result.unwrap_or_else(|err| panic!("{cell}: {err}"));
            let (turn, notes) = applied(&outcome);
            let (turn_id, input) = running(&outcome);
            assert_eq!(turn.as_deref(), Some(turn_id.as_str()), "{cell}");
            let moved: Vec<String> = match state {
                "active" => Vec::new(),
                _ => vec![format!("{state}->active by TurnStart")],
            };
            assert_eq!(task_moves(&notes), moved, "{cell}");
            assert_eq!(status(&bench, &node.id).await, [[json!("running"), json!("active")]], "{cell}");
            let kind = match by {
                StartBy::ReportReply => "report_reply",
                StartBy::WorkflowSend | StartBy::Revise => "instruction",
            };
            assert_eq!(trigger(&bench, &turn_id).await, json!(kind), "{cell}");
            assert_eq!(
                input.blocks,
                [input_block("event_envelope", "architect", "go on", json!({ "text": "go on" }))],
                "{cell}"
            );
            end_turn(&bench, &node.id, &turn_id, input, report("progress")).await;
        } else {
            let err = result.expect_err(&cell);
            assert_eq!(err.code, TASK_STATE_CONFLICT, "{cell}: {err}");
            let details = err.details.clone().unwrap_or_else(|| panic!("{cell}: the refusal names the cell"));
            assert_eq!(details["task_state"], json!(state), "{cell}");
            assert_eq!(details["event"], json!("TurnStart"), "{cell}");
            assert_eq!(details["by"], json!(by_name(by)), "{cell}");
            assert_eq!(task_state(&bench, &node.id).await, json!(state), "{cell}");
            assert_eq!(queued(&bench, &node.id).await, json!(0), "{cell}: nothing is queued");
        }
    }

    let node = node_in(&bench, "waiting").await;
    let human = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Post {
                session_id: node.id.clone(),
                by: StartBy::WorkflowSend,
                origin_kind: "human".to_string(),
                body: json!({ "text": "go on" }),
            }),
        )
        .await
        .expect_err("posting into a workflow session is the engine's");
    assert_eq!(human.code, AUTHZ_DENIED, "{human}");
    let not_object = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: node.id.clone(),
                by: StartBy::WorkflowSend,
                origin_kind: "architect".to_string(),
                body: json!("go on"),
            }),
        )
        .await
        .expect_err("the body is a JSON object");
    assert_eq!(not_object.code, ail_engine::INVALID_ARGUMENT, "{not_object}");
    assert_eq!(task_state(&bench, &node.id).await, json!("waiting"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_state_turn_end_cells() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-end").await;
    for (outcome, to) in [("progress", "active"), ("waiting", "waiting"), ("blocked", "blocked"), ("done", "done")] {
        let cell = format!("active x TurnEnd({outcome})");
        let (node, turn, input) = fresh_node(&bench).await;
        if outcome == "waiting" {
            push_review(&bench, &node).await;
        }
        let ended = end_turn(&bench, &node.id, &turn, input, report(outcome)).await;
        let (_, notes) = applied(&ended);
        assert!(rejected(&notes).is_empty(), "{cell}: {notes:?}");
        let moved: Vec<String> = match to {
            "active" => Vec::new(),
            _ => vec![format!("active->{to} by TurnEnd({outcome})")],
        };
        assert_eq!(task_moves(&notes), moved, "{cell}");
        assert_eq!(status(&bench, &node.id).await, [[json!("ready"), json!(to)]], "{cell}");
    }

    let (node, turn, input) = fresh_node(&bench).await;
    let ended = end_turn(&bench, &node.id, &turn, input, report("waiting")).await;
    let (_, notes) = applied(&ended);
    assert_eq!(rejected(&notes), ["WAITING_WITHOUT_REVIEW_REPORT"], "waiting needs a review report waiting for an answer");
    let (retry, input) = running(&ended);
    assert_eq!(status(&bench, &node.id).await, [[json!("running"), json!("active")]], "the first rejection bounces");
    let ended = end_turn(&bench, &node.id, &retry, input, report("waiting")).await;
    let (_, notes) = applied(&ended);
    assert_eq!(rejected(&notes), ["WAITING_WITHOUT_REVIEW_REPORT"]);
    assert_eq!(status(&bench, &node.id).await, [[json!("failed"), json!("active")]]);

    for state in ["waiting", "blocked", "done"] {
        let cell = format!("{state} x TurnEnd(progress)");
        let (node, turn, input) = fresh_node(&bench).await;
        exec(&bench, "UPDATE sessions SET task_state = ?2 WHERE id = ?1", &[node.id.as_str(), state]).await;
        let ended = end_turn(&bench, &node.id, &turn, input, report("progress")).await;
        let (_, notes) = applied(&ended);
        assert_eq!(rejected(&notes), [TASK_STATE_CONFLICT], "{cell}: {notes:?}");
        assert!(task_moves(&notes).is_empty(), "{cell}");
        assert_eq!(status(&bench, &node.id).await, [[json!("ready"), json!(state)]], "{cell}");
        assert_eq!(wake_at(&bench, &node.id).await, Value::Null, "{cell}: the refused report sets no wake");
        assert!(ended.effects.is_empty(), "{cell}: {:?}", ended.effects);
    }

    let (node, turn, input) = fresh_node(&bench).await;
    terminate(&bench, &node.id).await.expect("terminate mid-turn");
    let ended = end_turn(&bench, &node.id, &turn, input, report("done")).await;
    let (_, notes) = applied(&ended);
    assert_eq!(rejected(&notes), [TASK_STATE_CONFLICT], "terminated x TurnEnd(done): {notes:?}");
    assert!(task_moves(&notes).is_empty());
    assert_eq!(status(&bench, &node.id).await, [[json!("ready"), json!("terminated")]]);
    assert_eq!(
        bench.rows("SELECT state, closing_state FROM workflows WHERE id = ?1", &node.workflow_id).await,
        [[json!("terminated"), json!("none")]]
    );
    let refused = bench
        .rows("SELECT detail FROM journal WHERE kind = 'workflow.report_rejected' AND session_id = ?1", &node.id)
        .await;
    assert_eq!(refused.len(), 1, "{refused:?}");
    let detail: Value = serde_json::from_str(refused[0][0].as_str().expect("detail text")).expect("detail JSON");
    assert_eq!(detail["code"], json!(TASK_STATE_CONFLICT));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_state_terminate_cells() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-terminate").await;
    for (state, to) in [
        ("active", "terminated"),
        ("waiting", "terminated"),
        ("blocked", "terminated"),
        ("done", "done"),
        ("terminated", "terminated"),
    ] {
        let cell = format!("{state} x Terminate");
        let node = node_in(&bench, state).await;
        let outcome = terminate(&bench, &node.id).await.unwrap_or_else(|err| panic!("{cell}: {err}"));
        let (_, notes) = applied(&outcome);
        let moved: Vec<String> = match (state, to) {
            (_, "terminated") if state != "terminated" => vec![format!("{state}->terminated by Terminate")],
            _ => Vec::new(),
        };
        assert_eq!(task_moves(&notes), moved, "{cell}");
        assert!(outcome.effects.is_empty(), "{cell}: no turn runs, so nothing is cancelled: {:?}", outcome.effects);
        assert_eq!(task_state(&bench, &node.id).await, json!(to), "{cell}");
    }

    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, _, id, _) = goal_created(&created);
    let early = terminate(&bench, &id).await.expect("terminate a node that is still opening");
    assert_eq!(task_moves(&applied(&early).1), ["active->terminated by Terminate"]);
    let late = bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: id.clone(),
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
        .expect("the client reports the session open");
    assert_eq!(applied(&late).0, None, "a terminated node runs no first turn");
    assert!(late.effects.is_empty(), "{:?}", late.effects);
    assert_eq!(status(&bench, &id).await, [[json!("ready"), json!("terminated")]]);
    assert_eq!(bench.rows("SELECT COUNT(*) FROM turns WHERE session_id = ?1", &id).await, [[json!(0)]]);

    let human = bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::Terminate { session_id: id.clone() }))
        .await
        .expect_err("terminating is the engine's");
    assert_eq!(human.code, AUTHZ_DENIED, "{human}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_state_waiting_runs_a_workflow_send_and_settles_back_until_withdrawn() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-waiting").await;
    let (node, t1, input) = fresh_node(&bench).await;
    push_review(&bench, &node).await;
    let ended = end_turn(&bench, &node.id, &t1, input, report("waiting")).await;
    let (_, notes) = applied(&ended);
    assert_eq!(task_moves(&notes), ["active->waiting by TurnEnd(waiting)"]);
    assert_eq!(
        transitions(&notes),
        [
            "workflow running->waiting by report".to_string(),
            format!("goal running->waiting by workflow {} waiting", node.workflow_id),
        ]
    );
    assert!(ended.effects.is_empty(), "{:?}", ended.effects);

    let sent = post(&bench, &node.id, StartBy::WorkflowSend, "add a test").await.expect("send to the waiting node");
    let (turn, notes) = applied(&sent);
    assert_eq!(task_moves(&notes), ["waiting->active by TurnStart"], "the send runs at once");
    let (t2, input) = running(&sent);
    assert_eq!(turn.as_deref(), Some(t2.as_str()));
    assert_eq!(status(&bench, &node.id).await, [[json!("running"), json!("active")]]);

    let held = post(&bench, &node.id, StartBy::WorkflowSend, "and a doc").await.expect("send mid-turn");
    let (turn, notes) = applied(&held);
    assert_eq!(turn, None, "a send during a turn waits for it to end");
    assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1)]));
    assert!(held.effects.is_empty(), "{:?}", held.effects);

    let ended = end_turn(&bench, &node.id, &t2, input, report("waiting")).await;
    let (_, notes) = applied(&ended);
    assert_eq!(
        task_moves(&notes),
        ["active->waiting by TurnEnd(waiting)", "waiting->active by TurnStart"],
        "the review report is still waiting, so the turn settles back to waiting before the queued send starts"
    );
    let (t3, input) = running(&ended);
    assert_eq!(
        input.blocks,
        [input_block("event_envelope", "architect", "and a doc", json!({ "text": "and a doc" }))]
    );

    withdraw_review(&bench, &node).await;
    let ended = end_turn(&bench, &node.id, &t3, input, report("done")).await;
    let (_, notes) = applied(&ended);
    assert!(rejected(&notes).is_empty(), "{notes:?}");
    assert_eq!(task_moves(&notes), ["active->done by TurnEnd(done)"], "a withdrawn review report lets the report settle");
    assert_eq!(status(&bench, &node.id).await, [[json!("ready"), json!("done")]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_state_async_wakeups_wait_in_the_inbox_outside_active() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-hold").await;
    for (state, by) in [
        ("waiting", StartBy::ReportReply),
        ("blocked", StartBy::WorkflowSend),
        ("done", StartBy::Revise),
    ] {
        let (node, t1, input) = fresh_node(&bench).await;
        end_turn(&bench, &node.id, &t1, input, report("progress")).await;
        let wake = wake_at(&bench, &node.id).await.as_i64().expect("a pending wake");
        let sent = post(&bench, &node.id, StartBy::WorkflowSend, "one more pass").await.expect("send");
        let (t2, input) = running(&sent);
        if state == "waiting" {
            push_review(&bench, &node).await;
        }
        end_turn(&bench, &node.id, &t2, input, report(state)).await;
        assert_eq!(task_state(&bench, &node.id).await, json!(state));
        assert_eq!(wake_at(&bench, &node.id).await, json!(wake), "{state}: the wake is still pending");

        bench
            .backlog(&node.id, &[("call_return", "worker", json!({ "call_id": "call-1", "result": "ok" }))])
            .await;
        bench.clock.advance(wake - bench.now());
        let due = bench.tick().await;
        let notes = tick_notes(&due);
        assert!(due.effects.is_empty(), "{state}: async wakeups start no turn: {:?}", due.effects);
        assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1)]), "{state}");
        assert!(task_moves(&notes).is_empty(), "{state}: {notes:?}");
        assert_eq!(task_state(&bench, &node.id).await, json!(state));
        assert_eq!(queued(&bench, &node.id).await, json!(2), "{state}: both wakeups stay in the inbox");

        let started = post(&bench, &node.id, by, "resume").await.unwrap_or_else(|err| panic!("{state}: {err}"));
        let (_, notes) = applied(&started);
        assert_eq!(task_moves(&notes), [format!("{state}->active by TurnStart")]);
        assert_eq!(inbox_ops(&notes), ops(&[("enqueue", 1), ("deliver", 3)]), "{state}");
        let (t3, input) = running(&started);
        assert_eq!(
            input.blocks,
            [
                input_block("system_info", "worker", "call_return", json!({ "call_id": "call-1", "result": "ok" })),
                input_block("system_info", "engine", "wake", json!({ "wake_at": wake })),
                input_block("event_envelope", "architect", "resume", json!({ "text": "resume" })),
            ],
            "{state}: the held wakeups ride along, in inbox order"
        );
        let kind = match by {
            StartBy::ReportReply => "report_reply",
            StartBy::WorkflowSend | StartBy::Revise => "instruction",
        };
        assert_eq!(trigger(&bench, &t3).await, json!(kind), "{state}: the turn takes the kind of the entry that started it");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_state_terminate_cancels_the_turn_and_clears_what_would_restart_it() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-cleanup").await;
    let (node, t1, input) = fresh_node(&bench).await;
    end_turn(&bench, &node.id, &t1, input, report("progress")).await;
    let sent = post(&bench, &node.id, StartBy::WorkflowSend, "run the slow check").await.expect("send");
    let (t2, input) = running(&sent);
    post(&bench, &node.id, StartBy::WorkflowSend, "then this").await.expect("queue a send");
    let created = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::Session {
                    parent_session_id: node.id.clone(),
                },
                role: "reviewer".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: "c2".to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create a child session");
    let SessionsEffect::Open { session_id: child, .. } = only_effect(&created, "c2") else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    exec(
        &bench,
        "INSERT INTO sub_session_calls (id, parent_session_id, child_session_id, preset, state, created_at) \
         VALUES ('call_1', ?1, ?2, 'reviewer', 'pending', 0)",
        &[node.id.as_str(), child.as_str()],
    )
    .await;
    assert!(bench.next_deadline().await.is_some());

    let terminated = terminate(&bench, &node.id).await.expect("terminate mid-turn");
    let (_, notes) = applied(&terminated);
    assert_eq!(task_moves(&notes), ["active->terminated by Terminate"]);
    assert_eq!(inbox_ops(&notes), ops(&[("clear", 1)]));
    assert!(
        notes.contains(&Note::SubCall {
            call_id: "call_1".to_string(),
            parent_session_id: node.id.clone(),
            from: "pending".to_string(),
            to: "cancelled".to_string(),
        }),
        "{notes:?}"
    );
    assert_eq!(
        transitions(&notes),
        [
            "workflow running->terminated by Terminate".to_string(),
            format!("goal running->terminated by workflow {} terminated", node.workflow_id),
        ]
    );
    let SessionsEffect::Cancel { session_id, turn_id } = only_effect(&terminated, "c2") else {
        panic!("terminating cancels the running turn: {:?}", terminated.effects);
    };
    assert_eq!((session_id, turn_id), (&node.id, &t2));
    assert_eq!(queued(&bench, &node.id).await, json!(0));
    assert_eq!(wake_at(&bench, &node.id).await, Value::Null);
    assert_eq!(bench.next_deadline().await, None);
    assert_eq!(
        bench.rows("SELECT state, ended_at IS NOT NULL FROM sub_session_calls WHERE id = ?1", "call_1").await,
        [[json!("cancelled"), json!(1)]]
    );

    let ended = end_turn(&bench, &node.id, &t2, input, report("done")).await;
    let (_, notes) = applied(&ended);
    assert_eq!(rejected(&notes), [TASK_STATE_CONFLICT], "a turn that ends after Terminate does not settle");
    assert!(ended.effects.is_empty(), "nothing restarts: {:?}", ended.effects);
    assert_eq!(status(&bench, &node.id).await, [[json!("ready"), json!("terminated")]]);

    for by in [StartBy::ReportReply, StartBy::WorkflowSend, StartBy::Revise] {
        let err = post(&bench, &node.id, by, "again").await.expect_err("a terminated node takes no TurnStart");
        assert_eq!(err.code, TASK_STATE_CONFLICT, "{err}");
    }
    let again = terminate(&bench, &node.id).await.expect("terminating twice succeeds");
    assert!(applied(&again).1.is_empty(), "{:?}", again.reply);
    assert!(again.effects.is_empty(), "{:?}", again.effects);

    bench.clock.advance(120_000);
    let later = bench.tick().await;
    assert!(later.effects.is_empty(), "{:?}", later.effects);
    assert!(tick_notes(&later).is_empty());
    assert_eq!(bench.rows("SELECT COUNT(*) FROM turns WHERE session_id = ?1", &node.id).await, [[json!(2)]]);
}
