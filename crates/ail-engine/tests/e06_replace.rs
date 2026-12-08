mod support;

use ail_engine::zones::orchestration::{
    Dispatch, GOAL_TERMINATED, ModuleDispatch, ORCHESTRATOR_CLOSED, OrchestrationCommand, OrchestrationReply,
    WORKFLOW_ALREADY_DONE,
};
use ail_engine::zones::sessions::{INVALID_REPORT, Note, SessionsCommand, SessionsEffect, TASK_STATE_CONFLICT};
use ail_engine::{AUTHZ_DENIED, Actor, EffectAction, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{
    Bench, Daemon, applied, dispatched, end_turn, flip, flips, goal_created, ids, module, notes, opened, script_input,
    tick_notes, transitions, turn_effect, work,
};

const TASK: &str = "261205-login";

fn refused(result: Result<Outcome, EngineError>) -> EngineError {
    match result {
        Ok(outcome) => panic!("expected a refusal, got {:?}", outcome.reply),
        Err(err) => err,
    }
}

fn wake_report() -> Value {
    json!({ "state": "progress", "summary": "waiting for my workers", "wake_after_s": 1800 })
}

fn done(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary })
}

fn architect_replace(goal_id: &str, request: &str, adopt_children: Option<bool>) -> OrchestrationCommand {
    OrchestrationCommand::ArchitectReplace {
        goal_id: goal_id.to_string(),
        request: request.to_string(),
        project: None,
        template: None,
        adopt_children,
        idempotency_key: None,
    }
}

fn replace_workflow(workflow_id: &str) -> OrchestrationCommand {
    OrchestrationCommand::ReplaceWorkflow {
        workflow_id: workflow_id.to_string(),
        request: None,
        template: None,
        adopt_children: None,
    }
}

fn terminate(workflow_id: Option<&str>, goal_id: Option<&str>, reason: &str) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowTerminate {
        workflow_id: workflow_id.map(str::to_string),
        goal_id: goal_id.map(str::to_string),
        reason: reason.to_string(),
    }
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

fn story_work(goal_id: &str, title: &str) -> Dispatch {
    let mut request = work("implement", title);
    request.goal_id = Some(goal_id.to_string());
    request
}

fn module_replacing(old: &str, name: &str, depends_on: Vec<String>, adopt_children: Option<bool>) -> ModuleDispatch {
    let mut request = module(name);
    request.replaces = Some(old.to_string());
    request.depends_on = depends_on;
    request.adopt_children = adopt_children;
    request
}

fn ended(outcome: &Outcome) -> (String, Option<String>, Vec<String>) {
    let Reply::Orchestration(OrchestrationReply::Terminated {
        goal_id,
        workflow_id,
        workflow_ids,
        ..
    }) = &outcome.reply
    else {
        panic!("not a termination: {:?}", outcome.reply);
    };
    (goal_id.clone(), workflow_id.clone(), workflow_ids.clone())
}

fn batches(notes: &[Note]) -> Vec<Vec<i64>> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::EventBatch { event_ids, .. } => Some(event_ids.clone()),
            _ => None,
        })
        .collect()
}

fn migrated(notes: &[Note]) -> Vec<(String, String, Vec<i64>)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::EventMigrated { from, to, event_ids } => Some((from.clone(), to.clone(), event_ids.clone())),
            _ => None,
        })
        .collect()
}

fn dropped(notes: &[Note]) -> Vec<(Vec<i64>, String, Option<String>)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::EventDropped {
                event_ids,
                reason,
                target,
            } => Some((event_ids.clone(), reason.clone(), target.clone())),
            _ => None,
        })
        .collect()
}

fn deadlocks(notes: &[Note]) -> Vec<(String, Vec<String>)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::GoalDeadlock { goal_id, workflows } => Some((goal_id.clone(), workflows.clone())),
            _ => None,
        })
        .collect()
}

fn cascades(notes: &[Note]) -> Vec<(String, Vec<String>)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::GoalCascadeTerminated { goal_id, workflows } => Some((goal_id.clone(), workflows.clone())),
            _ => None,
        })
        .collect()
}

fn faults(notes: &[Note]) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowFault { workflow_id, action, .. } => Some((workflow_id.clone(), action.clone())),
            _ => None,
        })
        .collect()
}

fn rejected(notes: &[Note]) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::ReportRejected { code, message, .. } => Some((code.clone(), message.clone())),
            _ => None,
        })
        .collect()
}

fn cancelled(outcome: &Outcome) -> Vec<(String, String)> {
    outcome
        .effects
        .iter()
        .filter_map(|effect| match &effect.action {
            EffectAction::Sessions(SessionsEffect::Cancel { session_id, turn_id }) => {
                Some((session_id.clone(), turn_id.clone()))
            }
            _ => None,
        })
        .collect()
}

async fn progress(bench: &Bench, session_id: &str, summary: &str) -> i64 {
    let outcome = bench
        .orchestrate(
            Actor::Session(session_id.to_string()),
            OrchestrationCommand::EventEmit {
                kind: "note.progress".to_string(),
                summary: summary.to_string(),
                payload: None,
                goal_id: None,
                dedup_key: None,
            },
        )
        .await
        .expect("the session event is accepted");
    let Reply::Orchestration(OrchestrationReply::EventQueued { event_id, .. }) = outcome.reply else {
        panic!("not a queued event: {:?}", outcome.reply);
    };
    event_id
}

async fn event(bench: &Bench, id: i64) -> (Value, Value, Value) {
    let mut rows = bench
        .rows("SELECT target_workflow_id, state, drop_reason FROM events WHERE id = ?1", &id.to_string())
        .await;
    assert_eq!(rows.len(), 1, "event {id}");
    let row = rows.remove(0);
    (row[0].clone(), row[1].clone(), row[2].clone())
}

async fn waits_on(bench: &Bench, workflow_id: &str) -> Vec<Vec<Value>> {
    bench
        .rows(
            "SELECT from_id FROM workflow_edges WHERE to_id = ?1 AND kind = 'depends_on' ORDER BY from_id",
            workflow_id,
        )
        .await
}

async fn journaled(bench: &Bench, goal_id: &str, kind: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT detail FROM journal WHERE goal_id || '/' || kind = ?1 ORDER BY id",
            &format!("{goal_id}/{kind}"),
        )
        .await
        .into_iter()
        .map(|row| serde_json::from_str(row[0].as_str().expect("a detail")).expect("JSON detail"))
        .collect()
}

fn sorted(value: &Value) -> Vec<String> {
    let mut items: Vec<String> = serde_json::from_value(value.clone()).expect("a list of ids");
    items.sort();
    items
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_6_a_taken_over_architect_keeps_new_events_pending_until_handback() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-6-held").await;
    let created = bench.create("Epic", None, "rebuild billing").await.expect("create the Epic");
    let (_, architect, architect_session, _) = goal_created(&created);
    let (t0, script0) = opened(&bench, &architect_session).await;
    let schema = bench
        .dispatch(&architect_session, work("implement", "schema"))
        .await
        .expect("dispatch a worker");
    let worker_session = dispatched(&schema).2.expect("the worker has a session");
    end_turn(&bench, &architect_session, &t0, script_input(script0), wake_report()).await;

    let taken = bench
        .control(SessionsCommand::Takeover {
            session_id: architect_session.clone(),
        })
        .await
        .expect("a person takes the architect over");
    assert_eq!(flips(&applied(&taken).1), flip(true, false, "takeover"));
    let held = progress(&bench, &worker_session, "schema drafted").await;
    let quiet = bench.advance_and_tick(10_000).await;
    assert!(batches(&tick_notes(&quiet)).is_empty(), "a taken-over architect gets no batch");
    assert!(quiet.effects.is_empty(), "nothing interrupts the person: {:?}", quiet.effects);
    assert_eq!(event(&bench, held).await, (json!(architect), json!("pending"), Value::Null));

    let back = bench
        .control(SessionsCommand::Handback {
            session_id: architect_session.clone(),
        })
        .await
        .expect("hand the architect back");
    let (_, back_notes) = applied(&back);
    assert_eq!(flips(&back_notes), flip(false, true, "handback"));
    assert_eq!(batches(&back_notes), [vec![held]], "the held event is the first thing the architect sees");
    assert_eq!(event(&bench, held).await.1, json!("delivered"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_6_replacing_the_architect_moves_its_queue_and_ending_the_goal_drops_it() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-6-moved").await;
    let router = Actor::Session(bench.router().await);
    let created = bench.create("Epic", None, "rebuild billing").await.expect("create the Epic");
    let (goal_id, old, old_session, _) = goal_created(&created);
    opened(&bench, &old_session).await;
    let schema = bench
        .dispatch(&old_session, work("implement", "schema"))
        .await
        .expect("dispatch a worker");
    let (schema_id, _, schema_session) = dispatched(&schema);
    let schema_session = schema_session.expect("the worker has a session");
    let held = progress(&bench, &schema_session, "schema drafted").await;
    assert_eq!(event(&bench, held).await.0, json!(old));

    let replaced = bench
        .orchestrate(router.clone(), architect_replace(&goal_id, "take billing over", None))
        .await
        .expect("the Router replaces the architect");
    let (new, state, new_session) = dispatched(&replaced);
    assert_eq!(state, "running");
    let new_session = new_session.expect("the new architect has a session");
    assert_eq!(migrated(&notes(&replaced)), [(old.clone(), new.clone(), vec![held])]);
    assert_eq!(event(&bench, held).await, (json!(new), json!("pending"), Value::Null));

    let (t1, script1) = opened(&bench, &new_session).await;
    end_turn(&bench, &new_session, &t1, script_input(script1), wake_report()).await;
    let due = bench.advance_and_tick(10_000).await;
    assert_eq!(batches(&tick_notes(&due)), [vec![held]], "the new architect consumes the moved event");
    let (batch_turn, _) = turn_effect(&due, "c2");
    let batch_turn = batch_turn.to_string();

    let late = progress(&bench, &schema_session, "schema reviewed").await;
    let denied = refused(
        bench
            .orchestrate(Actor::Session(new_session.clone()), terminate(None, Some(&goal_id), "give up"))
            .await,
    );
    assert_eq!(denied.code, AUTHZ_DENIED, "{denied}");
    let stopped = bench
        .orchestrate(router.clone(), terminate(None, Some(&goal_id), "billing is cancelled"))
        .await
        .expect("the Router ends the goal");
    assert_eq!(ended(&stopped), (goal_id.clone(), None, ids(&[&schema_id, &new])));
    let stop_notes = notes(&stopped);
    assert_eq!(cascades(&stop_notes), [(goal_id.clone(), ids(&[&schema_id, &new]))]);
    assert_eq!(
        dropped(&stop_notes),
        [(vec![late], GOAL_TERMINATED.to_string(), Some(new.clone()))],
        "every pending event of the goal is dropped"
    );
    assert_eq!(event(&bench, late).await, (json!(new), json!("dropped"), json!(GOAL_TERMINATED)));
    assert_eq!(event(&bench, held).await.1, json!("delivered"), "a consumed event stays consumed");
    assert_eq!(cancelled(&stopped), [(new_session.clone(), batch_turn)], "the batch turn is cancelled");
    let goal = bench.goal(&goal_id).await;
    assert_eq!(
        (&goal["state"], &goal["explicitly_terminated"], &goal["pending_handoffs"]),
        (&json!("terminated"), &json!(1), &json!(0))
    );
    for id in [&old, &schema_id, &new] {
        assert_eq!(bench.workflow(id).await["state"], json!("terminated"), "{id}");
    }
    assert_eq!(bench.session(&new_session).await["task_state"], json!("terminated"));
    assert_eq!(journaled(&bench, &goal_id, "goal.cascade_terminated").await.len(), 1);

    let again = bench
        .orchestrate(router, terminate(None, Some(&goal_id), "billing is cancelled"))
        .await
        .expect("ending an ended goal again succeeds");
    assert_eq!(ended(&again), (goal_id.clone(), None, Vec::new()));
    assert!(notes(&again).is_empty() && again.effects.is_empty(), "{:?}", again);
    assert_eq!(journaled(&bench, &goal_id, "goal.cascade_terminated").await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_4_architect_replace_adopts_the_subtree_and_the_old_architect_stays_dead() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-4-adopt").await;
    bench.set_capacities(&[("core:harness:script-engine", "c2", 8)]);
    let router = Actor::Session(bench.router().await);
    let daemon = Daemon::new();
    let created = bench.create("Epic", None, "rebuild billing").await.expect("create the Epic");
    let (goal_id, old, old_session, _) = goal_created(&created);
    let (t0, _) = opened(&bench, &old_session).await;
    let schema = bench
        .dispatch(&old_session, work("implement", "schema"))
        .await
        .expect("a top worker");
    let (schema_id, _, schema_session) = dispatched(&schema);
    let schema_session = schema_session.expect("the worker has a session");
    let ledger = bench.dispatch_module(&old_session, module("ledger")).await.expect("a module owner");
    let (ledger_id, ..) = dispatched(&ledger);
    let broken = bench
        .execute(
            "UPDATE workflows SET state = 'failed', fault_kind = 'driver_lost', fault_reason = 'the client went away', \
             fault_at = 1 WHERE id = ?1",
            &old,
        )
        .await;
    assert_eq!(broken, 1);

    let replaced = bench
        .orchestrate(router.clone(), architect_replace(&goal_id, "take billing over", Some(true)))
        .await
        .expect("the Router replaces the failed architect");
    let (new, state, new_session) = dispatched(&replaced);
    assert_eq!(state, "running");
    let new_session = new_session.expect("the new architect has a session");
    let swap_notes = notes(&replaced);
    assert!(
        transitions(&swap_notes).contains(&"workflow failed->terminated by replaced".to_string()),
        "{swap_notes:?}"
    );
    assert_eq!(faults(&swap_notes), [(old.clone(), "cleared".to_string())]);
    assert_eq!(cancelled(&replaced), [(old_session.clone(), t0)], "the old architect's turn is cancelled");
    let was = bench.workflow(&old).await;
    assert_eq!(
        (&was["state"], &was["replaced"], &was["fault_kind"]),
        (&json!("terminated"), &json!(1), &Value::Null)
    );
    assert!(was["finished_at"].is_i64(), "{was}");
    assert_eq!(bench.session(&old_session).await["task_state"], json!("terminated"));
    let now = bench.workflow(&new).await;
    assert_eq!(
        (&now["replaces_workflow_id"], &now["role_class"], &now["project"], &now["parent_workflow_id"]),
        (&json!(old), &json!("architect"), &json!("app"), &Value::Null)
    );
    assert_eq!((&now["title"], &now["request"]), (&was["title"], &json!("take billing over")));
    for child in [&schema_id, &ledger_id] {
        assert_eq!(bench.workflow(child).await["parent_workflow_id"], json!(new), "{child}");
    }
    let swaps = journaled(&bench, &goal_id, "workflow.replaced").await;
    let [swap] = swaps.as_slice() else {
        panic!("one replacement is journaled: {swaps:?}");
    };
    assert_eq!(
        (&swap["replaces"], &swap["adopt_children"], &swap["cascaded"]),
        (&json!(old), &json!(true), &json!([]))
    );
    let mut children = vec![schema_id.clone(), ledger_id.clone()];
    children.sort();
    assert_eq!(sorted(&swap["adopted"]), children);

    let story = bench.create("Story", None, "tidy logs").await.expect("create a Story");
    let (story_goal, ..) = goal_created(&story);
    let rows = bench.count("workflows").await;
    let woken = refused(bench.orchestrate(Actor::Human, send(&old, "wake up")).await);
    assert_eq!(woken.code, TASK_STATE_CONFLICT, "{woken}");
    assert!(woken.message.contains("replaced"), "{woken}");
    let stale = refused(bench.orchestrate(Actor::Human, replace_workflow(&old)).await);
    assert_eq!(stale.code, INVALID_ARGUMENT, "{stale}");
    assert!(stale.message.contains(&new), "only the latest architect is replaced: {stale}");
    let second = refused(bench.dispatch(&new_session, work("architect", "a second architect")).await);
    assert_eq!(second.code, INVALID_ARGUMENT, "{second}");
    let by_worker = refused(
        bench
            .orchestrate(Actor::Session(schema_session.clone()), architect_replace(&goal_id, "me instead", None))
            .await,
    );
    assert_eq!(by_worker.code, AUTHZ_DENIED, "{by_worker}");
    let not_epic = refused(bench.orchestrate(router.clone(), architect_replace(&story_goal, "plan it", None)).await);
    assert_eq!(not_epic.code, INVALID_ARGUMENT, "{not_epic}");
    assert_eq!(bench.count("workflows").await, rows, "refusals write no row");
    assert_eq!(bench.workflow(&old).await["state"], json!("terminated"));

    let (t1, script1) = opened(&bench, &new_session).await;
    let early = end_turn(&bench, &new_session, &t1, script_input(script1), done("billing rebuilt")).await;
    let rejections = rejected(&notes(&early));
    let [(code, message)] = rejections.as_slice() else {
        panic!("one rejection: {rejections:?}");
    };
    assert_eq!(code, INVALID_REPORT);
    assert!(message.contains(&schema_id) && message.contains(&ledger_id), "{message}");
    assert_ne!(bench.workflow(&new).await["state"], json!("done"));
    let (t2, input2) = turn_effect(&early, "c2");
    let (t2, input2) = (t2.to_string(), input2.clone());
    assert_eq!(input2.blocks[0].origin_kind, "engine", "the early done is bounced: {:?}", input2.blocks);

    daemon.report("work", done("schema ready"));
    daemon.report("module-owner", done("ledger owned"));
    bench.drive(&daemon, &schema).await;
    bench.drive(&daemon, &ledger).await;
    for child in [&schema_id, &ledger_id] {
        assert_eq!(bench.workflow(child).await["state"], json!("done"), "{child}");
    }
    let finished = end_turn(&bench, &new_session, &t2, input2, done("billing rebuilt")).await;
    assert!(rejected(&notes(&finished)).is_empty(), "{:?}", notes(&finished));
    assert_eq!(bench.workflow(&new).await["state"], json!("done"));
    assert_eq!(bench.goal(&goal_id).await["state"], json!("completed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_4_module_owner_replacement_refuses_pending_and_cycles_and_rewires_otherwise() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-4-module").await;
    let created = bench.create("Epic", None, "split payments").await.expect("create the Epic");
    let (goal_id, _, architect_session, _) = goal_created(&created);
    let (ledger, _, ledger_session) = dispatched(
        &bench
            .dispatch_module(&architect_session, module("ledger"))
            .await
            .expect("module owner ledger"),
    );
    let ledger_session = ledger_session.expect("the ledger owner runs");
    let mut after = module("billing");
    after.depends_on = ids(&[&ledger]);
    let (billing, billing_state, _) =
        dispatched(&bench.dispatch_module(&architect_session, after).await.expect("module owner billing"));
    assert_eq!(billing_state, "pending");
    let (schema, ..) = dispatched(
        &bench
            .dispatch(&architect_session, work("implement", "schema"))
            .await
            .expect("a running top worker"),
    );
    let (entries, _, entries_session) = dispatched(
        &bench
            .dispatch(&ledger_session, work("implement", "entries"))
            .await
            .expect("a module worker"),
    );
    let entries_session = entries_session.expect("the module worker runs");
    let held = progress(&bench, &entries_session, "entries drafted").await;
    assert_eq!(event(&bench, held).await.0, json!(ledger));
    let rows = bench.count("workflows").await;

    let cases = [
        ("an adopting replacement left pending", module_replacing(&ledger, "ledger", ids(&[&schema]), None), "pending"),
        ("a rewired cycle", module_replacing(&ledger, "ledger", ids(&[&billing]), Some(false)), "cycle"),
        ("a dependency on itself", module_replacing(&ledger, "ledger", ids(&[&ledger]), None), "cannot depend"),
    ];
    for (what, request, needle) in cases {
        let err = refused(bench.dispatch_module(&architect_session, request).await);
        assert_eq!(err.code, INVALID_ARGUMENT, "{what}: {err}");
        assert!(err.message.contains(needle), "{what}: {err}");
        assert_eq!(err.details.as_ref().map(|d| &d["replaces"]), Some(&json!(ledger)), "{what}: {err:?}");
    }
    let mut lone = module("audit");
    lone.adopt_children = Some(true);
    let lone = refused(bench.dispatch_module(&architect_session, lone).await);
    assert_eq!(lone.code, INVALID_ARGUMENT, "adopt_children without replaces: {lone}");
    assert_eq!(bench.count("workflows").await, rows, "refusals write no row");
    let kept = bench.workflow(&ledger).await;
    assert_eq!((&kept["state"], &kept["replaced"]), (&json!("running"), &json!(0)));
    assert_eq!(bench.workflow(&entries).await["parent_workflow_id"], json!(ledger));
    assert_eq!(event(&bench, held).await, (json!(ledger), json!("pending"), Value::Null));
    assert_eq!(waits_on(&bench, &billing).await, [[json!(ledger)]]);

    let adopted = bench
        .dispatch_module(&architect_session, module_replacing(&ledger, "ledger", Vec::new(), None))
        .await
        .expect("replace the ledger owner and adopt its children");
    let (ledger2, state, _) = dispatched(&adopted);
    assert_eq!(state, "running");
    assert_eq!(migrated(&notes(&adopted)), [(ledger.clone(), ledger2.clone(), vec![held])]);
    assert_eq!(bench.workflow(&entries).await["parent_workflow_id"], json!(ledger2));
    assert_eq!(waits_on(&bench, &billing).await, [[json!(ledger2)]], "the waiting sibling now waits on the replacement");
    assert_eq!(bench.workflow(&billing).await["state"], json!("pending"));
    let was = bench.workflow(&ledger).await;
    assert_eq!((&was["state"], &was["replaced"]), (&json!("terminated"), &json!(1)));
    let now = bench.workflow(&ledger2).await;
    assert_eq!((&now["module_name"], &now["replaces_workflow_id"]), (&json!("ledger"), &json!(ledger)));

    let late = progress(&bench, &entries_session, "entries reviewed").await;
    assert_eq!(event(&bench, late).await.0, json!(ledger2));
    let fresh = bench
        .dispatch_module(&architect_session, module_replacing(&ledger2, "ledger", Vec::new(), Some(false)))
        .await
        .expect("replace the ledger owner and end its subtree");
    let (ledger3, ..) = dispatched(&fresh);
    let fresh_notes = notes(&fresh);
    let moves = transitions(&fresh_notes);
    for expected in ["workflow running->terminated by cascade_terminated", "workflow running->terminated by replaced"] {
        assert!(moves.contains(&expected.to_string()), "{expected}: {moves:?}");
    }
    assert_eq!(
        dropped(&fresh_notes),
        [(vec![held, late], ORCHESTRATOR_CLOSED.to_string(), Some(ledger2.clone()))],
        "the queue it adopted and what came after are dropped with it"
    );
    assert!(migrated(&fresh_notes).is_empty());
    for id in [held, late] {
        assert_eq!(event(&bench, id).await, (json!(ledger2), json!("dropped"), json!(ORCHESTRATOR_CLOSED)));
    }
    let child = bench.workflow(&entries).await;
    assert_eq!((&child["state"], &child["parent_workflow_id"]), (&json!("terminated"), &json!(ledger2)));
    assert_eq!(bench.session(&entries_session).await["task_state"], json!("terminated"));
    assert_eq!(waits_on(&bench, &billing).await, [[json!(ledger3)]]);
    let swaps = journaled(&bench, &goal_id, "workflow.replaced").await;
    assert_eq!(swaps.len(), 2, "{swaps:?}");
    assert_eq!(
        (&swaps[1]["replaces"], &swaps[1]["adopt_children"], &swaps[1]["cascaded"], &swaps[1]["rewired"]),
        (&json!(ledger2), &json!(false), &json!([entries]), &json!([billing]))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_4_a_terminated_goal_refuses_dispatch_replace_and_send() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-4-ended").await;
    let router = Actor::Session(bench.router().await);
    let created = bench.create("Epic", None, "rebuild billing").await.expect("create the Epic");
    let (goal_id, _, architect_session, _) = goal_created(&created);
    let (schema, ..) = dispatched(
        &bench
            .dispatch(&architect_session, work("implement", "schema"))
            .await
            .expect("a top worker"),
    );
    bench
        .orchestrate(router.clone(), terminate(None, Some(&goal_id), "billing is cancelled"))
        .await
        .expect("the Router ends the goal");
    let rows = bench.count("workflows").await;

    let attempts = [
        ("workflow_dispatch", bench.dispatch(&architect_session, work("implement", "api")).await),
        ("module_dispatch", bench.dispatch_module(&architect_session, module("ledger")).await),
        (
            "architect_replace",
            bench.orchestrate(router.clone(), architect_replace(&goal_id, "try again", None)).await,
        ),
        ("workflow_send", bench.orchestrate(Actor::Human, send(&schema, "carry on")).await),
        ("replace route", bench.orchestrate(Actor::Human, replace_workflow(&schema)).await),
    ];
    for (what, result) in attempts {
        let err = refused(result);
        assert_eq!(err.code, GOAL_TERMINATED, "{what}: {err}");
    }
    assert_eq!(bench.count("workflows").await, rows);
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_6_a_terminated_predecessor_deadlocks_the_goal_until_a_replacement_takes_over() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-6-replace").await;
    let router = bench.router().await;
    let created = bench.create("Story", None, "fix the login form").await.expect("create the Story");
    let (goal_id, first, _, _) = goal_created(&created);
    let mut after = story_work(&goal_id, "login tests");
    after.depends_on = ids(&[&first]);
    let (second, state, _) = dispatched(&bench.dispatch(&router, after).await.expect("a dependent worker"));
    assert_eq!(state, "pending");
    let first_from = bench.workflow(&first).await["state"].as_str().expect("a state").to_string();
    let goal_from = bench.goal(&goal_id).await["state"].as_str().expect("a state").to_string();

    let stopped = bench
        .orchestrate(Actor::Session(router.clone()), terminate(Some(&first), None, "wrong approach"))
        .await
        .expect("the Router terminates the predecessor");
    assert_eq!(ended(&stopped), (goal_id.clone(), Some(first.clone()), ids(&[&first])));
    let stop_notes = notes(&stopped);
    assert_eq!(
        transitions(&stop_notes),
        [
            format!("workflow {first_from}->terminated by workflow_terminate"),
            format!("goal {goal_from}->failed by workflow {first} terminated"),
        ]
    );
    assert_eq!(deadlocks(&stop_notes), [(goal_id.clone(), ids(&[&second]))]);
    assert_eq!(bench.goal(&goal_id).await["state"], json!("failed"));
    assert_eq!(journaled(&bench, &goal_id, "goal.deadlock").await, [json!({ "workflows": [second] })]);
    assert_eq!(journaled(&bench, &goal_id, "workflow.terminated").await.len(), 1);

    let rows = bench.count("workflows").await;
    let mut looped = story_work(&goal_id, "login form, again");
    looped.replaces = Some(first.clone());
    looped.depends_on = ids(&[&second]);
    let err = refused(bench.dispatch(&router, looped).await);
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");
    assert!(err.message.contains("cycle"), "{err}");
    assert_eq!(bench.count("workflows").await, rows);
    assert_eq!(bench.goal(&goal_id).await["state"], json!("failed"));

    let mut again = story_work(&goal_id, "login form, again");
    again.replaces = Some(first.clone());
    let replaced = bench.dispatch(&router, again).await.expect("replace the terminated predecessor");
    let (third, state, _) = dispatched(&replaced);
    assert_eq!(state, "running");
    let moves = transitions(&notes(&replaced));
    assert!(moves.iter().any(|t| t.starts_with("goal failed->running")), "{moves:?}");
    assert_eq!(bench.goal(&goal_id).await["state"], json!("running"));
    assert_eq!(waits_on(&bench, &second).await, [[json!(third)]], "the successor waits on the replacement");
    let old = bench.workflow(&first).await;
    assert_eq!((&old["state"], &old["replaced"]), (&json!("terminated"), &json!(1)));

    let daemon = Daemon::new();
    daemon.report("work", done("form fixed"));
    daemon.report("work", done("tests added"));
    bench.drive(&daemon, &replaced).await;
    for id in [&third, &second] {
        assert_eq!(bench.workflow(id).await["state"], json!("done"), "{id}");
    }
    assert_eq!(bench.goal(&goal_id).await["state"], json!("completed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_6_terminating_the_stuck_successor_also_frees_the_goal() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-6-terminate").await;
    let router = bench.router().await;
    let by_router = Actor::Session(router.clone());
    let created = bench.create("Story", None, "fix the login form").await.expect("create the Story");
    let (goal_id, root, ..) = goal_created(&created);
    let (api, ..) = dispatched(&bench.dispatch(&router, story_work(&goal_id, "api")).await.expect("a worker"));
    let mut ui = story_work(&goal_id, "ui");
    ui.depends_on = ids(&[&api]);
    let (ui, state, _) = dispatched(&bench.dispatch(&router, ui).await.expect("a dependent worker"));
    assert_eq!(state, "pending");
    let daemon = Daemon::new();
    daemon.report("work", done("form fixed"));
    bench.drive(&daemon, &created).await;
    assert_eq!(bench.workflow(&root).await["state"], json!("done"));

    let stuck = bench
        .orchestrate(by_router.clone(), terminate(Some(&api), None, "the api is not needed"))
        .await
        .expect("terminate the predecessor");
    assert_eq!(deadlocks(&notes(&stuck)), [(goal_id.clone(), ids(&[&ui]))]);
    assert_eq!(bench.goal(&goal_id).await["state"], json!("failed"));

    let freed = bench
        .orchestrate(by_router, terminate(Some(&ui), None, "the ui waits on nothing now"))
        .await
        .expect("terminate the stuck successor");
    let freed_notes = notes(&freed);
    assert!(deadlocks(&freed_notes).is_empty());
    assert_eq!(
        transitions(&freed_notes).last(),
        Some(&format!("goal failed->completed by workflow {ui} terminated"))
    );
    assert_eq!(bench.goal(&goal_id).await["state"], json!("completed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_replaces_prechecks_refuse_another_graph_project_or_task() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-8-precheck").await;
    let router = bench.router().await;
    let created = bench.create("Story", None, "fix the login form").await.expect("create the Story");
    let (goal_id, ..) = goal_created(&created);
    let mut bound = story_work(&goal_id, "login");
    bound.task_id = Some(TASK.to_string());
    let (holder, _, holder_session) = dispatched(&bench.dispatch(&router, bound).await.expect("bind the task"));
    let holder_session = holder_session.expect("the holder runs");
    let rows = bench.count("workflows").await;
    let replacing = |template: &str, project: &str, task_id: Option<&str>| {
        let mut request = work(template, "login, again");
        request.project = project.to_string();
        request.goal_id = Some(goal_id.clone());
        request.replaces = Some(holder.clone());
        request.task_id = task_id.map(str::to_string);
        request
    };

    let cases = [
        ("another graph", replacing("research", "app", None), "graph"),
        ("another project", replacing("implement", "main", None), "project"),
        ("another task", replacing("implement", "app", Some("261205-other")), "cannot bind task"),
    ];
    for (what, request, needle) in cases {
        let err = refused(bench.dispatch(&router, request).await);
        assert_eq!(err.code, INVALID_ARGUMENT, "{what}: {err}");
        assert!(err.message.contains(needle), "{what}: {err}");
        assert_eq!(err.details.as_ref().map(|d| &d["replaces"]), Some(&json!(holder)), "{what}: {err:?}");
    }
    assert_eq!(bench.count("workflows").await, rows, "refused replacements write no row");
    let kept = bench.workflow(&holder).await;
    assert_eq!(
        (&kept["state"], &kept["replaced"], &kept["task_id"]),
        (&json!("running"), &json!(0), &json!(TASK))
    );
    assert_eq!(bench.session(&holder_session).await["task_state"], json!("active"));

    let replaced = bench
        .dispatch(&router, replacing("implement", "app", None))
        .await
        .expect("replace within the same project and graph");
    let (successor, ..) = dispatched(&replaced);
    let row = bench.workflow(&successor).await;
    assert_eq!(
        (&row["task_id"], &row["replaces_workflow_id"], &row["project"]),
        (&json!(TASK), &json!(holder), &json!("app")),
        "the task binding passes to the replacement"
    );
    let old = bench.workflow(&holder).await;
    assert_eq!((&old["state"], &old["replaced"]), (&json!("terminated"), &json!(1)));
    let twice = refused(bench.dispatch(&router, replacing("implement", "app", None)).await);
    assert_eq!(twice.code, INVALID_ARGUMENT, "{twice}");
    assert!(twice.message.contains(&format!("already replaced by {successor}")), "{twice}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_terminating_one_workflow_is_idempotent_and_refuses_a_done_one() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-8-terminate").await;
    let router = bench.router().await;
    let by_router = Actor::Session(router.clone());
    let created = bench.create("Story", None, "fix the login form").await.expect("create the Story");
    let (goal_id, root, ..) = goal_created(&created);
    let (tests, _, tests_session) =
        dispatched(&bench.dispatch(&router, story_work(&goal_id, "login tests")).await.expect("a worker"));
    let tests_session = tests_session.expect("the worker runs");
    let daemon = Daemon::new();
    daemon.report("work", done("form fixed"));
    bench.drive(&daemon, &created).await;
    assert_eq!(bench.workflow(&root).await["state"], json!("done"));

    let malformed = [
        ("a blank reason", terminate(Some(&tests), None, "  ")),
        ("both ids", terminate(Some(&tests), Some(&goal_id), "stop")),
        ("no id", terminate(None, None, "stop")),
    ];
    for (what, command) in malformed {
        let err = refused(bench.orchestrate(by_router.clone(), command).await);
        assert_eq!(err.code, INVALID_ARGUMENT, "{what}: {err}");
    }
    let by_worker = refused(
        bench
            .orchestrate(Actor::Session(tests_session.clone()), terminate(Some(&root), None, "not mine"))
            .await,
    );
    assert_eq!(by_worker.code, AUTHZ_DENIED, "{by_worker}");

    let finished = refused(bench.orchestrate(by_router.clone(), terminate(Some(&root), None, "too late")).await);
    assert_eq!(finished.code, WORKFLOW_ALREADY_DONE, "{finished}");
    let mut redo = story_work(&goal_id, "login form, again");
    redo.replaces = Some(root.clone());
    let redone = refused(bench.dispatch(&router, redo).await);
    assert_eq!(redone.code, WORKFLOW_ALREADY_DONE, "{redone}");
    assert_eq!(bench.workflow(&root).await["state"], json!("done"));
    assert!(journaled(&bench, &goal_id, "workflow.terminated").await.is_empty());

    let stopped = bench
        .orchestrate(by_router.clone(), terminate(Some(&tests), None, "covered elsewhere"))
        .await
        .expect("the Router terminates its top-level worker");
    assert_eq!(ended(&stopped), (goal_id.clone(), Some(tests.clone()), ids(&[&tests])));
    let moves = transitions(&notes(&stopped));
    assert!(moves.iter().any(|t| t.ends_with("->terminated by workflow_terminate")), "{moves:?}");
    assert_eq!(bench.workflow(&tests).await["state"], json!("terminated"));
    assert_eq!(bench.session(&tests_session).await["task_state"], json!("terminated"));
    let records = journaled(&bench, &goal_id, "workflow.terminated").await;
    let [record] = records.as_slice() else {
        panic!("one termination is journaled: {records:?}");
    };
    assert_eq!(record["reason"], json!("covered elsewhere"));
    let journal = bench.journal_of(&goal_id).await.len();

    let again = bench
        .orchestrate(by_router, terminate(Some(&tests), None, "covered elsewhere"))
        .await
        .expect("terminating a terminated workflow succeeds");
    assert_eq!(ended(&again), (goal_id.clone(), Some(tests.clone()), Vec::new()));
    assert!(notes(&again).is_empty() && again.effects.is_empty(), "{again:?}");
    assert_eq!(bench.journal_of(&goal_id).await.len(), journal, "the repeat writes nothing");
}
