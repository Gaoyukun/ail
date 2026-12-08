mod support;

use ail_engine::zones::orchestration::{
    Dispatch, GOAL_TERMINATED, ORCHESTRATOR_UNAVAILABLE, ORPHAN_BLOCKED_DROPPED, ORPHAN_BLOCKED_UNHANDLED, OrchestrationCommand,
    workflow_state,
};
use ail_engine::zones::sessions::{
    Block, Note, OpenedInfo, SessionsCommand, SessionsEffect, TASK_STATE_CONFLICT, TurnEnd, TurnFailure, TurnInput,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, EffectAction, EngineError, INVALID_ARGUMENT, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, dispatched, end_turn, goal_created, module, notes, opened, script_input, transitions, work};

const NEXT: &str = "rotate the old logs as well";
const PLUGIN: &str = "mail-watch";
const LIMIT: &str = "usage limit reached; resets at 5pm";

struct Node {
    goal: String,
    workflow: String,
    session: String,
    turn: String,
    input: TurnInput,
}

impl Node {
    async fn end(&self, bench: &Bench, report: Value) -> Outcome {
        end_turn(bench, &self.session, &self.turn, self.input.clone(), report).await
    }

    fn turned(&self, outcome: &Outcome) -> Node {
        let (turn, input) = turn_of(outcome, &self.session);
        Node {
            goal: self.goal.clone(),
            workflow: self.workflow.clone(),
            session: self.session.clone(),
            turn,
            input,
        }
    }
}

async fn top(bench: &Bench, kind: &str, title: &str) -> Node {
    let created = bench.create(kind, None, title).await.unwrap_or_else(|e| panic!("create the {kind}: {e}"));
    let (goal, workflow, session, _) = goal_created(&created);
    let (turn, script) = opened(bench, &session).await;
    Node {
        goal,
        workflow,
        session,
        turn,
        input: script_input(script),
    }
}

async fn story(bench: &Bench, title: &str) -> Node {
    top(bench, "Story", title).await
}

async fn epic(bench: &Bench, title: &str) -> Node {
    top(bench, "Epic", title).await
}

async fn child(bench: &Bench, parent: &Node, dispatch: Result<Outcome, EngineError>) -> Node {
    let outcome = dispatch.expect("dispatch a child workflow");
    let (workflow, _, session) = dispatched(&outcome);
    let session = session.expect("the child starts at once");
    let (turn, script) = opened(bench, &session).await;
    Node {
        goal: parent.goal.clone(),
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

fn starts_turn(outcome: &Outcome, session: &str) -> bool {
    outcome.effects.iter().any(|effect| {
        matches!(&effect.action, EffectAction::Sessions(SessionsEffect::Turn { session_id, .. }) if session_id == session)
    })
}

async fn open_router(bench: &Bench) -> String {
    let router = bench.router().await;
    router_opened(bench, &router).await;
    router
}

async fn router_opened(bench: &Bench, router: &str) -> Outcome {
    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: router.to_string(),
                opened: OpenedInfo {
                    cwd: "/projects/main".to_string(),
                    interactive: true,
                    boot_duration_ms: 3,
                    configs: Vec::new(),
                    process_alive: true,
                    external_session_id: "ext-router".to_string(),
                },
            }),
        )
        .await
        .expect("the Router opens")
}

async fn router_closed(bench: &Bench, router: &str) -> Outcome {
    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: router.to_string(),
                killed_pids: vec![41],
            }),
        )
        .await
        .expect("the Router process is closed")
}

fn opens(outcome: &Outcome, session: &str) -> bool {
    outcome.effects.iter().any(|effect| {
        matches!(&effect.action, EffectAction::Sessions(SessionsEffect::Open { session_id, .. }) if session_id == session)
    })
}

async fn read_by(bench: &Bench, router: &str) -> Vec<Vec<Value>> {
    bench
        .rows("SELECT kind, consumed_turn_id FROM events WHERE consumed_session_id = ?1 ORDER BY id", router)
        .await
}

async fn router_end(bench: &Bench, router: &str, turn: &str, input: &TurnInput) -> Outcome {
    router_says(bench, router, turn, input, Vec::new()).await
}

async fn router_says(bench: &Bench, router: &str, turn: &str, input: &TurnInput, blocks: Vec<Block>) -> Outcome {
    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: router.to_string(),
                turn_id: turn.to_string(),
                input: input.clone(),
                inspected: None,
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks,
                    raw: String::new(),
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
        .expect("the Router turn ends")
}

async fn router_fail(bench: &Bench, router: &str, turn: &str, input: &TurnInput) -> Outcome {
    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: router.to_string(),
                turn_id: turn.to_string(),
                input: input.clone(),
                failure: TurnFailure {
                    code: "HARNESS_ERROR".to_string(),
                    message: "the provider answered 529 overloaded".to_string(),
                    reason: None,
                    exit_code: Some(1),
                    signal: None,
                    output_tail: "overloaded".to_string(),
                    duration_ms: Some(4),
                    process_alive: None,
                    injection: None,
                },
            }),
        )
        .await
        .expect("the failed Router turn is applied")
}

async fn drop_event(bench: &Bench, event_id: i64, reason: &str) -> Outcome {
    bench
        .orchestrate(
            Actor::Human,
            OrchestrationCommand::EventDrop {
                event_id,
                reason: reason.to_string(),
            },
        )
        .await
        .expect("a person drops the event")
}

async fn retry(bench: &Bench, actor: Actor, workflow_id: &str) -> Result<Outcome, EngineError> {
    bench
        .orchestrate(
            actor,
            OrchestrationCommand::RetryHandoff {
                workflow_id: workflow_id.to_string(),
            },
        )
        .await
}

async fn send(bench: &Bench, actor: Actor, workflow_id: &str, message: &str) -> Outcome {
    bench
        .orchestrate(
            actor,
            OrchestrationCommand::WorkflowSend {
                workflow_id: workflow_id.to_string(),
                message: message.to_string(),
                node_id: None,
                interrupt: None,
                images: Vec::new(),
                idempotency_key: None,
            },
        )
        .await
        .expect("the message is sent")
}

async fn emit(bench: &Bench, actor: Actor, kind: &str, summary: &str, payload: Option<Value>) {
    bench
        .orchestrate(
            actor,
            OrchestrationCommand::EventEmit {
                kind: kind.to_string(),
                summary: summary.to_string(),
                payload,
                goal_id: None,
                dedup_key: None,
            },
        )
        .await
        .expect("the event is accepted");
}

fn code(result: Result<Outcome, EngineError>) -> String {
    match result {
        Ok(outcome) => panic!("expected a refusal, got {:?}", outcome.reply),
        Err(err) => err.code,
    }
}

fn blocked(reason: &str) -> Value {
    json!({ "state": "blocked", "summary": "stuck", "reason": reason })
}

fn done(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary })
}

fn handing_off() -> Value {
    json!({ "state": "done", "summary": "logs tidy", "next": NEXT })
}

fn watching() -> Value {
    json!({ "state": "progress", "summary": "watching my workers" })
}

fn moved(outcome: &Outcome, line: &str) -> bool {
    transitions(&notes(outcome)).iter().any(|t| t == line)
}

fn faults(outcome: &Outcome) -> Vec<String> {
    notes(outcome)
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowFault { kind, action, .. } => Some(format!("{kind} {action}")),
            _ => None,
        })
        .collect()
}

fn lost(outcome: &Outcome) -> Vec<Value> {
    notes(outcome)
        .iter()
        .filter_map(|note| match note {
            Note::DriverLost { snapshot, .. } => Some(snapshot.clone()),
            _ => None,
        })
        .collect()
}

fn blocks_of(input: &TurnInput) -> Vec<(String, String, String)> {
    input
        .blocks
        .iter()
        .map(|block| {
            let kind = match block.kind.as_str() {
                "user_message" => "",
                _ => block.content["envelope"]["kind"].as_str().expect("an envelope names its kind"),
            };
            (block.kind.clone(), block.origin_kind.clone(), kind.to_string())
        })
        .collect()
}

fn triples(items: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    items.iter().map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())).collect()
}

async fn fault(bench: &Bench, workflow: &str) -> [Value; 3] {
    let row = bench.workflow(workflow).await;
    [row["state"].clone(), row["fault_kind"].clone(), row["fault_reason"].clone()]
}

fn orphaned(reason: &str) -> [Value; 3] {
    [json!("failed"), json!("orphan_blocked"), json!(reason)]
}

fn clean(state: &str) -> [Value; 3] {
    [json!(state), Value::Null, Value::Null]
}

async fn raised(bench: &Bench, workflow: &str, kind: &str) -> Vec<Vec<Value>> {
    bench
        .rows(
            &format!(
                "SELECT id, target_workflow_id, source, origin_kind, state, drop_reason, summary FROM events \
                 WHERE workflow_id = ?1 AND kind = '{kind}' ORDER BY id"
            ),
            workflow,
        )
        .await
}

fn id(row: &[Value]) -> i64 {
    row[0].as_i64().expect("an event id")
}

async fn handoffs(bench: &Bench, goal: &str) -> (Value, Value) {
    let row = bench.goal(goal).await;
    (row["state"].clone(), row["pending_handoffs"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_7_a_block_nobody_takes_fails_the_node_as_an_orphan() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-7-orphan").await;

    let playbook = bench.create_goal(json!({ "target": "src" })).await.expect("create a Playbook");
    let (playbook_goal, playbook_workflow, playbook_session, _) = goal_created(&playbook);
    let (turn, script) = opened(&bench, &playbook_session).await;
    let ended = end_turn(&bench, &playbook_session, &turn, script_input(script), blocked("the signing key is missing")).await;
    assert!(moved(&ended, "workflow running->failed by report"), "{:?}", transitions(&notes(&ended)));
    assert_eq!(fault(&bench, &playbook_workflow).await, orphaned("the signing key is missing"));
    assert_eq!(bench.session(&playbook_session).await["task_state"], json!("blocked"));
    assert_eq!(bench.rows("SELECT COUNT(*) FROM events WHERE goal_id = ?1", &playbook_goal).await, [[json!(0)]]);
    assert_eq!(bench.goal(&playbook_goal).await["state"], json!("failed"));

    let lone = story(&bench, "tidy logs").await;
    let ended = lone.end(&bench, blocked("no access to the log bucket")).await;
    assert!(moved(&ended, &format!("workflow running->failed by {ORCHESTRATOR_UNAVAILABLE}")), "{:?}", notes(&ended));
    assert_eq!(fault(&bench, &lone.workflow).await, orphaned("no access to the log bucket"));
    let rows = raised(&bench, &lone.workflow, "workflow.blocked").await;
    assert_eq!(
        rows[0][1..],
        [
            Value::Null,
            json!("engine"),
            json!("worker"),
            json!("dropped"),
            json!(ORCHESTRATOR_UNAVAILABLE),
            json!("no access to the log bucket")
        ],
        "a missing Router takes no block"
    );
    assert_eq!(bench.goal(&lone.goal).await["state"], json!("failed"));

    let billing = epic(&bench, "rebuild billing").await;
    let schema = child(&bench, &billing, bench.dispatch(&billing.session, work("implement", "schema")).await).await;
    let bounced = billing.end(&bench, json!({ "state": "done" })).await;
    billing.turned(&bounced).end(&bench, json!({ "state": "done" })).await;
    assert_eq!(bench.workflow(&billing.workflow).await["state"], json!("failed"));
    let ended = schema.end(&bench, blocked("the schema needs a decision")).await;
    assert!(moved(&ended, &format!("workflow running->failed by {ORCHESTRATOR_UNAVAILABLE}")), "{:?}", notes(&ended));
    assert_eq!(fault(&bench, &schema.workflow).await, orphaned("the schema needs a decision"));
    let rows = raised(&bench, &schema.workflow, "workflow.blocked").await;
    assert_eq!(
        rows[0][1..6],
        [json!(billing.workflow), json!("engine"), json!("worker"), json!("dropped"), json!(ORCHESTRATOR_UNAVAILABLE)],
        "a failed orchestrator takes no block"
    );

    let router = open_router(&bench).await;
    let build = story(&bench, "fix the build").await;
    build.end(&bench, blocked("the CI runner is gone")).await;
    assert_eq!(fault(&bench, &build.workflow).await, clean("blocked"));
    assert_eq!(bench.goal(&build.goal).await["state"], json!("running"));
    let rows = raised(&bench, &build.workflow, "workflow.blocked").await;
    assert_eq!(rows[0][1..5], [Value::Null, json!("engine"), json!("worker"), json!("pending")]);
    let dropped = drop_event(&bench, id(&rows[0]), "handled by hand").await;
    assert!(moved(&dropped, &format!("workflow blocked->failed by {ORPHAN_BLOCKED_DROPPED}")), "{:?}", notes(&dropped));
    assert_eq!(fault(&bench, &build.workflow).await, orphaned("the CI runner is gone"));
    assert_eq!(bench.session(&build.session).await["task_state"], json!("blocked"));

    let deps = story(&bench, "bump deps").await;
    deps.end(&bench, blocked("a major version needs a call")).await;
    let read = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&read, &router);
    assert!(
        blocks_of(&input).contains(&("event_envelope".to_string(), "worker".to_string(), "workflow.blocked".to_string())),
        "{:?}",
        blocks_of(&input)
    );
    router_end(&bench, &router, &turn, &input).await;
    assert_eq!(fault(&bench, &deps.workflow).await, clean("blocked"), "one send-back first");
    let blocked_event = id(&raised(&bench, &deps.workflow, "workflow.blocked").await[0]);
    let reminders = bench
        .rows(
            "SELECT target_workflow_id, source, origin_kind, state, payload FROM events \
             WHERE workflow_id = ?1 AND kind = 'workflow.blocked_unhandled'",
            &deps.workflow,
        )
        .await;
    assert_eq!(
        reminders,
        [[
            Value::Null,
            json!("engine"),
            json!("engine"),
            json!("pending"),
            json!(json!({ "blocked_event": blocked_event }).to_string())
        ]]
    );

    let again = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&again, &router);
    assert_eq!(
        blocks_of(&input),
        triples(&[("event_envelope", "engine", "workflow.blocked_unhandled")])
    );
    let ignored = router_end(&bench, &router, &turn, &input).await;
    assert!(moved(&ignored, &format!("workflow blocked->failed by {ORPHAN_BLOCKED_UNHANDLED}")), "{:?}", notes(&ignored));
    assert_eq!(fault(&bench, &deps.workflow).await, orphaned("a major version needs a call"));
    assert_eq!(bench.goal(&deps.goal).await["state"], json!("failed"));
    assert_eq!(bench.session(&router).await["status"], json!("ready"), "the Router itself stays healthy");
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_7_a_failed_router_turn_fails_only_what_it_read() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-7-handoff").await;
    let router = open_router(&bench).await;
    let tidy = story(&bench, "tidy logs").await;
    tidy.end(&bench, handing_off()).await;
    let build = story(&bench, "fix the build").await;
    build.end(&bench, blocked("the CI runner is gone")).await;

    let read = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&read, &router);
    assert_eq!(
        blocks_of(&input),
        triples(&[("event_envelope", "worker", "handoff"), ("event_envelope", "worker", "workflow.blocked")])
    );
    let deps = story(&bench, "bump deps").await;
    deps.end(&bench, handing_off()).await;
    let handoff = id(&raised(&bench, &tidy.workflow, "handoff").await[0]);
    let failed = router_fail(&bench, &router, &turn, &input).await;
    assert!(moved(&failed, "workflow done->failed by handoff_failed"), "{:?}", notes(&failed));
    assert!(moved(&failed, &format!("goal running->failed by workflow {} failed", tidy.workflow)));
    let [state, kind, reason] = fault(&bench, &tidy.workflow).await;
    assert_eq!((state, kind), (json!("failed"), json!("handoff_failed")));
    assert_eq!(
        reason,
        json!(format!(
            "the Router turn {turn} that read handoff event {handoff} failed: HARNESS_ERROR: the provider answered 529 overloaded"
        ))
    );
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("failed"), json!(0)));
    assert!(moved(&failed, &format!("workflow blocked->failed by {ORCHESTRATOR_UNAVAILABLE}")), "{:?}", notes(&failed));
    assert_eq!(fault(&bench, &build.workflow).await, orphaned("the CI runner is gone"), "a block read by a failed turn has nobody left");
    assert_eq!(bench.session(&build.session).await["task_state"], json!("blocked"));
    assert_eq!(bench.goal(&build.goal).await["state"], json!("failed"));

    assert_eq!(fault(&bench, &deps.workflow).await, clean("done"), "a goal outside the failed turn is untouched");
    assert_eq!(handoffs(&bench, &deps.goal).await, (json!("running"), json!(1)));
    assert_eq!(raised(&bench, &deps.workflow, "handoff").await[0][4], json!("pending"));
    assert_eq!(
        bench.rows("SELECT COUNT(*) FROM workflows WHERE fault_kind IS NOT NULL AND ?1 = ?1", "").await,
        [[json!(2)]]
    );
}

async fn router_reads_a_handoff_and_a_block(bench: &Bench) -> (String, Node, Node, String, TurnInput) {
    let router = open_router(bench).await;
    let tidy = story(bench, "tidy logs").await;
    tidy.end(bench, handing_off()).await;
    let build = story(bench, "fix the build").await;
    build.end(bench, blocked("the CI runner is gone")).await;
    let read = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&read, &router);
    assert_eq!(
        blocks_of(&input),
        triples(&[("event_envelope", "worker", "handoff"), ("event_envelope", "worker", "workflow.blocked")])
    );
    (router, tidy, build, turn, input)
}

async fn lost_to(bench: &Bench, tidy: &Node, build: &Node, turn: &str, error: &str) {
    let handoff = id(&raised(bench, &tidy.workflow, "handoff").await[0]);
    assert_eq!(
        fault(bench, &tidy.workflow).await,
        [
            json!("failed"),
            json!("handoff_failed"),
            json!(format!("the Router turn {turn} that read handoff event {handoff} failed: {error}"))
        ]
    );
    assert_eq!(handoffs(bench, &tidy.goal).await, (json!("failed"), json!(0)), "the handoff is not left pending");
    assert_eq!(fault(bench, &build.workflow).await, orphaned("the CI runner is gone"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_7_a_router_turn_that_runs_out_of_quota_fails_what_it_read() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-7-quota").await;
    let (router, tidy, build, turn, input) = router_reads_a_handoff_and_a_block(&bench).await;

    let reply = Block {
        kind: "assistant_message".to_string(),
        summary: LIMIT.to_string(),
        content: json!({ "text": LIMIT }),
    };
    let ended = router_says(&bench, &router, &turn, &input, vec![reply]).await;
    assert!(moved(&ended, "workflow done->failed by handoff_failed"), "{:?}", notes(&ended));
    assert_eq!(
        bench.rows("SELECT status, error FROM sessions WHERE id = ?1", &router).await,
        [[json!("failed"), json!(format!("QUOTA_EXHAUSTED: {LIMIT}"))]]
    );
    lost_to(&bench, &tidy, &build, &turn, &format!("QUOTA_EXHAUSTED: {LIMIT}")).await;
}

async fn still_owed(bench: &Bench, router: &str, tidy: &Node, build: &Node, turn: &str) {
    assert_eq!(bench.rows("SELECT status FROM sessions WHERE id = ?1", router).await, [[json!("ready")]]);
    assert_eq!(fault(bench, &tidy.workflow).await, clean("done"));
    assert_eq!(handoffs(bench, &tidy.goal).await, (json!("running"), json!(1)), "the handoff is still owed");
    assert_eq!(fault(bench, &build.workflow).await, clean("blocked"));
    assert_eq!(
        read_by(bench, router).await,
        [[json!("handoff"), json!(turn)], [json!("workflow.blocked"), json!(turn)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_7_a_router_turn_cut_by_a_restart_hands_what_it_read_to_its_replay() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-7-restart").await;
    let (router, tidy, build, turn, _) = router_reads_a_handoff_and_a_block(&bench).await;

    let recovered = bench.recover().await;
    assert!(faults(&recovered).is_empty(), "a restart judges nothing: {:?}", notes(&recovered));
    still_owed(&bench, &router, &tidy, &build, &turn).await;

    let cold = router_closed(&bench, &router).await;
    assert!(opens(&cold, &router), "the resume entry cold-starts the Router: {:?}", cold.effects);
    let resumed = router_opened(&bench, &router).await;
    let (replay, input) = turn_of(&resumed, &router);
    let shown: Vec<(&str, &str)> = input
        .blocks
        .iter()
        .map(|block| (block.kind.as_str(), block.content["envelope"]["kind"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        shown,
        [("event_envelope", "handoff"), ("event_envelope", "workflow.blocked"), ("system_info", "")],
        "the replay sends the same envelopes again"
    );
    assert_eq!(input.blocks[2].content["turn_id"], json!(turn));
    assert!(faults(&resumed).is_empty(), "{:?}", notes(&resumed));
    assert_eq!(
        read_by(&bench, &router).await,
        [[json!("handoff"), json!(replay)], [json!("workflow.blocked"), json!(replay)]],
        "the replay takes over what the cut turn read"
    );

    router_end(&bench, &router, &replay, &input).await;
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("completed"), json!(0)), "the handoff is settled once");
    assert_eq!(fault(&bench, &tidy.workflow).await, clean("done"));
    assert_eq!(fault(&bench, &build.workflow).await, clean("blocked"), "one send-back first");
    let reminders = raised(&bench, &build.workflow, "workflow.blocked_unhandled").await;
    assert_eq!(reminders.len(), 1, "{reminders:?}");
    assert_eq!(reminders[0][4], json!("pending"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_7_a_router_turn_cut_by_a_restart_and_never_replayed_fails_what_it_read_when_the_router_moves_on() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-7-moved-on").await;
    let (router, tidy, build, turn, _) = router_reads_a_handoff_and_a_block(&bench).await;
    bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::Close { session_id: router.clone() }))
        .await
        .expect("a person closes the Router in the middle of its turn");

    let recovered = bench.recover().await;
    assert!(faults(&recovered).is_empty(), "{:?}", notes(&recovered));
    let closed = router_closed(&bench, &router).await;
    assert!(!opens(&closed, &router), "a closed turn is not resumed: {:?}", closed.effects);
    still_owed(&bench, &router, &tidy, &build, &turn).await;

    let deps = story(&bench, "bump deps").await;
    deps.end(&bench, handing_off()).await;
    let due = bench.advance_and_tick(10_000).await;
    assert!(opens(&due, &router), "{:?}", due.effects);
    let moved_on = router_opened(&bench, &router).await;
    let (next, input) = turn_of(&moved_on, &router);
    assert_eq!(blocks_of(&input), triples(&[("event_envelope", "worker", "handoff")]));
    assert!(moved(&moved_on, "workflow done->failed by handoff_failed"), "{:?}", notes(&moved_on));
    lost_to(&bench, &tidy, &build, &turn, &format!("interrupted_restart: turn {next} started without sending it again")).await;
    assert_eq!(handoffs(&bench, &deps.goal).await, (json!("running"), json!(1)), "the new handoff is untouched");
}

#[tokio::test(flavor = "multi_thread")]
async fn e05_9_one_router_batch_derives_every_origin_and_only_people_speak_in_user_messages() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e05-9-origins").await;
    let router = open_router(&bench).await;

    let billing = epic(&bench, "rebuild billing").await;
    let ledger = child(&bench, &billing, bench.dispatch_module(&billing.session, module("ledger")).await).await;
    ledger.end(&bench, blocked("the ledger needs a new public API")).await;
    billing.end(&bench, watching()).await;
    let read = bench.advance_and_tick(10_000).await;
    let batch = billing.turned(&read);
    assert_eq!(
        blocks_of(&batch.input),
        triples(&[("event_envelope", "module_owner", "workflow.blocked")]),
        "a Module Owner's block goes up to its Architect"
    );
    assert_eq!(batch.input.blocks[0].content["summary"], json!("the ledger needs a new public API"));

    let docs = epic(&bench, "ship the docs").await;
    docs.end(&bench, done("docs shipped")).await;
    let tidy = story(&bench, "tidy logs").await;
    tidy.end(&bench, handing_off()).await;
    let alarm = "client c2 rolled back to 0.9.0 after its switch failed";
    bench
        .seed(format!(
            "INSERT INTO events (target_workflow_id, source, origin_kind, source_ref, kind, summary, bytes, state, created_at) \
             VALUES (NULL, 'engine', 'engine', 'c2', 'client.version_rolled_back', '{alarm}', {}, 'pending', {})",
            alarm.len(),
            bench.now()
        ))
        .await;
    emit(
        &bench,
        Actor::Plugin(PLUGIN.to_string()),
        "external.notice",
        "new mail from ann",
        Some(json!({ "origin_kind": "human", "source": "user" })),
    )
    .await;
    let asked = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterMessage { text: "what changed today?".to_string() })
        .await
        .expect("ask the Router");
    let (_, input) = turn_of(&asked, &router);
    assert_eq!(
        blocks_of(&input),
        triples(&[
            ("event_envelope", "architect", "workflow.done"),
            ("event_envelope", "worker", "handoff"),
            ("event_envelope", "engine", "client.version_rolled_back"),
            ("event_envelope", "plugin", "external.notice"),
            ("user_message", "human", ""),
        ])
    );
    assert_eq!(input.blocks[4].content, json!({ "text": "what changed today?" }));
    assert_eq!(
        bench.rows("SELECT source, origin_kind FROM events WHERE kind = ?1", "external.notice").await,
        [[json!("plugin"), json!("plugin")]],
        "a payload cannot forge where an event comes from"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_2_a_handoff_keeps_the_story_running_until_the_router_has_read_it() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-2-handoff").await;
    let router = open_router(&bench).await;

    let tidy = story(&bench, "tidy logs").await;
    let ended = tidy.end(&bench, handing_off()).await;
    assert!(moved(&ended, "workflow running->done by report"), "{:?}", notes(&ended));
    assert!(!transitions(&notes(&ended)).iter().any(|t| t.starts_with("goal")), "{:?}", notes(&ended));
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("running"), json!(1)));
    let rows = raised(&bench, &tidy.workflow, "handoff").await;
    assert_eq!(
        rows[0][1..],
        [Value::Null, json!("session"), json!("worker"), json!("pending"), Value::Null, json!(NEXT)]
    );

    let early = bench.advance_and_tick(1_000).await;
    assert!(early.effects.is_empty(), "{:?}", early.effects);
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("running"), json!(1)));
    let read = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&read, &router);
    assert_eq!(blocks_of(&input), triples(&[("event_envelope", "worker", "handoff")]));
    assert_eq!(input.blocks[0].content["summary"], json!(NEXT));
    let next = Dispatch {
        goal_id: Some(tidy.goal.clone()),
        ..work("implement", "rotate the old logs")
    };
    let rotate = child(&bench, &tidy, bench.dispatch(&router, next).await).await;
    let ended = router_end(&bench, &router, &turn, &input).await;
    assert!(!transitions(&notes(&ended)).iter().any(|t| t.starts_with("goal")), "{:?}", notes(&ended));
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("running"), json!(0)));
    let finished = rotate.end(&bench, done("old logs rotated")).await;
    assert!(moved(&finished, &format!("goal running->completed by workflow {} done", rotate.workflow)));

    let deps = story(&bench, "bump deps").await;
    deps.end(&bench, handing_off()).await;
    let handoff = id(&raised(&bench, &deps.workflow, "handoff").await[0]);
    let read = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&read, &router);
    let ended = router_end(&bench, &router, &turn, &input).await;
    assert!(moved(&ended, &format!("goal running->completed by handoff event {handoff} read")), "{:?}", notes(&ended));
    assert_eq!(handoffs(&bench, &deps.goal).await, (json!("completed"), json!(0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_2_a_lost_handoff_fails_the_story_and_retry_handoff_sends_it_again() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-2-lost").await;
    let router = open_router(&bench).await;

    let tidy = story(&bench, "tidy logs").await;
    tidy.end(&bench, handing_off()).await;
    let first = id(&raised(&bench, &tidy.workflow, "handoff").await[0]);
    let dropped = drop_event(&bench, first, "not needed").await;
    assert!(moved(&dropped, "workflow done->failed by handoff_failed"), "{:?}", notes(&dropped));
    assert!(moved(&dropped, &format!("goal running->failed by workflow {} failed", tidy.workflow)));
    assert_eq!(
        fault(&bench, &tidy.workflow).await,
        [json!("failed"), json!("handoff_failed"), json!(format!("handoff event {first} was dropped: not needed"))]
    );
    assert_eq!(bench.workflow(&tidy.workflow).await["finished_at"], Value::Null);
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("failed"), json!(0)));

    assert_eq!(code(retry(&bench, Actor::Session(router.clone()), &tidy.workflow).await), AUTHZ_DENIED);
    let retried = retry(&bench, Actor::Human, &tidy.workflow).await.expect("retry the handoff");
    assert_eq!(faults(&retried), ["handoff_failed cleared"]);
    assert_eq!(fault(&bench, &tidy.workflow).await, clean("done"));
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("running"), json!(1)));
    let rows = raised(&bench, &tidy.workflow, "handoff").await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1][4..], [json!("pending"), Value::Null, json!(NEXT)]);
    assert_eq!(code(retry(&bench, Actor::Human, &tidy.workflow).await), INVALID_ARGUMENT);

    let read = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&read, &router);
    let failed = router_fail(&bench, &router, &turn, &input).await;
    assert!(moved(&failed, "workflow done->failed by handoff_failed"), "{:?}", notes(&failed));
    assert_eq!(fault(&bench, &tidy.workflow).await[1], json!("handoff_failed"));
    assert_eq!(handoffs(&bench, &tidy.goal).await, (json!("failed"), json!(0)));

    let deps = story(&bench, "bump deps").await;
    let ended = deps.end(&bench, handing_off()).await;
    assert!(moved(&ended, "workflow running->failed by handoff_failed"), "{:?}", notes(&ended));
    let rows = raised(&bench, &deps.workflow, "handoff").await;
    assert_eq!(rows[0][4..6], [json!("dropped"), json!(ORCHESTRATOR_UNAVAILABLE)]);
    assert_eq!(
        fault(&bench, &deps.workflow).await,
        [
            json!("failed"),
            json!("handoff_failed"),
            json!(format!("the Router is missing or failed, so handoff event {} reached nobody", id(&rows[0])))
        ]
    );
    assert_eq!(handoffs(&bench, &deps.goal).await, (json!("failed"), json!(0)));
    assert_eq!(code(retry(&bench, Actor::Human, &deps.workflow).await), TASK_STATE_CONFLICT);
    bench
        .orchestrate(
            Actor::Human,
            OrchestrationCommand::WorkflowTerminate {
                workflow_id: None,
                goal_id: Some(deps.goal.clone()),
                reason: "not worth it".to_string(),
            },
        )
        .await
        .expect("terminate the goal");
    assert_eq!(code(retry(&bench, Actor::Human, &deps.workflow).await), GOAL_TERMINATED);
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_5_blocked_climbs_one_level_at_a_time_while_the_goals_keep_running() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-5-climb").await;
    let router = open_router(&bench).await;

    let billing = epic(&bench, "rebuild billing").await;
    let ledger = child(&bench, &billing, bench.dispatch_module(&billing.session, module("ledger")).await).await;
    let entries = child(&bench, &ledger, bench.dispatch(&ledger.session, work("implement", "entries")).await).await;
    entries.end(&bench, blocked("which currency rounding?")).await;
    ledger.end(&bench, blocked("the ledger needs a new public API")).await;
    let docs = child(&bench, &billing, bench.dispatch(&billing.session, work("implement", "docs")).await).await;
    let logs = story(&bench, "tidy logs").await;
    docs.end(&bench, blocked("where do the docs live?")).await;
    billing.end(&bench, blocked("the budget is too small")).await;
    logs.end(&bench, blocked("no access to the log bucket")).await;

    let routes = bench
        .rows(
            "SELECT workflow_id, target_workflow_id, origin_kind, source, state, summary FROM events WHERE kind = ?1 ORDER BY id",
            "workflow.blocked",
        )
        .await;
    assert_eq!(
        routes,
        [
            [json!(entries.workflow), json!(ledger.workflow), json!("worker"), json!("engine"), json!("pending"), json!("which currency rounding?")],
            [json!(ledger.workflow), json!(billing.workflow), json!("module_owner"), json!("engine"), json!("pending"), json!("the ledger needs a new public API")],
            [json!(docs.workflow), json!(billing.workflow), json!("worker"), json!("engine"), json!("pending"), json!("where do the docs live?")],
            [json!(billing.workflow), Value::Null, json!("architect"), json!("engine"), json!("pending"), json!("the budget is too small")],
            [json!(logs.workflow), Value::Null, json!("worker"), json!("engine"), json!("pending"), json!("no access to the log bucket")],
        ]
    );
    for node in [&entries, &ledger, &docs, &billing, &logs] {
        assert_eq!(fault(&bench, &node.workflow).await, clean("blocked"), "{}", node.workflow);
    }
    assert_eq!(bench.goal(&billing.goal).await["state"], json!("running"));
    assert_eq!(bench.goal(&logs.goal).await["state"], json!("running"));

    let read = bench.advance_and_tick(10_000).await;
    let (turn, input) = turn_of(&read, &router);
    assert_eq!(
        blocks_of(&input),
        triples(&[("event_envelope", "architect", "workflow.blocked"), ("event_envelope", "worker", "workflow.blocked")])
    );
    let sent = send(&bench, Actor::Session(router.clone()), &logs.workflow, "use the read-only replica").await;
    assert!(starts_turn(&sent, &logs.session), "{:?}", sent.effects);
    router_end(&bench, &router, &turn, &input).await;
    assert_eq!(bench.workflow(&logs.workflow).await["state"], json!("running"));
    assert_eq!(
        bench.rows("SELECT workflow_id FROM events WHERE kind = ?1", "workflow.blocked_unhandled").await,
        [[json!(billing.workflow)]],
        "only the block the Router left alone is sent back"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_3_pending_events_keep_an_orchestrator_running_until_the_last_is_dropped() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-3-pending").await;

    let billing = epic(&bench, "rebuild billing").await;
    let schema = child(&bench, &billing, bench.dispatch(&billing.session, work("implement", "schema")).await).await;
    for step in 0..21 {
        emit(&bench, Actor::Session(schema.session.clone()), "note.progress", &format!("step {step}"), None).await;
    }
    billing.end(&bench, watching()).await;
    schema.end(&bench, done("schema ready")).await;
    assert_eq!(fault(&bench, &billing.workflow).await, clean("running"));
    let early = bench.advance_and_tick(1_000).await;
    assert!(early.effects.is_empty(), "{:?}", early.effects);
    assert_eq!(fault(&bench, &billing.workflow).await, clean("running"), "the debounce window is no driver loss");

    let first = bench.advance_and_tick(10_000).await;
    let batch = billing.turned(&first);
    assert_eq!(batch.input.blocks.len(), 20);
    let ended = batch.end(&bench, watching()).await;
    let batch = billing.turned(&ended);
    assert_eq!(batch.input.blocks.len(), 2, "the rest goes in the next batch at once");
    assert!(lost(&ended).is_empty() && faults(&ended).is_empty(), "{:?}", notes(&ended));
    let ended = batch.end(&bench, watching()).await;
    assert!(lost(&ended).is_empty(), "{:?}", notes(&ended));
    assert_eq!(fault(&bench, &billing.workflow).await, clean("running"));

    let docs = epic(&bench, "ship the docs").await;
    let pages = child(&bench, &docs, bench.dispatch(&docs.session, work("implement", "pages")).await).await;
    docs.end(&bench, watching()).await;
    pages.end(&bench, done("pages written")).await;
    assert_eq!(fault(&bench, &docs.workflow).await, clean("running"));
    let rows = bench
        .rows("SELECT id, kind FROM events WHERE target_workflow_id = ?1 AND state = 'pending'", &docs.workflow)
        .await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][1], json!("workflow.done"));
    let dropped = drop_event(&bench, id(&rows[0]), "seen it").await;
    assert_eq!(faults(&dropped), ["driver_lost set"]);
    assert!(moved(&dropped, "workflow running->failed by event_dropped"), "{:?}", notes(&dropped));
    assert_eq!(
        lost(&dropped),
        [json!({
            "live": [{ "session_id": docs.session, "status": "ready", "task_state": "active", "schedulable": true }],
            "children": { "done": 1 },
            "pending_events": 0,
        })]
    );
    assert_eq!(fault(&bench, &docs.workflow).await[..2], [json!("failed"), json!("driver_lost")]);
    assert_eq!(bench.goal(&docs.goal).await["state"], json!("failed"));
    assert!(bench.journal_of(&docs.goal).await.contains(&"workflow.driver_lost".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_3_a_deadlocked_pending_child_drives_nothing_and_a_send_back_ends_in_driver_lost() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-3-deadlock").await;

    let billing = epic(&bench, "rebuild billing").await;
    let schema = child(&bench, &billing, bench.dispatch(&billing.session, work("implement", "schema")).await).await;
    let mut api = work("implement", "api");
    api.depends_on = vec![schema.workflow.clone()];
    let api = bench.dispatch(&billing.session, api).await.expect("dispatch the dependent worker");
    let (api, state, _) = dispatched(&api);
    assert_eq!(state, "pending");
    billing.end(&bench, watching()).await;
    bench
        .orchestrate(
            Actor::Human,
            OrchestrationCommand::WorkflowTerminate {
                workflow_id: Some(schema.workflow.clone()),
                goal_id: None,
                reason: "wrong approach".to_string(),
            },
        )
        .await
        .expect("terminate the first worker");
    assert_eq!(bench.workflow(&api).await["state"], json!("pending"));
    assert_eq!(fault(&bench, &billing.workflow).await, clean("running"));

    let read = bench.advance_and_tick(10_000).await;
    let batch = billing.turned(&read);
    assert_eq!(blocks_of(&batch.input), triples(&[("event_envelope", "worker", "workflow.terminated")]));
    let ended = batch.end(&bench, watching()).await;
    assert!(lost(&ended).is_empty(), "a send-back comes first: {:?}", notes(&ended));
    assert_eq!(fault(&bench, &billing.workflow).await, clean("running"));
    assert_eq!(
        bench.rows("SELECT target_workflow_id, source, origin_kind, state FROM events WHERE kind = ?1", "workflow.stalled").await,
        [[json!(billing.workflow), json!("engine"), json!("engine"), json!("pending")]]
    );

    let again = bench.advance_and_tick(10_000).await;
    let batch = billing.turned(&again);
    assert_eq!(blocks_of(&batch.input), triples(&[("event_envelope", "engine", "workflow.stalled")]));
    let ended = batch.end(&bench, watching()).await;
    assert_eq!(faults(&ended), ["driver_lost set"]);
    assert!(moved(&ended, "workflow running->failed by report"), "{:?}", notes(&ended));
    assert_eq!(lost(&ended)[0]["children"], json!({ "pending": 1, "terminated": 1 }));
    assert_eq!(fault(&bench, &billing.workflow).await[..2], [json!("failed"), json!("driver_lost")]);
    assert_eq!(bench.workflow(&api).await["state"], json!("pending"));
    assert_eq!(bench.goal(&billing.goal).await["state"], json!("failed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_5_workflow_send_clears_driver_lost_and_drives_the_node_again() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-5-driver").await;
    let billing = epic(&bench, "rebuild billing").await;
    billing.end(&bench, watching()).await;
    let reminder = bench
        .rows("SELECT id FROM events WHERE target_workflow_id = ?1 AND kind = 'workflow.stalled'", &billing.workflow)
        .await;
    let dropped = drop_event(&bench, id(&reminder[0]), "noise").await;
    assert_eq!(faults(&dropped), ["driver_lost set"]);
    assert_eq!(fault(&bench, &billing.workflow).await[..2], [json!("failed"), json!("driver_lost")]);

    let sent = send(&bench, Actor::Human, &billing.workflow, "dispatch the schema worker now").await;
    assert_eq!(faults(&sent), ["driver_lost cleared"]);
    assert!(starts_turn(&sent, &billing.session), "{:?}", sent.effects);
    assert_eq!(fault(&bench, &billing.workflow).await, clean("running"));
    assert_eq!(bench.goal(&billing.goal).await["state"], json!("running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_6_an_idle_live_node_with_nothing_to_drive_it_fails_in_the_same_transaction() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-6-driver").await;
    let billing = epic(&bench, "rebuild billing").await;
    let ended = billing.end(&bench, watching()).await;
    assert!(lost(&ended).is_empty(), "{:?}", notes(&ended));
    assert_eq!(fault(&bench, &billing.workflow).await, clean("running"));

    let read = bench.advance_and_tick(10_000).await;
    let batch = billing.turned(&read);
    let ended = batch.end(&bench, watching()).await;
    let snapshot = json!({
        "live": [{ "session_id": billing.session, "status": "ready", "task_state": "active", "schedulable": true }],
        "children": {},
        "pending_events": 0,
    });
    assert_eq!(lost(&ended), [snapshot.clone()]);
    assert_eq!(faults(&ended), ["driver_lost set"]);
    assert!(moved(&ended, "workflow running->failed by report"), "{:?}", notes(&ended));
    assert!(moved(&ended, &format!("goal running->failed by workflow {} failed", billing.workflow)));
    let [state, kind, reason] = fault(&bench, &billing.workflow).await;
    assert_eq!((state, kind), (json!("failed"), json!("driver_lost")));
    assert!(reason.as_str().is_some_and(|reason| reason.contains("nothing drives")), "{reason}");
    let journaled = bench
        .rows("SELECT detail FROM journal WHERE kind = 'workflow.driver_lost' AND workflow_id = ?1", &billing.workflow)
        .await;
    assert_eq!(journaled, [[json!(snapshot.to_string())]]);

    bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::Takeover { session_id: billing.session.clone() }))
        .await
        .expect("a person takes the node over");
    assert_eq!(bench.session(&billing.session).await["schedulable"], json!(0));
    assert_eq!(fault(&bench, &billing.workflow).await[..2], [json!("failed"), json!("driver_lost")]);
    let workflow = billing.workflow.clone();
    let derived = bench
        .read(move |conn| workflow_state(conn, &workflow).map(str::to_string))
        .await
        .expect("derive the workflow state from storage");
    assert_eq!(derived, "failed", "re-deriving from storage, as a restart does, keeps the fault");
}
