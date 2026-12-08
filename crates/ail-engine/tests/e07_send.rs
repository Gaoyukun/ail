mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{GOAL_TERMINATED, OrchestrationCommand, OrchestrationReply};
use ail_engine::zones::sessions::{
    CLOSE_FAILED, Note, SessionsCommand, SessionsEffect, TASK_STATE_CONFLICT, TurnEnd, TurnFailure, TurnInput,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{
    Bench, Daemon, all_notes, dispatched, end_turn, goal_created, module, notes as notes_of, only_effect, opened,
    script_end, script_input, transitions, turn_effect, work,
};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const SEND_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: builder, executor: script, script: {mode: report_file, argv: [build], timeout_s: 30}, permissions: [workspace_read, workspace_write]}
  - {name: reviewer, executor: script, script: {mode: report_file, argv: [review], timeout_s: 30}, permissions: [workspace_read]}
  - {name: planner, executor: script, script: {mode: report_file, argv: [plan], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch, module_dispatch, workflow_control]}
  - {name: owner, executor: script, script: {mode: report_file, argv: [own], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch, workflow_control]}
  - {name: checker, executor: script, script: {mode: report_file, argv: [check], timeout_s: 30}, permissions: [workspace_read]}
workflows:
  - name: build-review
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: build, role: builder}
      - {node: review, role: reviewer, rollback_to: build, max_rounds: 2}
  - {name: plan, role_class: architect, graph: execute, closing_mode: none, chain: [{node: plan, role: planner}]}
  - {name: own, role_class: module_owner, graph: execute, closing_mode: none, chain: [{node: own, role: owner}]}
  - {name: check-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: check, role: checker}]}
";

const BUILD_REVIEW: &str = "tools/build-review";

async fn send_bench(dir: &Path, instance: &str) -> Bench {
    let bench = Bench::open(dir, instance).await;
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "5e4d".to_string()),
                ]),
                files: BTreeMap::from([
                    ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
                    ("tools/.ail/plugin.yaml".to_string(), SEND_PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push the send templates");
    assert!(
        matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
        "{:?}",
        pushed.reply
    );
    bench
}

fn send(workflow_id: &str, message: &str, node_id: Option<&str>, interrupt: bool) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowSend {
        workflow_id: workflow_id.to_string(),
        message: message.to_string(),
        node_id: node_id.map(str::to_string),
        interrupt: interrupt.then_some(true),
        images: Vec::new(),
        idempotency_key: None,
    }
}

async fn sent(bench: &Bench, by: Actor, command: OrchestrationCommand) -> (Outcome, String, String) {
    let outcome = bench.orchestrate(by, command).await.expect("the message is sent");
    let Reply::Orchestration(OrchestrationReply::Sent {
        target_node_id,
        target_session_id,
        ..
    }) = &outcome.reply
    else {
        panic!("not a send receipt: {:?}", outcome.reply);
    };
    let (node, session) = (target_node_id.clone(), target_session_id.clone());
    (outcome, node, session)
}

async fn refused(bench: &Bench, by: Actor, command: OrchestrationCommand) -> EngineError {
    bench.orchestrate(by, command).await.expect_err("the send is refused")
}

fn done(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary })
}

fn pass(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary, "verdict": "pass" })
}

fn revise(summary: &str, reason: &str) -> Value {
    json!({ "state": "done", "summary": summary, "verdict": "revise", "reason": reason })
}

fn faults(notes: &[Note]) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowFault { kind, action, .. } => Some((kind.clone(), action.clone())),
            _ => None,
        })
        .collect()
}

fn resolved(notes: &[Note]) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::SendResolved {
                target_node_id,
                target_session_id,
                ..
            } => Some((target_node_id.clone(), target_session_id.clone())),
            _ => None,
        })
        .collect()
}

async fn session_of(bench: &Bench, workflow_id: &str, node: &str) -> String {
    let rows = bench
        .rows(
            "SELECT id FROM sessions WHERE workflow_id || '/' || node_id = ?1",
            &format!("{workflow_id}/{node}"),
        )
        .await;
    rows[0][0].as_str().expect("a session id").to_string()
}

async fn node_rows(bench: &Bench, workflow_id: &str) -> Vec<Vec<Value>> {
    bench
        .rows(
            "SELECT node_id, task_state, status, rounds FROM sessions WHERE workflow_id = ?1 ORDER BY created_at, id",
            workflow_id,
        )
        .await
}

async fn workflow_row(bench: &Bench, workflow_id: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT state, closing_state, fault_kind, verified_commit FROM workflows WHERE id = ?1",
            workflow_id,
        )
        .await
        .remove(0)
}

async fn faults_journaled(bench: &Bench, goal_id: &str) -> Vec<Value> {
    journaled(bench, goal_id, "workflow.fault").await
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

fn instruction(input: &TurnInput) -> (String, String, Value) {
    let [block] = input.blocks.as_slice() else {
        panic!("the message is the one input block: {input:?}");
    };
    (block.kind.clone(), block.origin_kind.clone(), block.content.clone())
}

struct Story {
    goal: String,
    workflow: String,
    first: String,
    turn: String,
    input: TurnInput,
}

async fn story(bench: &Bench) -> Story {
    let created = bench.create("Story", Some(BUILD_REVIEW), "build and review").await.expect("create the Story");
    let (goal, workflow, first, _) = goal_created(&created);
    let (turn, script) = opened(bench, &first).await;
    Story {
        goal,
        workflow,
        first,
        turn,
        input: script_input(script),
    }
}

struct Epic {
    goal: String,
    architect: String,
}

async fn epic(bench: &Bench) -> Epic {
    let created = bench.create("Epic", Some("tools/plan"), "ship login").await.expect("create the Epic");
    let (goal, _, architect, _) = goal_created(&created);
    opened(bench, &architect).await;
    Epic { goal, architect }
}

async fn child(bench: &Bench, epic: &Epic, daemon: &Daemon, depends_on: &[&str]) -> (String, Vec<Outcome>) {
    let mut request = work(BUILD_REVIEW, "login form");
    request.depends_on = depends_on.iter().map(|id| id.to_string()).collect();
    let outcome = bench.dispatch(&epic.architect, request).await.expect("the architect dispatches a worker");
    let (workflow, _, _) = dispatched(&outcome);
    let answered = bench.drive(daemon, &outcome).await;
    (workflow, answered)
}

async fn fail_turn(bench: &Bench, session_id: &str, turn_id: &str, input: TurnInput) -> Outcome {
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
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
        .expect("the failed turn is applied")
}

async fn push_review(bench: &Bench, story: &Story) -> String {
    bench
        .execute(
            "INSERT INTO reports (id, workflow_id, kind, created_at) VALUES ('r_' || ?1, ?1, 'R', 0)",
            &story.workflow,
        )
        .await;
    bench
        .execute(
            "INSERT INTO report_versions (report_id, version, kind, title, question, pushed_by_session, state, created_at) \
             SELECT 'r_' || workflow_id, 1, 'R', 'pick one', '{\"text\":\"which one?\"}', id, 'waiting', 0 FROM sessions WHERE id = ?1",
            &story.first,
        )
        .await;
    format!("r_{}", story.workflow)
}

fn cancelled_end(report: Option<Value>) -> TurnEnd {
    TurnEnd {
        stop_reason: "cancelled".to_string(),
        report,
        ..script_end(json!({}))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_5_done_or_closing_failed_workflows_send_back_to_the_writable_node() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-5-rework").await;
    let epic = epic(&bench).await;
    let daemon = Daemon::new();
    daemon
        .report("build", done("built v1"))
        .report("review", revise("tests missing", "add the missing tests"))
        .report("build", done("built v2"))
        .report("review", pass("looks good"));
    let (workflow, _) = child(&bench, &epic, &daemon, &[]).await;
    let build = session_of(&bench, &workflow, "build").await;
    let review = session_of(&bench, &workflow, "review").await;
    bench
        .execute("UPDATE workflows SET verified_commit = 'c0ffee1' WHERE id = ?1", &workflow)
        .await;
    assert_eq!(
        workflow_row(&bench, &workflow).await,
        [json!("done"), json!("done"), Value::Null, json!("c0ffee1")]
    );
    assert_eq!(
        node_rows(&bench, &workflow).await,
        [
            [json!("build"), json!("done"), json!("ready"), json!(0)],
            [json!("review"), json!("done"), json!("ready"), json!(1)]
        ]
    );

    let architect = Actor::Session(epic.architect.clone());
    let (outcome, node, session) = sent(&bench, architect.clone(), send(&workflow, "the login breaks on Safari", None, false)).await;
    assert_eq!((node.as_str(), session.as_str()), ("build", build.as_str()), "the writable node, not the gate");
    let notes = notes_of(&outcome);
    assert_eq!(resolved(&notes), [("build".to_string(), build.clone())]);
    assert!(
        transitions(&notes).contains(&"workflow done->running by TurnStart".to_string()),
        "{notes:?}"
    );
    let (_, input) = turn_effect(&outcome, "c2");
    let (kind, origin, content) = instruction(input);
    assert_eq!((kind.as_str(), origin.as_str()), ("event_envelope", "architect"));
    assert_eq!(content, json!({ "text": "the login breaks on Safari" }));
    assert_eq!(
        workflow_row(&bench, &workflow).await,
        [json!("running"), json!("none"), Value::Null, Value::Null],
        "closing_state, verified_commit and the fault are cleared"
    );
    assert_eq!(
        node_rows(&bench, &workflow).await,
        [
            [json!("build"), json!("active"), json!("running"), json!(0)],
            [json!("review"), json!("done"), json!("ready"), json!(0)]
        ],
        "rounds start over"
    );
    assert!(bench.journal_of(&epic.goal).await.contains(&"workflow.send_resolved".to_string()));

    daemon.report("build", done("fixed Safari")).report("review", pass("verified"));
    bench.drive(&daemon, &outcome).await;
    assert_eq!(workflow_row(&bench, &workflow).await[0], json!("done"), "the chain runs to its end again");

    bench
        .execute(
            "UPDATE workflows SET state = 'failed', closing_state = 'running', fault_kind = 'closing_failed', \
             fault_reason = 'HEAD moved after the gate passed', fault_at = 1, finished_at = NULL, verified_commit = 'c0ffee2' \
             WHERE id = ?1",
            &workflow,
        )
        .await;
    let (outcome, node, session) = sent(&bench, architect, send(&workflow, "repair the worktree", None, false)).await;
    assert_eq!((node.as_str(), session.as_str()), ("build", build.as_str()));
    let notes = notes_of(&outcome);
    assert_eq!(faults(&notes), [("closing_failed".to_string(), "cleared".to_string())]);
    assert!(
        transitions(&notes).contains(&"workflow failed->running by TurnStart".to_string()),
        "{notes:?}"
    );
    assert_eq!(
        workflow_row(&bench, &workflow).await,
        [json!("running"), json!("none"), Value::Null, Value::Null]
    );
    let cleared = faults_journaled(&bench, &epic.goal).await;
    assert_eq!(
        cleared.last(),
        Some(&json!({ "kind": "closing_failed", "reason": "HEAD moved after the gate passed", "action": "cleared" }))
    );
    assert_eq!(status_of(&bench, &review).await, [json!("done"), json!("ready")]);
}

async fn status_of(bench: &Bench, session_id: &str) -> Vec<Value> {
    bench
        .rows("SELECT task_state, status FROM sessions WHERE id = ?1", session_id)
        .await
        .remove(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_5_a_waiting_node_runs_the_message_and_settles_back_to_waiting() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-5-waiting").await;
    let router = bench.router().await;
    let story = story(&bench).await;
    let report = push_review(&bench, &story).await;
    end_turn(
        &bench,
        &story.first,
        &story.turn,
        story.input.clone(),
        json!({ "state": "waiting", "summary": "asked the person" }),
    )
    .await;
    assert_eq!(workflow_row(&bench, &story.workflow).await[0], json!("waiting"));

    let (outcome, node, session) = sent(
        &bench,
        Actor::Session(router.clone()),
        send(&story.workflow, "meanwhile, draft the migration", None, false),
    )
    .await;
    assert_eq!((node.as_str(), session.as_str()), ("build", story.first.as_str()));
    assert_eq!(status_of(&bench, &story.first).await, [json!("active"), json!("running")]);
    assert_eq!(workflow_row(&bench, &story.workflow).await[0], json!("running"));
    assert!(
        transitions(&notes_of(&outcome)).contains(&"workflow waiting->running by TurnStart".to_string()),
        "{:?}",
        notes_of(&outcome)
    );
    let (turn, input) = turn_effect(&outcome, "c2");
    let (kind, origin, _) = instruction(input);
    assert_eq!((kind.as_str(), origin.as_str()), ("event_envelope", "router"));
    let waiting = "SELECT state FROM report_versions WHERE report_id = ?1";
    assert_eq!(bench.rows(waiting, &report).await, [[json!("waiting")]], "the -R stays up");

    end_turn(
        &bench,
        &story.first,
        turn,
        input.clone(),
        json!({ "state": "waiting", "summary": "drafted it, still need the answer" }),
    )
    .await;
    assert_eq!(status_of(&bench, &story.first).await, [json!("waiting"), json!("ready")]);
    assert_eq!(workflow_row(&bench, &story.workflow).await[0], json!("waiting"));
    assert_eq!(bench.rows(waiting, &report).await, [[json!("waiting")]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_5_a_node_reporting_done_over_an_unread_send_reads_it_before_the_chain_moves_on() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-5-unread-send").await;
    let router = Actor::Session(bench.router().await);
    let story = story(&bench).await;
    let (_, node, session) = sent(&bench, router, send(&story.workflow, "also cover the empty form", None, false)).await;
    assert_eq!((node.as_str(), session.as_str()), ("build", story.first.as_str()));
    let inbox = "SELECT kind, origin_kind FROM session_inbox WHERE session_id = ?1 ORDER BY id";
    assert_eq!(
        bench.rows(inbox, &story.first).await,
        [[json!("instruction"), json!("router")]],
        "the running node only queues the message"
    );

    let ended = end_turn(&bench, &story.first, &story.turn, story.input.clone(), done("built v1")).await;
    assert_eq!(
        node_rows(&bench, &story.workflow).await,
        [[json!("build"), json!("active"), json!("running"), json!(0)]],
        "the chain holds until build has read the message"
    );
    assert_eq!(workflow_row(&bench, &story.workflow).await[0], json!("running"));
    assert_eq!(
        journaled(&bench, &story.goal, "workflow.handoff_deferred").await,
        [json!({ "unread_instructions": 1 })]
    );
    let (turn, input) = turn_effect(&ended, "c2");
    let (kind, origin, content) = instruction(input);
    assert_eq!((kind.as_str(), origin.as_str()), ("event_envelope", "router"));
    assert_eq!(content, json!({ "text": "also cover the empty form" }));
    assert_eq!(bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn).await, [[json!("instruction")]]);
    assert_eq!(bench.rows(inbox, &story.first).await, Vec::<Vec<Value>>::new());

    end_turn(&bench, &story.first, turn, input.clone(), done("built v1 with the empty form")).await;
    assert_eq!(status_of(&bench, &story.first).await, [json!("done"), json!("ready")]);
    let review = session_of(&bench, &story.workflow, "review").await;
    assert_eq!(status_of(&bench, &review).await[0], json!("active"));
    assert_eq!(
        journaled(&bench, &story.goal, "workflow.handoff_deferred").await.len(),
        1,
        "a done report over an empty inbox hands over at once"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_5_wrong_node_terminated_goal_pending_terminated_replaced_and_close_failed_are_refused() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-5-refused").await;
    bench.set_capacities(&[("core:harness:script-engine", "c2", 8)]);
    let router = bench.router().await;
    let epic = epic(&bench).await;
    let architect = Actor::Session(epic.architect.clone());
    let idle = Daemon::new();
    let (running, _) = child(&bench, &epic, &idle, &[]).await;
    let build = session_of(&bench, &running, "build").await;

    let err = refused(&bench, architect.clone(), send(&running, "look here", Some("review"), false)).await;
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");
    assert!(err.message.contains("\"build\" of workflow"), "{err}");

    let (pending, _) = child(&bench, &epic, &idle, &[&running]).await;
    assert_eq!(workflow_row(&bench, &pending).await[0], json!("pending"));
    let err = refused(&bench, architect.clone(), send(&pending, "start early", None, false)).await;
    assert_eq!(err.code, TASK_STATE_CONFLICT, "{err}");

    let (stopped, _) = child(&bench, &epic, &idle, &[]).await;
    let stopped_node = session_of(&bench, &stopped, "build").await;
    bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Terminate {
                session_id: stopped_node,
            }),
        )
        .await
        .expect("terminate the node");
    assert_eq!(workflow_row(&bench, &stopped).await[0], json!("terminated"));
    let err = refused(&bench, architect.clone(), send(&stopped, "come back", None, false)).await;
    assert_eq!(err.code, TASK_STATE_CONFLICT, "{err}");

    let owners = Daemon::new();
    owners.report("own", done("owned the ledger"));
    let first_owner = bench.dispatch_module(&epic.architect, owned("ledger")).await.expect("the first owner");
    let (old_owner, _, _) = dispatched(&first_owner);
    bench.drive(&owners, &first_owner).await;
    assert_eq!(workflow_row(&bench, &old_owner).await[0], json!("done"));
    let second_owner = bench.dispatch_module(&epic.architect, owned("ledger")).await.expect("a newer owner");
    let (new_owner, _, _) = dispatched(&second_owner);
    let err = refused(&bench, architect.clone(), send(&old_owner, "own it again", None, false)).await;
    assert_eq!(err.code, TASK_STATE_CONFLICT, "{err}");
    assert!(err.message.contains(&new_owner), "{err}");
    bench
        .execute(
            "UPDATE workflows SET state = 'terminated', replaced = 1, finished_at = 1 WHERE id = ?1",
            &old_owner,
        )
        .await;
    let err = refused(&bench, architect.clone(), send(&old_owner, "own it again", None, false)).await;
    assert_eq!(err.code, TASK_STATE_CONFLICT, "{err}");
    assert!(err.message.contains("replaced"), "{err}");

    let err = refused(&bench, Actor::Session(build.clone()), send(&running, "self", None, false)).await;
    assert_eq!(err.code, AUTHZ_DENIED, "a worker node: {err}");
    let err = refused(&bench, Actor::Session(router.clone()), send(&running, "hi", None, false)).await;
    assert_eq!(err.code, AUTHZ_DENIED, "the Router and a child workflow: {err}");
    let other = story(&bench).await;
    let err = refused(&bench, architect.clone(), send(&other.workflow, "hi", None, false)).await;
    assert_eq!(err.code, AUTHZ_DENIED, "an architect and another goal's workflow: {err}");

    bench
        .execute(
            "UPDATE sessions SET status = 'failed', close_failed = 1, process_alive = 1, error = 'CLOSE_FAILED: pid 7' WHERE id = ?1",
            &build,
        )
        .await;
    let err = refused(&bench, architect.clone(), send(&running, "retry", None, false)).await;
    assert_eq!(err.code, CLOSE_FAILED, "{err}");

    bench.terminate_goal(&epic.goal).await;
    let err = refused(&bench, architect, send(&running, "anyone?", None, false)).await;
    assert_eq!(err.code, GOAL_TERMINATED, "{err}");
    let journal = bench.journal_of(&epic.goal).await;
    assert!(!journal.contains(&"workflow.send_resolved".to_string()), "{journal:?}");
}

fn owned(name: &str) -> ail_engine::zones::orchestration::ModuleDispatch {
    let mut request = module(name);
    request.template = Some("tools/own".to_string());
    request
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_5_send_clears_a_transient_failure_and_an_orphan_block() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-5-recover").await;
    let router = Actor::Session(bench.router().await);

    let failed = story(&bench).await;
    fail_turn(&bench, &failed.first, &failed.turn, failed.input.clone()).await;
    assert_eq!(workflow_row(&bench, &failed.workflow).await[0], json!("failed"));
    let (outcome, _, _) = sent(&bench, router.clone(), send(&failed.workflow, "try smaller steps", None, false)).await;
    assert!(
        transitions(&notes_of(&outcome)).contains(&"workflow failed->running by TurnStart".to_string()),
        "{:?}",
        notes_of(&outcome)
    );
    assert_eq!(
        bench.rows("SELECT task_state, status, error FROM sessions WHERE id = ?1", &failed.first).await,
        [[json!("active"), json!("running"), Value::Null]]
    );
    assert_eq!(workflow_row(&bench, &failed.workflow).await[0], json!("running"));

    let blocked = story(&bench).await;
    end_turn(
        &bench,
        &blocked.first,
        &blocked.turn,
        blocked.input.clone(),
        json!({ "state": "blocked", "summary": "stuck", "reason": "the spec is silent" }),
    )
    .await;
    bench
        .execute(
            "UPDATE workflows SET state = 'failed', fault_kind = 'orphan_blocked', fault_reason = 'nobody answers the block', \
             fault_at = 1 WHERE id = ?1",
            &blocked.workflow,
        )
        .await;
    let (outcome, node, _) = sent(&bench, router, send(&blocked.workflow, "use the old spec", None, false)).await;
    assert_eq!(node, "build");
    let notes = notes_of(&outcome);
    assert_eq!(faults(&notes), [("orphan_blocked".to_string(), "cleared".to_string())]);
    assert!(
        transitions(&notes).contains(&"workflow failed->running by TurnStart".to_string()),
        "{notes:?}"
    );
    assert_eq!(status_of(&bench, &blocked.first).await, [json!("active"), json!("running")]);
    assert_eq!(
        workflow_row(&bench, &blocked.workflow).await,
        [json!("running"), json!("none"), Value::Null, Value::Null]
    );
    assert_eq!(
        faults_journaled(&bench, &blocked.goal).await.last(),
        Some(&json!({ "kind": "orphan_blocked", "reason": "nobody answers the block", "action": "cleared" }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_5_clear_fault_retries_a_failed_node_for_a_person_only() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-5-clear").await;
    let story = story(&bench).await;
    let clear = || OrchestrationCommand::ClearFault {
        workflow_id: story.workflow.clone(),
    };
    let err = bench.orchestrate(Actor::Human, clear()).await.expect_err("nothing to clear");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");

    fail_turn(&bench, &story.first, &story.turn, story.input.clone()).await;
    let err = bench
        .orchestrate(Actor::Session(story.first.clone()), clear())
        .await
        .expect_err("a person clears faults");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");

    let outcome = bench.orchestrate(Actor::Human, clear()).await.expect("the person retries");
    let Reply::Orchestration(OrchestrationReply::Settled { notes }) = &outcome.reply else {
        panic!("not settled: {:?}", outcome.reply);
    };
    assert!(
        transitions(notes).contains(&"workflow failed->running by clear_fault".to_string()),
        "{notes:?}"
    );
    let (turn, input) = turn_effect(&outcome, "c2");
    let (kind, origin, content) = instruction(input);
    assert_eq!((kind.as_str(), origin.as_str()), ("system_info", "engine"));
    assert_eq!(content["error"], json!("HARNESS_ERROR: the provider answered 529 overloaded"));
    assert_eq!(bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn).await, [[json!("resume")]]);
    assert_eq!(status_of(&bench, &story.first).await, [json!("active"), json!("running")]);
}

struct Finished {
    goal: String,
    workflow: String,
    session: String,
    router: Actor,
}

async fn finished_node(bench: &Bench) -> Finished {
    let router = Actor::Session(bench.router().await);
    let (workflow, session) = bench.node("pm", "worker", &["workspace_read", "workspace_write"]).await;
    let (outcome, node, target) = sent(bench, router.clone(), send(&workflow, "build the export", None, false)).await;
    assert_eq!((node.as_str(), target.as_str()), ("check", session.as_str()));
    let (turn, input) = turn_effect(&outcome, "c2");
    bench
        .finish("c2", &session, turn, input.clone(), "end_turn", Some(done("exported")))
        .await;
    let goal = "g_pm".to_string();
    assert_eq!(workflow_row(bench, &workflow).await[0], json!("done"));
    assert_eq!(bench.goal(&goal).await["state"], json!("completed"));
    Finished {
        goal,
        workflow,
        session,
        router,
    }
}

async fn postmortem(bench: &Bench, finished: &Finished) -> Vec<Note> {
    let asked = bench.say(&finished.session, "why did you pick CSV?").await;
    let (turn, input) = turn_effect(&asked, "c2");
    assert_eq!(
        bench.rows("SELECT trigger, is_postmortem FROM turns WHERE id = ?1", turn).await,
        [[json!("user_message"), json!(1)]]
    );
    assert_eq!(status_of(bench, &finished.session).await, [json!("done"), json!("running")]);
    assert_eq!(workflow_row(bench, &finished.workflow).await[0], json!("done"));
    bench.clock.advance(10_000);
    let answered = bench
        .finish("c2", &finished.session, turn, input.clone(), "end_turn", None)
        .await;
    let notes = [notes_of(&asked), notes_of(&answered)].concat();
    assert_eq!(status_of(bench, &finished.session).await, [json!("done"), json!("ready")]);
    notes
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_7_a_postmortem_chat_leaves_the_done_workflow_still_and_a_send_reopens_it() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-7-still").await;
    let finished = finished_node(&bench).await;
    let notes = postmortem(&bench, &finished).await;
    assert!(
        !notes.iter().any(|note| matches!(note, Note::WorkflowTransition { .. })),
        "the workflow does not flicker: {notes:?}"
    );
    assert_eq!(workflow_row(&bench, &finished.workflow).await[0], json!("done"));

    let (outcome, node, session) =
        sent(&bench, finished.router.clone(), send(&finished.workflow, "add a JSON export too", None, false)).await;
    assert_eq!((node.as_str(), session.as_str()), ("check", finished.session.as_str()));
    assert!(
        transitions(&notes_of(&outcome)).contains(&"workflow done->running by TurnStart".to_string()),
        "{:?}",
        notes_of(&outcome)
    );
    assert_eq!(
        workflow_row(&bench, &finished.workflow).await,
        [json!("running"), json!("none"), Value::Null, Value::Null]
    );
    let (turn, _) = turn_effect(&outcome, "c2");
    assert_eq!(
        bench.rows("SELECT trigger, is_postmortem FROM turns WHERE id = ?1", turn).await,
        [[json!("instruction"), json!(0)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_7_a_completed_goal_stays_through_postmortem_and_reruns_on_a_router_send() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e06-7-goal").await;
    let finished = finished_node(&bench).await;
    let notes = postmortem(&bench, &finished).await;
    assert!(
        !notes.iter().any(|note| matches!(note, Note::GoalTransition { .. })),
        "the goal does not move: {notes:?}"
    );
    assert_eq!(bench.goal(&finished.goal).await["state"], json!("completed"));

    let (outcome, _, _) =
        sent(&bench, finished.router.clone(), send(&finished.workflow, "the export misses a column", None, false)).await;
    assert!(
        transitions(&notes_of(&outcome)).contains(&format!("goal completed->running by workflow {} running", finished.workflow)),
        "{:?}",
        notes_of(&outcome)
    );
    let goal = bench.goal(&finished.goal).await;
    assert_eq!((&goal["state"], &goal["finished_at"]), (&json!("running"), &Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_interrupt_cancels_the_running_turn_and_delivers_at_once() {
    let dir = temp_dir();
    let bench = send_bench(dir.path(), "dev-e07-8-interrupt").await;
    let router = Actor::Session(bench.router().await);
    let story = story(&bench).await;

    let (outcome, _, _) = sent(&bench, router.clone(), send(&story.workflow, "stop; fix the build first", None, true)).await;
    let SessionsEffect::Cancel { session_id, turn_id } = only_effect(&outcome, "c2") else {
        panic!("the running turn is cancelled: {:?}", outcome.effects);
    };
    assert_eq!((session_id.as_str(), turn_id.as_str()), (story.first.as_str(), story.turn.as_str()));
    assert_eq!(workflow_row(&bench, &story.workflow).await[0], json!("running"));
    let resolution = journaled(&bench, &story.goal, "workflow.send_resolved").await.remove(0);
    assert_eq!(
        (&resolution["target_node_id"], &resolution["interrupt"], &resolution["interrupted"]),
        (&json!("build"), &json!(true), &json!(true))
    );

    let ended = bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: story.first.clone(),
                turn_id: story.turn.clone(),
                input: story.input.clone(),
                end: cancelled_end(None),
                inspected: None,
            }),
        )
        .await
        .expect("the cancelled turn ends");
    let (next, input) = turn_effect(&ended, "c2");
    let (kind, origin, content) = instruction(input);
    assert_eq!((kind.as_str(), origin.as_str()), ("event_envelope", "router"));
    assert_eq!(content["text"], json!("stop; fix the build first"));
    assert!(transitions(&notes_of(&ended)).is_empty(), "{:?}", notes_of(&ended));
    assert_eq!(
        workflow_row(&bench, &story.workflow).await,
        [json!("running"), json!("none"), Value::Null, Value::Null]
    );
    assert_eq!(
        bench.rows("SELECT outcome FROM turns WHERE id = ?1", &story.turn).await,
        [[json!("cancelled")]]
    );

    let next = next.to_string();
    let input = input.clone();
    let (outcome, _, _) = sent(&bench, router, send(&story.workflow, "and skip the docs", None, true)).await;
    assert!(matches!(only_effect(&outcome, "c2"), SessionsEffect::Cancel { .. }));
    let raced = end_turn(&bench, &story.first, &next, input, done("fixed the build")).await;
    let notes = notes_of(&raced);
    assert!(
        !notes.iter().any(|note| matches!(note, Note::ChainMoved { .. } | Note::ReportRejected { .. })),
        "the interrupted turn's report is void: {notes:?}"
    );
    let (_, input) = turn_effect(&raced, "c2");
    assert_eq!(instruction(input).2["text"], json!("and skip the docs"));
    assert_eq!(bench.rows("SELECT outcome FROM turns WHERE id = ?1", &next).await, [[json!("cancelled")]]);
    assert_eq!(status_of(&bench, &story.first).await, [json!("active"), json!("running")]);
    assert_eq!(workflow_row(&bench, &story.workflow).await[0], json!("running"));
    let all = all_notes(&[outcome, raced]);
    assert!(faults(&all).is_empty(), "no driver_lost: {all:?}");
}
