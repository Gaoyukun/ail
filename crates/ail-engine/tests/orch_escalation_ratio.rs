mod support;

use ail_engine::zones::orchestration::{ModuleDispatch, OrchestrationCommand, OrchestrationQuery, escalation_ratio};
use ail_engine::zones::sessions::{Note, SessionsEffect, TurnInput};
use ail_engine::{Actor, EffectAction, Engine, EngineError, Outcome, Query};
use ail_store::HotDb;
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, Daemon, dispatched, end_turn, goal_created, module, notes, opened, script_input, work};

const SCRIPT: &str = "core:harness:script-engine";
const BOARD_BYTES: usize = 16 * 1024;
const SNAPSHOT: &str = "goal.escalation_snapshot";

struct Node {
    workflow: String,
    session: String,
    turn: String,
    input: TurnInput,
}

impl Node {
    async fn end(&self, bench: &Bench, report: Value) -> Outcome {
        end_turn(bench, &self.session, &self.turn, self.input.clone(), report).await
    }

    async fn resume(&self, bench: &Bench, message: &str) -> Node {
        let sent = bench
            .orchestrate(Actor::Human, send(&self.workflow, message))
            .await
            .unwrap_or_else(|e| panic!("send to {}: {e}", self.workflow));
        let (turn, input) = turn_of(&sent, &self.session);
        Node {
            workflow: self.workflow.clone(),
            session: self.session.clone(),
            turn,
            input,
        }
    }
}

async fn started(bench: &Bench, dispatch: Result<Outcome, EngineError>) -> Node {
    let outcome = dispatch.expect("dispatch a child workflow");
    let (workflow, _, session) = dispatched(&outcome);
    let session = session.expect("the child starts at once");
    let (turn, script) = opened(bench, &session).await;
    Node {
        workflow,
        session,
        turn,
        input: script_input(script),
    }
}

fn turn_of(outcome: &Outcome, session: &str) -> (String, TurnInput) {
    outcome
        .effects
        .iter()
        .find_map(|effect| match &effect.action {
            EffectAction::Sessions(SessionsEffect::Turn { session_id, turn_id, input, .. }) if session_id == session => {
                Some((turn_id.clone(), input.clone()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no turn for {session}: {:?}", outcome.effects))
}

fn send(workflow_id: &str, message: &str) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowSend {
        workflow_id: workflow_id.to_string(),
        message: message.to_string(),
        node_id: None,
        interrupt: None,
        images: Vec::new(),
        idempotency_key: None,
    }
}

fn terminate(workflow_id: Option<&str>, goal_id: Option<&str>, reason: &str) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowTerminate {
        workflow_id: workflow_id.map(str::to_string),
        goal_id: goal_id.map(str::to_string),
        reason: reason.to_string(),
    }
}

fn architect_replace(goal_id: &str, adopt_children: Option<bool>) -> OrchestrationCommand {
    OrchestrationCommand::ArchitectReplace {
        goal_id: goal_id.to_string(),
        request: "take the goal over".to_string(),
        project: None,
        template: None,
        adopt_children,
        idempotency_key: None,
    }
}

fn replacing(old: &str, name: &str, adopt_children: Option<bool>) -> ModuleDispatch {
    let mut request = module(name);
    request.replaces = Some(old.to_string());
    request.adopt_children = adopt_children;
    request
}

fn blocked(reason: &str) -> Value {
    json!({ "state": "blocked", "summary": "stuck", "reason": reason })
}

fn done(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary })
}

fn stats(workers: i64, child: i64, ratio: Value, per_worker: Value, reasons: &[&str]) -> Value {
    json!({
        "worker_count": workers,
        "child_blocked_count": child,
        "escalated_blocked_count": reasons.len(),
        "blocked_escalation_ratio": ratio,
        "escalations_per_worker": per_worker,
        "reasons": reasons,
    })
}

async fn derived(bench: &Bench, goal_id: &str) -> Value {
    let goal_id = goal_id.to_string();
    bench
        .read(move |conn| escalation_ratio(conn, &goal_id))
        .await
        .expect("derive the escalation ratio")
}

async fn board(bench: &Bench, goal_id: &str, full: bool) -> Value {
    let query = OrchestrationQuery::Board {
        goal_id: Some(goal_id.to_string()),
        project: None,
        include_completed: true,
        full,
        max_bytes: BOARD_BYTES,
    };
    bench
        .store
        .read(HotDb::Desk, move |conn| Engine::query(conn, Actor::Human, Query::Orchestration(query)))
        .await
        .expect("board_view answers")
}

async fn snapshots(bench: &Bench, goal_id: &str) -> Vec<(String, Value)> {
    bench
        .rows(
            "SELECT summary, detail FROM journal WHERE goal_id || '/' || kind = ?1 ORDER BY id",
            &format!("{goal_id}/{SNAPSHOT}"),
        )
        .await
        .into_iter()
        .map(|row| {
            let summary = row[0].as_str().expect("a summary").to_string();
            let detail = serde_json::from_str(row[1].as_str().expect("a detail")).expect("a JSON detail");
            (summary, detail)
        })
        .collect()
}

fn snapshot_notes(notes: &[Note]) -> Vec<(String, Value)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::GoalEscalationSnapshot { goal_id, by_module } => Some((goal_id.clone(), by_module.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_8_module_escalation_ratio_spans_a_replaced_owner_and_matches_journal_and_board() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-8-ratio").await;
    bench.set_capacities(&[(SCRIPT, "c2", 32)]);
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (goal_id, architect, architect_session, _) = goal_created(&created);
    let (turn, script) = opened(&bench, &architect_session).await;
    let architect = Node {
        workflow: architect,
        session: architect_session,
        turn,
        input: script_input(script),
    };

    let m1 = started(&bench, bench.dispatch_module(&architect.session, module("M1")).await).await;
    let m2 = started(&bench, bench.dispatch_module(&architect.session, module("M2")).await).await;
    let w1 = started(&bench, bench.dispatch(&m1.session, work("implement", "entries")).await).await;
    let w2 = started(&bench, bench.dispatch(&m1.session, work("implement", "rounding")).await).await;
    w1.end(&bench, blocked("which currency rounding?")).await;
    w2.end(&bench, blocked("the ledger fixtures are missing")).await;

    let m1b = started(&bench, bench.dispatch_module(&architect.session, replacing(&m1.workflow, "M1", None)).await).await;
    for worker in [&w1, &w2] {
        assert_eq!(bench.workflow(&worker.workflow).await["parent_workflow_id"], json!(m1b.workflow));
    }
    let w3 = started(&bench, bench.dispatch(&m1b.session, work("implement", "ledger api")).await).await;
    let w4 = started(&bench, bench.dispatch(&m1b.session, work("implement", "reports")).await).await;
    w3.end(&bench, blocked("the ledger API needs a breaking change")).await;
    w4.end(&bench, done("reports ready")).await;
    m1b.end(&bench, blocked("M1 needs a new public ledger API")).await;

    let v1 = started(&bench, bench.dispatch(&m2.session, work("implement", "cards")).await).await;
    let v2 = started(&bench, bench.dispatch(&m2.session, work("implement", "refunds")).await).await;
    v1.end(&bench, done("cards ready")).await;
    v2.end(&bench, done("refunds ready")).await;
    m2.end(&bench, blocked("M2 needs the payment contract changed")).await;

    let expected = json!({ "by_module": {
        "M1": stats(4, 3, json!(1.0 / 3.0), json!(0.25), &["M1 needs a new public ledger API"]),
        "M2": stats(2, 0, Value::Null, json!(0.5), &["M2 needs the payment contract changed"]),
    }});
    let running = derived(&bench, &goal_id).await;
    assert_eq!(running, expected);
    assert_eq!(board(&bench, &goal_id, true).await["escalation"], expected, "board_view(goal_id) shows the snapshot");
    assert_eq!(board(&bench, &goal_id, false).await["escalation"], expected);
    assert!(snapshots(&bench, &goal_id).await.is_empty(), "a running Epic journals no snapshot");

    for worker in [&w1, &w2, &w3] {
        bench
            .orchestrate(Actor::Human, terminate(Some(&worker.workflow), None, "covered by the new API"))
            .await
            .expect("terminate a blocked worker");
    }
    m1b.resume(&bench, "the API change is approved; wrap up").await.end(&bench, done("M1 done")).await;
    m2.resume(&bench, "the contract change is approved; wrap up").await.end(&bench, done("M2 done")).await;
    let finished = architect.end(&bench, done("payments split")).await;
    assert_eq!(bench.goal(&goal_id).await["state"], json!("completed"));

    assert_eq!(snapshot_notes(&notes(&finished)), [(goal_id.clone(), expected["by_module"].clone())]);
    let journaled = snapshots(&bench, &goal_id).await;
    let [(summary, detail)] = journaled.as_slice() else {
        panic!("one snapshot is journaled: {journaled:?}");
    };
    assert_eq!(detail, &expected);
    assert_eq!(
        summary,
        &format!(
            "goal {goal_id} Module Owner blocked escalation: M1 escalated 1 of 3 child blocks over 4 workers; \
             M2 escalated 1 of 0 child blocks over 2 workers"
        )
    );
    assert_eq!(&board(&bench, &goal_id, true).await["escalation"], detail, "the Journal and board_view agree");
}

#[tokio::test(flavor = "multi_thread")]
async fn db_5_swaps_keep_scope_budgets_and_the_ratio_is_derived_from_events_only() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-db-5-derived").await;
    bench.set_capacities(&[(SCRIPT, "c2", 32)]);
    let router = Actor::Session(bench.router().await);
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (goal_id, _, architect, _) = goal_created(&created);
    let daemon = Daemon::new();
    daemon
        .report("research", done("surveyed"))
        .report("work", blocked("which currency rounding?"));

    let survey = bench.dispatch(&architect, work("research", "survey")).await.expect("explore");
    bench.drive(&daemon, &survey).await;
    bench.dispatch(&architect, work("implement", "schema")).await.expect("an execute worker");
    bench
        .dispatch(&architect, work("official/verify", "smoke"))
        .await
        .expect("an exempt verify worker");
    let (m1, _, m1_session) = dispatched(&bench.dispatch_module(&architect, module("M1")).await.expect("module M1"));
    bench.dispatch_module(&architect, module("M2")).await.expect("module M2");
    let entries = bench
        .dispatch(&m1_session.expect("the M1 owner has a session"), work("implement", "entries"))
        .await
        .expect("a worker in M1");
    bench.drive(&daemon, &entries).await;

    let top = bench.budget(&goal_id, None).await;
    assert_eq!(
        (top.explore.used, top.execute.used),
        (1, 3),
        "the architect and the exempt verify are not counted: {top:?}"
    );
    let inner = bench.budget(&goal_id, Some("M1")).await;
    assert_eq!(inner.execute.used, 1, "{inner:?}");

    let swapped = bench
        .dispatch_module(&architect, replacing(&m1, "M1", Some(false)))
        .await
        .expect("replace the M1 owner without its children");
    let (m1b, _, m1b_session) = dispatched(&swapped);
    let m1b_session = m1b_session.expect("the new M1 owner has a session");
    assert_eq!(bench.budget(&goal_id, Some("M1")).await, inner, "the module scope keeps used and limit");
    let (turn, script) = opened(&bench, &m1b_session).await;
    end_turn(&bench, &m1b_session, &turn, script_input(script), blocked("M1 needs a new public ledger API")).await;

    let top = bench.budget(&goal_id, None).await;
    assert_eq!(top.execute.used, 4, "the new owner is one more top-level child: {top:?}");
    let replaced = bench
        .orchestrate(router.clone(), architect_replace(&goal_id, Some(false)))
        .await
        .expect("replace the architect without its subtree");
    let (successor, ..) = dispatched(&replaced);
    assert_eq!(bench.workflow(&m1b).await["state"], json!("terminated"), "the old subtree is ended");
    assert_eq!(bench.workflow(&successor).await["parent_workflow_id"], Value::Null);
    assert_eq!(bench.budget(&goal_id, None).await, top, "the top-level scope keeps used and limit");
    assert_eq!(bench.budget(&goal_id, Some("M1")).await, inner);

    let expected = json!({ "by_module": {
        "M1": stats(1, 1, json!(1.0), json!(1.0), &["M1 needs a new public ledger API"]),
        "M2": stats(0, 0, Value::Null, Value::Null, &[]),
    }});
    assert_eq!(derived(&bench, &goal_id).await, expected);

    let ended = bench
        .orchestrate(router, terminate(None, Some(&goal_id), "payments are cancelled"))
        .await
        .expect("end the goal");
    assert_eq!(snapshot_notes(&notes(&ended)), [(goal_id.clone(), expected["by_module"].clone())]);
    let journaled = snapshots(&bench, &goal_id).await;
    let [(_, detail)] = journaled.as_slice() else {
        panic!("one snapshot is journaled when the Epic ends: {journaled:?}");
    };
    assert_eq!(detail, &expected);

    let goal = goal_id.clone();
    let rederived = bench
        .read(move |conn| {
            conn.execute_batch("DROP TRIGGER journal_append_only_delete; DELETE FROM journal;")?;
            escalation_ratio(conn, &goal)
        })
        .await
        .expect("clear the journal and derive again");
    assert_eq!(rederived, expected, "the ratio comes from workflows and events, not from what was journaled");
    assert_eq!(bench.count("journal").await, 0);
}
