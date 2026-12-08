mod support;

use ail_engine::zones::orchestration::OrchestrationCommand;
use ail_engine::zones::reports::{Carrier, REPORT_REVIEW_REQUIRES_LIVE_SESSION, ReportNote, ReportsCommand, ReportsReply};
use ail_engine::zones::sessions::{
    CLOSE_FAILED, CONFLICTING_REPORT_STATE, NewSession, Note, Owner, SessionsCommand, SessionsEffect, Settings, TurnInput,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{
    Bench, applied, dispatched, end_turn, goal_created, notes, only_effect, opened, script_input, turn_effect, work,
};

const PERMISSION_FORBIDDEN: &str = "PERMISSION_FORBIDDEN";

struct Node {
    workflow_id: String,
    id: String,
    turn: String,
    input: TurnInput,
}

async fn node(bench: &Bench) -> Node {
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, workflow_id, id, _) = goal_created(&created);
    let (turn, script) = opened(bench, &id).await;
    Node {
        workflow_id,
        id,
        turn,
        input: script_input(script),
    }
}

async fn worker(bench: &Bench, architect: &str, title: &str) -> Node {
    let dispatched_worker = bench.dispatch(architect, work("implement", title)).await.expect("dispatch a worker");
    let (workflow_id, _, id) = dispatched(&dispatched_worker);
    let id = id.expect("the worker has a session");
    let (turn, script) = opened(bench, &id).await;
    Node {
        workflow_id,
        id,
        turn,
        input: script_input(script),
    }
}

fn question(title: &str) -> String {
    json!({ "title": title, "ask": format!("{title}: which way?"), "question": "Which way?" }).to_string()
}

async fn review(bench: &Bench, session: &str, title: &str) -> Result<Outcome, EngineError> {
    let carrier = Carrier::Question(question(title));
    let command = ReportsCommand::Review {
        title: title.to_string(),
        carrier,
    };
    bench.apply(Actor::Session(session.to_string()), Command::Reports(command)).await
}

async fn present(bench: &Bench, session: &str, title: &str, html_path: &str) -> Result<Outcome, EngineError> {
    let command = ReportsCommand::Present {
        title: title.to_string(),
        html_path: html_path.to_string(),
        entry: "index.html".to_string(),
    };
    bench.apply(Actor::Session(session.to_string()), Command::Reports(command)).await
}

async fn withdraw(bench: &Bench, session: &str) -> Result<Outcome, EngineError> {
    bench
        .apply(Actor::Session(session.to_string()), Command::Reports(ReportsCommand::Withdraw))
        .await
}

async fn human(bench: &Bench, command: ReportsCommand) -> Result<Outcome, EngineError> {
    bench.apply(Actor::Human, Command::Reports(command)).await
}

fn answer(report_id: &str, version: i64, text: &str) -> ReportsCommand {
    ReportsCommand::Answer {
        report_id: report_id.to_string(),
        version,
        answer: text.to_string(),
    }
}

fn pushed(outcome: &Outcome) -> (String, i64, bool) {
    let Reply::Reports(ReportsReply::Pushed {
        report_id,
        version,
        dedup_hit,
        ..
    }) = &outcome.reply
    else {
        panic!("not a pushed report: {:?}", outcome.reply);
    };
    (report_id.clone(), *version, *dedup_hit)
}

fn resolved(outcome: &Outcome) -> Option<String> {
    let Reply::Reports(ReportsReply::Resolved { turn_id, .. }) = &outcome.reply else {
        panic!("not a resolved report: {:?}", outcome.reply);
    };
    turn_id.clone()
}

fn report_notes(outcome: &Outcome) -> Vec<ReportNote> {
    let all = match &outcome.reply {
        Reply::Reports(
            ReportsReply::Pushed { notes, .. }
            | ReportsReply::Withdrawn { notes, .. }
            | ReportsReply::Resolved { notes, .. }
            | ReportsReply::Shared { notes, .. },
        ) => notes.clone(),
        _ => notes(outcome),
    };
    all.into_iter()
        .filter_map(|note| match note {
            Note::Report(note) => Some(note),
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

fn refused(result: Result<Outcome, EngineError>, code: &str) -> EngineError {
    let err = match result {
        Ok(outcome) => panic!("expected {code}, got {:?}", outcome.reply),
        Err(err) => err,
    };
    assert_eq!(err.code, code, "{err}");
    err
}

async fn host(bench: &Bench, report_id: &str) -> Vec<Vec<Value>> {
    bench.rows("SELECT workflow_id, session_id, kind FROM reports WHERE id = ?1", report_id).await
}

async fn versions(bench: &Bench, report_id: &str) -> Vec<Vec<Value>> {
    bench
        .rows(
            "SELECT version, state, withdrawn_reason FROM report_versions WHERE report_id = ?1 ORDER BY version",
            report_id,
        )
        .await
}

async fn session_state(bench: &Bench, session_id: &str) -> (Value, Value) {
    let s = bench.session(session_id).await;
    (s["task_state"].clone(), s["schedulable"].clone())
}

async fn trigger(bench: &Bench, turn_id: &str) -> Value {
    bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn_id).await[0][0].clone()
}

async fn exec(bench: &Bench, sql: &str, session_id: &str) {
    assert_eq!(bench.execute(sql, session_id).await, 1, "{sql}");
}

fn reply_block(outcome: &Outcome, turn_id: &str) -> Value {
    let (effect_turn, input) = turn_effect(outcome, "c2");
    assert_eq!(effect_turn, turn_id);
    let [block] = input.blocks.as_slice() else {
        panic!("the reply is one block: {input:?}");
    };
    assert_eq!(block.origin_kind, "human", "{block:?}");
    block.content.clone()
}

async fn waiting_node(bench: &Bench, title: &str) -> (Node, String) {
    let n = node(bench).await;
    let (report_id, version, _) = pushed(&review(bench, &n.id, title).await.expect("the live node pushes a review"));
    assert_eq!(version, 1);
    let ended = end_turn(bench, &n.id, &n.turn, n.input.clone(), json!({ "state": "waiting", "summary": "asked" })).await;
    assert!(rejected(&notes(&ended)).is_empty(), "{:?}", notes(&ended));
    assert_eq!(session_state(bench, &n.id).await.0, json!("waiting"));
    (n, report_id)
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_1_reports_hang_on_workflow_and_kind_and_free_sessions_on_themselves() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-1-owner").await;
    let created = bench.create("Epic", None, "rebuild billing").await.expect("create the Epic");
    let (_, _, architect, _) = goal_created(&created);
    opened(&bench, &architect).await;
    let wf1 = worker(&bench, &architect, "schema").await;
    let wf2 = worker(&bench, &architect, "ledger").await;
    let goals = bench.count("goals").await;

    let one = pushed(&review(&bench, &wf1.id, "schema plan").await.expect("wf1 pushes"));
    let two = pushed(&review(&bench, &wf2.id, "ledger plan").await.expect("wf2 pushes"));
    assert_ne!(one.0, two.0, "two workflows of one goal, two reports");
    assert_eq!((one.1, one.2, two.1, two.2), (1, false, 1, false), "each counts from v1");
    assert_eq!(host(&bench, &one.0).await, [[json!(wf1.workflow_id), Value::Null, json!("R")]]);
    assert_eq!(host(&bench, &two.0).await, [[json!(wf2.workflow_id), Value::Null, json!("R")]]);

    let again = review(&bench, &wf1.id, "schema plan").await.expect("the same push again");
    assert_eq!(pushed(&again), (one.0.clone(), 1, true), "the same content keeps its version");
    assert!(
        matches!(report_notes(&again).as_slice(), [ReportNote::Pushed { dedup_hit: true, version: 1, .. }]),
        "{:?}",
        report_notes(&again)
    );

    withdraw(&bench, &wf1.id).await.expect("wf1 withdraws its review");
    human(
        &bench,
        ReportsCommand::Share {
            report_id: one.0.clone(),
            version: 1,
            token: Some("tok-e09-1".to_string()),
        },
    )
    .await
    .expect("share wf1 v1");
    assert_eq!(versions(&bench, &one.0).await, [[json!(1), json!("withdrawn"), json!("withdrawn_by_session")]]);
    assert_eq!(versions(&bench, &two.0).await, [[json!(1), json!("waiting"), Value::Null]], "wf2 is untouched");
    assert_eq!(
        bench.rows("SELECT share_token FROM report_versions WHERE report_id = ?1", &two.0).await,
        [[Value::Null]],
        "sharing wf1 shares nothing of wf2"
    );

    let user = bench.live_session(Owner::User, "c1").await;
    let mine = pushed(&review(&bench, &user, "free question").await.expect("a free session pushes"));
    assert_eq!(host(&bench, &mine.0).await, [[Value::Null, json!(user), json!("R")]]);
    assert_eq!(versions(&bench, &mine.0).await, [[json!(1), json!("waiting"), Value::Null]]);
    assert_eq!(bench.count("goals").await, goals, "no goal is made up for a free session");
    let said = bench.say(&user, "still chatting").await;
    assert!(applied(&said).0.is_some(), "the waiting review does not hold the free chat back");
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_2_a_presentation_never_withdraws_a_waiting_review() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-2-kinds").await;
    let n = node(&bench).await;
    let (review_id, ..) = pushed(&review(&bench, &n.id, "pick a schema").await.expect("push -R"));
    let shown = present(&bench, &n.id, "what was built", "reports/deck").await.expect("push -P");
    let (deck_id, version, _) = pushed(&shown);
    assert_ne!(deck_id, review_id);
    assert_eq!(version, 1);
    assert!(
        !report_notes(&shown).iter().any(|note| matches!(note, ReportNote::Withdrawn { .. })),
        "{:?}",
        report_notes(&shown)
    );
    assert_eq!(versions(&bench, &review_id).await, [[json!(1), json!("waiting"), Value::Null]]);
    assert_eq!(versions(&bench, &deck_id).await, [[json!(1), Value::Null, Value::Null]]);
    assert_eq!(host(&bench, &deck_id).await, [[json!(n.workflow_id), Value::Null, json!("P")]]);

    let next = pushed(&present(&bench, &n.id, "what was built", "reports/deck-2").await.expect("push -P v2"));
    assert_eq!((next.0.as_str(), next.1), (deck_id.as_str(), 2));
    assert_eq!(versions(&bench, &review_id).await, [[json!(1), json!("waiting"), Value::Null]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_3_answer_and_skip_restart_a_waiting_node_that_was_not_schedulable() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-3-reply").await;
    for skip in [false, true] {
        let (n, report_id) = waiting_node(&bench, if skip { "skip me" } else { "answer me" }).await;
        exec(&bench, "UPDATE sessions SET schedulable = 0 WHERE id = ?1", &n.id).await;
        let command = if skip {
            ReportsCommand::Skip {
                report_id: report_id.clone(),
                version: 1,
                reason: Some("not now".to_string()),
            }
        } else {
            answer(&report_id, 1, "take the first")
        };
        let outcome = human(&bench, command).await.expect("the reply is taken");
        let turn = resolved(&outcome).expect("the reply starts a turn");
        let content = reply_block(&outcome, &turn);
        assert_eq!(trigger(&bench, &turn).await, json!("report_reply"));
        assert_eq!(session_state(&bench, &n.id).await, (json!("active"), json!(1)), "skip {skip}");
        let state = if skip { "skipped" } else { "answered" };
        assert_eq!(versions(&bench, &report_id).await, [[json!(1), json!(state), Value::Null]]);
        assert!(
            report_notes(&outcome).contains(&ReportNote::Answered {
                report_id: report_id.clone(),
                version: 1,
                action: state.to_string(),
                schedulable_restored: true,
            }),
            "{:?}",
            report_notes(&outcome)
        );
        if skip {
            assert_eq!(content["notice"], json!("report_skipped"), "{content}");
            let text = content["text"].as_str().expect("a skip text");
            assert!(text.starts_with("report_skipped:") && text.ends_with("not now"), "{text}");
        } else {
            assert_eq!(content["text"], json!("take the first"), "{content}");
        }
        let twice = human(&bench, answer(&report_id, 1, "again")).await;
        refused(twice, INVALID_ARGUMENT);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_3_withdraw_supersede_and_workflow_end_settle_the_review() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-3-settle").await;
    let router = bench.router().await;

    let n = node(&bench).await;
    let (report_id, ..) = pushed(&review(&bench, &n.id, "maybe ask").await.expect("push -R"));
    let gone = withdraw(&bench, &n.id).await.expect("withdraw it in the same turn");
    assert!(
        report_notes(&gone).iter().any(|note| matches!(note,
            ReportNote::Withdrawn { reason, task_state, .. } if reason == "withdrawn_by_session" && task_state.as_deref() == Some("active"))),
        "{:?}",
        report_notes(&gone)
    );
    let ended = end_turn(&bench, &n.id, &n.turn, n.input.clone(), json!({ "state": "done", "summary": "decided alone" })).await;
    assert!(rejected(&notes(&ended)).is_empty(), "{:?}", notes(&ended));
    assert_eq!(session_state(&bench, &n.id).await.0, json!("done"));
    assert_eq!(versions(&bench, &report_id).await, [[json!(1), json!("withdrawn"), json!("withdrawn_by_session")]]);
    refused(withdraw(&bench, &n.id).await, REPORT_REVIEW_REQUIRES_LIVE_SESSION);
    let late = refused(review(&bench, &n.id, "one more").await, REPORT_REVIEW_REQUIRES_LIVE_SESSION);
    assert_eq!(late.details.as_ref().map(|d| d["task_state"].clone()), Some(json!("done")), "{late}");

    let m = node(&bench).await;
    let (report_id, ..) = pushed(&review(&bench, &m.id, "first ask").await.expect("push v1"));
    let second = review(&bench, &m.id, "second ask").await.expect("push v2");
    assert_eq!(pushed(&second), (report_id.clone(), 2, false));
    assert!(
        report_notes(&second).iter().any(|note| matches!(note,
            ReportNote::Withdrawn { version: 1, reason, .. } if reason == "superseded")),
        "{:?}",
        report_notes(&second)
    );
    end_turn(&bench, &m.id, &m.turn, m.input.clone(), json!({ "state": "waiting", "summary": "asked twice" })).await;
    assert_eq!(session_state(&bench, &m.id).await.0, json!("waiting"));
    assert_eq!(
        versions(&bench, &report_id).await,
        [[json!(1), json!("withdrawn"), json!("superseded")], [json!(2), json!("waiting"), Value::Null]]
    );

    let stopped = bench
        .orchestrate(
            Actor::Session(router),
            OrchestrationCommand::WorkflowTerminate {
                workflow_id: Some(m.workflow_id.clone()),
                goal_id: None,
                reason: "not needed".to_string(),
            },
        )
        .await
        .expect("terminate the waiting workflow");
    assert!(
        report_notes(&stopped).iter().any(|note| matches!(note,
            ReportNote::Withdrawn { version: 2, reason, task_state, .. }
                if reason == "workflow_terminated" && task_state.as_deref() == Some("terminated"))),
        "{:?}",
        report_notes(&stopped)
    );
    assert_eq!(session_state(&bench, &m.id).await.0, json!("terminated"), "the session stays terminated");
    assert_eq!(versions(&bench, &report_id).await[1], [json!(2), json!("withdrawn"), json!("workflow_terminated")]);
    refused(review(&bench, &m.id, "third ask").await, REPORT_REVIEW_REQUIRES_LIVE_SESSION);
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_3_a_failed_session_refuses_the_reply_and_the_review_keeps_waiting() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-3-failed").await;
    let (n, report_id) = waiting_node(&bench, "ask a broken node").await;
    exec(&bench, "UPDATE sessions SET status = 'failed', error = 'boom' WHERE id = ?1", &n.id).await;
    refused(human(&bench, answer(&report_id, 1, "go on")).await, INVALID_ARGUMENT);
    exec(&bench, "UPDATE sessions SET close_failed = 1, process_alive = 1 WHERE id = ?1", &n.id).await;
    refused(human(&bench, answer(&report_id, 1, "go on")).await, CLOSE_FAILED);
    assert_eq!(versions(&bench, &report_id).await, [[json!(1), json!("waiting"), Value::Null]]);
    assert_eq!(session_state(&bench, &n.id).await.0, json!("waiting"));
    refused(human(&bench, answer(&report_id, 2, "go on")).await, ail_engine::NOT_FOUND);
    refused(human(&bench, answer("r_none", 1, "go on")).await, ail_engine::NOT_FOUND);
    refused(
        bench
            .apply(Actor::Session(n.id.clone()), Command::Reports(answer(&report_id, 1, "myself")))
            .await,
        AUTHZ_DENIED,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_4_a_review_left_waiting_refuses_a_done_report() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-4-conflict").await;
    let n = node(&bench).await;
    let (report_id, ..) = pushed(&review(&bench, &n.id, "pick one").await.expect("push -R"));
    let ended = end_turn(&bench, &n.id, &n.turn, n.input.clone(), json!({ "state": "done", "summary": "done anyway" })).await;
    assert_eq!(rejected(&notes(&ended)), [CONFLICTING_REPORT_STATE]);
    assert_eq!(session_state(&bench, &n.id).await.0, json!("active"));
    assert_eq!(versions(&bench, &report_id).await, [[json!(1), json!("waiting"), Value::Null]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_5_a_presentation_waits_for_nobody_and_feedback_reaches_its_session() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-5-present").await;
    let n = node(&bench).await;
    let (deck_id, ..) = pushed(&present(&bench, &n.id, "the result", "reports/result").await.expect("push -P"));
    let ended = end_turn(&bench, &n.id, &n.turn, n.input.clone(), json!({ "state": "done", "summary": "shown" })).await;
    assert!(rejected(&notes(&ended)).is_empty(), "a presentation asks nothing back: {:?}", notes(&ended));
    assert_eq!(session_state(&bench, &n.id).await.0, json!("done"));
    assert_eq!(bench.workflow(&n.workflow_id).await["state"], json!("done"));

    let late = human(
        &bench,
        ReportsCommand::Feedback {
            report_id: deck_id.clone(),
            version: 1,
            text: "nice, but the totals are off".to_string(),
        },
    )
    .await
    .expect("feedback after the workflow is done");
    assert!(
        report_notes(&late).contains(&ReportNote::Answered {
            report_id: deck_id.clone(),
            version: 1,
            action: "feedback".to_string(),
            schedulable_restored: false,
        }),
        "{:?}",
        report_notes(&late)
    );
    assert_eq!(session_state(&bench, &n.id).await.0, json!("done"), "a post-mortem does not reopen the node");
    let logged = bench
        .rows("SELECT detail FROM journal WHERE kind = 'report.answered' AND session_id = ?1", &n.id)
        .await;
    let detail: Value = serde_json::from_str(logged[0][0].as_str().expect("a detail")).expect("JSON");
    assert_eq!(detail["postmortem"], json!(true), "{detail}");
    let kept = bench.rows("SELECT feedback FROM report_versions WHERE report_id = ?1", &deck_id).await;
    let kept: Value = serde_json::from_str(kept[0][0].as_str().expect("feedback")).expect("JSON");
    assert_eq!(kept[0]["text"], json!("nice, but the totals are off"), "{kept}");

    let m = node(&bench).await;
    let (live_deck, ..) = pushed(&present(&bench, &m.id, "progress so far", "reports/progress").await.expect("push -P"));
    end_turn(&bench, &m.id, &m.turn, m.input.clone(), json!({ "state": "progress", "summary": "later", "wake_after_s": 600 })).await;
    exec(&bench, "UPDATE sessions SET schedulable = 0 WHERE id = ?1", &m.id).await;
    let live = human(
        &bench,
        ReportsCommand::Feedback {
            report_id: live_deck.clone(),
            version: 1,
            text: "looks right".to_string(),
        },
    )
    .await
    .expect("feedback to a live node");
    let turn = resolved(&live).expect("the feedback starts a turn");
    assert_eq!(reply_block(&live, &turn)["text"], json!("looks right"));
    assert_eq!(session_state(&bench, &m.id).await, (json!("active"), json!(1)));
    refused(human(&bench, answer(&live_deck, 1, "an answer")).await, INVALID_ARGUMENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_7_sub_sessions_never_review_and_present_on_their_parents_host() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e09-7-child").await;
    let n = node(&bench).await;
    let user = bench.live_session(Owner::User, "c1").await;
    let child = |parent: &str, permission: &str| NewSession {
        owner: Owner::Session {
            parent_session_id: parent.to_string(),
        },
        role: "reporter".to_string(),
        permissions: vec![permission.to_string()],
        harness: "claude".to_string(),
        settings: Settings::default(),
        client: "c2".to_string(),
        project: None,
        cwd: None,
        machines: None,
    };
    let forbidden = bench
        .apply(Actor::Engine, Command::Sessions(SessionsCommand::Create(child(&n.id, "report_review"))))
        .await;
    refused(forbidden, PERMISSION_FORBIDDEN);

    for (parent, workflow, session) in [(&n.id, json!(n.workflow_id), Value::Null), (&user, Value::Null, json!(user))] {
        let created = bench
            .apply(Actor::Engine, Command::Sessions(SessionsCommand::Create(child(parent, "report_present"))))
            .await
            .expect("a reporter sub-session");
        let SessionsEffect::Open { session_id: reporter, .. } = only_effect(&created, "c2") else {
            panic!("creating a session opens it: {:?}", created.effects);
        };
        let reporter = reporter.clone();
        refused(review(&bench, &reporter, "may I ask").await, AUTHZ_DENIED);
        refused(withdraw(&bench, &reporter).await, AUTHZ_DENIED);
        let (deck, ..) = pushed(&present(&bench, &reporter, "the summary", "reports/summary").await.expect("push -P"));
        assert_eq!(host(&bench, &deck).await, [[workflow.clone(), session.clone(), json!("P")]]);
        assert_eq!(
            bench.rows("SELECT pushed_by_session FROM report_versions WHERE report_id = ?1", &deck).await,
            [[json!(reporter)]]
        );
    }
}
