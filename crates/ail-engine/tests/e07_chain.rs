mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{
    Dispatch, ModuleDispatch, OrchestrationCommand, PENDING_ASYNC_ON_DONE, workflow_state, workflow_subtitle,
};
use ail_engine::zones::reports::{ReportsCommand, ReportsReply};
use ail_engine::zones::sessions::{
    CONFLICTING_REPORT_STATE, INVALID_REPORT, NewSession, Note, Owner, SessionsCommand, SessionsEffect, Settings,
    TurnInput, WAITING_WITHOUT_REVIEW_REPORT,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{
    Bench, Daemon, all_notes, dispatched, end_turn, goal_created, notes as notes_of, only_effect, opened, script_input,
    transitions, turn_effect,
};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const CHAIN_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: builder, executor: script, script: {mode: report_file, argv: [build], timeout_s: 30}, permissions: [workspace_read]}
  - {name: reviewer, executor: script, script: {mode: report_file, argv: [review], timeout_s: 30}, permissions: [workspace_read]}
  - {name: planner, executor: script, script: {mode: report_file, argv: [plan], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch, module_dispatch]}
  - {name: owner, executor: script, script: {mode: report_file, argv: [own], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch]}
workflows:
  - name: build-review
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: build, role: builder}
      - {node: review, role: reviewer, rollback_to: build, max_rounds: 1}
  - name: architect-review
    role_class: architect
    graph: execute
    closing_mode: none
    chain:
      - {node: plan, role: planner}
      - {node: plan-review, role: reviewer, rollback_to: plan, max_rounds: 2}
  - name: module-review
    role_class: module_owner
    graph: execute
    closing_mode: none
    chain:
      - {node: own, role: owner}
      - {node: own-review, role: reviewer, rollback_to: own, max_rounds: 2}
";

struct Chain {
    goal: String,
    workflow: String,
    first: String,
}

async fn chain_bench(dir: &Path, instance: &str) -> Bench {
    let bench = Bench::open(dir, instance).await;
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "c4a1e".to_string()),
                ]),
                files: BTreeMap::from([
                    ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
                    ("tools/.ail/plugin.yaml".to_string(), CHAIN_PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push the chain templates");
    assert!(
        matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
        "{:?}",
        pushed.reply
    );
    bench
}

async fn story(bench: &Bench, template: Option<&str>) -> (Chain, Outcome) {
    let created = bench.create("Story", template, "build and review").await.expect("create the Story");
    let (goal, workflow, first, _) = goal_created(&created);
    (Chain { goal, workflow, first }, created)
}

async fn worker(bench: &Bench) -> (Chain, String, TurnInput) {
    let (chain, _) = story(bench, None).await;
    let (turn, script) = opened(bench, &chain.first).await;
    (chain, turn, script_input(script))
}

fn work(title: &str, depends_on: &[&str]) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowDispatch(Dispatch {
        project: "app".to_string(),
        template: "implement".to_string(),
        title: title.to_string(),
        request: format!("{title}, please"),
        goal_id: None,
        task_id: None,
        depends_on: depends_on.iter().map(|id| id.to_string()).collect(),
        basis: Vec::new(),
        target_paths: Vec::new(),
        replaces: None,
        idempotency_key: None,
    })
}

fn module(template: &str) -> OrchestrationCommand {
    OrchestrationCommand::ModuleDispatch(ModuleDispatch {
        project: "app".to_string(),
        module_name: "ledger".to_string(),
        title: "own the ledger".to_string(),
        request: "own the ledger module".to_string(),
        template: Some(template.to_string()),
        task_id: None,
        depends_on: Vec::new(),
        basis: Vec::new(),
        replaces: None,
        adopt_children: None,
        idempotency_key: None,
    })
}

fn done(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary })
}

fn revise(summary: &str, reason: &str) -> Value {
    json!({ "state": "done", "summary": summary, "verdict": "revise", "reason": reason })
}

fn moves(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::ChainMoved {
                from_node,
                to_node,
                rounds,
                max_rounds,
                ..
            } => Some(format!(
                "{from_node}->{to_node} {rounds}/{}",
                max_rounds.map_or_else(|| "-".to_string(), |max| max.to_string())
            )),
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

fn task_moves(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::SessionState {
                session_id, field, from, to, ..
            } if field == "task_state" => Some(format!("{session_id} {from}->{to}")),
            _ => None,
        })
        .collect()
}

fn count(journal: &[String], kind: &str) -> usize {
    journal.iter().filter(|entry| entry.as_str() == kind).count()
}

async fn nodes(bench: &Bench, workflow_id: &str) -> Vec<Vec<Value>> {
    bench
        .rows(
            "SELECT node_id, task_state, rounds FROM sessions WHERE workflow_id = ?1 ORDER BY created_at, id",
            workflow_id,
        )
        .await
}

async fn live(bench: &Bench, workflow_id: &str) -> Vec<Vec<Value>> {
    bench
        .rows(
            "SELECT node_id, task_state FROM sessions WHERE workflow_id = ?1 AND task_state IN ('active', 'waiting', 'blocked')",
            workflow_id,
        )
        .await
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

async fn status(bench: &Bench, session_id: &str) -> Vec<Vec<Value>> {
    bench.rows("SELECT status, task_state FROM sessions WHERE id = ?1", session_id).await
}

async fn rejected_twice(bench: &Bench, session_id: &str, turn: &str, input: TurnInput, report: Value) -> Vec<Note> {
    let first = end_turn(bench, session_id, turn, input, report.clone()).await;
    let (retry, input) = turn_effect(&first, "c2");
    assert_eq!(input.blocks[0].origin_kind, "engine", "the first rejection bounces the report: {:?}", input.blocks);
    let second = end_turn(bench, session_id, retry, input.clone(), report).await;
    [notes_of(&first), notes_of(&second)].concat()
}

async fn state(bench: &Bench, workflow_id: &str) -> Value {
    bench.workflow(workflow_id).await["state"].clone()
}

async fn reviews(bench: &Bench, workflow_id: &str) -> Vec<Vec<Value>> {
    bench
        .rows(
            "SELECT v.version, v.state, v.pushed_by_session FROM reports r JOIN report_versions v ON v.report_id = r.id \
             WHERE r.workflow_id = ?1 ORDER BY v.version",
            workflow_id,
        )
        .await
}

async fn report_id(bench: &Bench, workflow_id: &str) -> String {
    let rows = bench.rows("SELECT id FROM reports WHERE workflow_id = ?1 AND kind = 'R'", workflow_id).await;
    rows[0][0].as_str().expect("a report id").to_string()
}

async fn resolve(bench: &Bench, command: ReportsCommand) -> (Outcome, Vec<Note>) {
    let outcome = bench
        .apply(Actor::Human, Command::Reports(command))
        .await
        .expect("the person resolves the review report");
    let Reply::Reports(ReportsReply::Resolved { notes, .. }) = &outcome.reply else {
        panic!("not a resolved review report: {:?}", outcome.reply);
    };
    let notes = notes.clone();
    (outcome, notes)
}

async fn push_review(bench: &Bench, chain: &Chain) -> String {
    bench
        .execute(
            "INSERT INTO reports (id, workflow_id, kind, created_at) VALUES ('r_' || ?1, ?1, 'R', 0)",
            &chain.workflow,
        )
        .await;
    bench
        .execute(
            "INSERT INTO report_versions (report_id, version, kind, title, question, pushed_by_session, state, created_at) \
             SELECT 'r_' || workflow_id, 1, 'R', 'pick one', '{\"text\":\"which one?\"}', id, 'waiting', 0 FROM sessions WHERE id = ?1",
            &chain.first,
        )
        .await;
    format!("r_{}", chain.workflow)
}

async fn start_job(bench: &Bench, session_id: &str) {
    bench
        .execute(
            "INSERT INTO background_jobs (id, session_id, client, call_id, command, state, log_path, created_at, started_at) \
             VALUES ('job_' || ?1, ?1, 'c2', 'call-job', 'cargo test', 'running', 'jobs/job.log', 0, 0)",
            session_id,
        )
        .await;
}

async fn start_call(bench: &Bench, session_id: &str) {
    let created = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::Session {
                    parent_session_id: session_id.to_string(),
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
    bench
        .execute(
            "INSERT INTO sub_session_calls (id, parent_session_id, child_session_id, preset, state, created_at) \
             SELECT 'call_' || id, parent_session_id, id, 'reviewer', 'pending', 0 FROM sessions WHERE id = ?1",
            child,
        )
        .await;
}

async fn view(bench: &Bench, workflow_id: &str) -> (&'static str, Option<&'static str>) {
    let workflow_id = workflow_id.to_string();
    bench
        .read(move |conn| Ok((workflow_state(conn, &workflow_id)?, workflow_subtitle(conn, &workflow_id)?)))
        .await
        .expect("derive the workflow state and subtitle")
}

async fn escalate(bench: &Bench) -> (Chain, String, Vec<Outcome>) {
    let (chain, created) = story(bench, Some("tools/build-review")).await;
    let daemon = Daemon::new();
    daemon
        .report("build", done("built v1"))
        .report("review", revise("tests missing", "add the missing tests"))
        .report("build", done("built v2"))
        .report("review", revise("still flaky", "the new tests are flaky"));
    let answered = bench.drive(&daemon, &created).await;
    let review = session_of(bench, &chain.workflow, "review").await;
    (chain, review, answered)
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_chain_hands_over_rolls_back_and_escalates_at_max_rounds() {
    let dir = temp_dir();
    let bench = chain_bench(dir.path(), "dev-e07-2-chain").await;
    let (chain, review, answered) = escalate(&bench).await;
    let notes = all_notes(&answered);
    assert_eq!(moves(&notes), ["build->review 0/-", "review->build 1/1", "build->review 0/-"]);

    let handover = answered
        .iter()
        .find(|outcome| moves(&notes_of(outcome)) == ["build->review 0/-"])
        .expect("the first hand-over");
    let handover = notes_of(handover);
    assert_eq!(task_moves(&handover), [format!("{} active->done", chain.first)]);
    assert!(
        handover.iter().any(|note| matches!(note, Note::SessionCreated { session_id, task_state, .. }
            if session_id == &review && task_state.as_deref() == Some("active"))),
        "the review node opens active in the same transaction: {handover:?}"
    );

    let rollback = answered
        .iter()
        .find(|outcome| moves(&notes_of(outcome)) == ["review->build 1/1"])
        .expect("the rollback");
    assert_eq!(
        task_moves(&notes_of(rollback)),
        [format!("{review} active->done"), format!("{} done->active", chain.first)]
    );
    let (_, input) = turn_effect(rollback, "c2");
    let [block] = input.blocks.as_slice() else {
        panic!("the rollback brings one instruction: {input:?}");
    };
    assert_eq!((block.kind.as_str(), block.origin_kind.as_str()), ("event_envelope", "engine"));
    assert_eq!(
        (&block.content["text"], &block.content["verdict"], &block.content["rounds"], &block.content["max_rounds"]),
        (&json!("add the missing tests"), &json!("revise"), &json!(1), &json!(1))
    );

    assert_eq!(
        nodes(&bench, &chain.workflow).await,
        [[json!("build"), json!("done"), json!(0)], [json!("review"), json!("waiting"), json!(1)]],
        "the rollback reused the build session"
    );
    assert_eq!(live(&bench, &chain.workflow).await, [[json!("review"), json!("waiting")]]);
    assert_eq!(
        transitions(&notes),
        [
            "workflow running->waiting by report".to_string(),
            format!("goal running->waiting by workflow {} waiting", chain.workflow),
        ],
        "the workflow stays running through hand-overs and rollbacks"
    );
    assert_eq!(state(&bench, &chain.workflow).await, json!("waiting"));
    assert_eq!(reviews(&bench, &chain.workflow).await, [[json!(1), json!("waiting"), json!(review)]]);
    let question = bench
        .rows(
            "SELECT v.question FROM reports r JOIN report_versions v ON v.report_id = r.id WHERE r.workflow_id = ?1",
            &chain.workflow,
        )
        .await;
    let question: Value = serde_json::from_str(question[0][0].as_str().expect("a question")).expect("the question is JSON");
    assert_eq!(
        (&question["title"], &question["question"], &question["evidence"]),
        (
            &json!("review reached max_rounds 1"),
            &json!("How should node review go on?"),
            &json!(["the new tests are flaky"])
        )
    );
    assert!(
        question["ask"].as_str().is_some_and(|ask| ask.contains("node review asked for revise 1 times")),
        "{question}"
    );

    let journal = bench.journal_of(&chain.goal).await;
    assert_eq!(count(&journal, "workflow.chain_moved"), 3);
    assert_eq!(count(&journal, "report.pushed"), 1);
    let logged = bench
        .rows(
            "SELECT detail FROM journal WHERE goal_id = ?1 AND kind = 'workflow.chain_moved' ORDER BY id",
            &chain.goal,
        )
        .await;
    let rolled: Value = serde_json::from_str(logged[1][0].as_str().expect("a detail")).expect("the detail is JSON");
    assert_eq!(
        rolled,
        json!({ "from_node": "review", "to_node": "build", "rounds": 1, "max_rounds": 1 })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_report_contract_rejects_bad_verdicts() {
    let dir = temp_dir();
    let bench = chain_bench(dir.path(), "dev-e07-2-contract").await;
    let cases = [
        ("build", json!({ "state": "done", "summary": "built", "verdict": "pass" }), "has no rollback_to"),
        ("review", done("looks fine"), "needs verdict pass or revise"),
        ("review", json!({ "state": "done", "summary": "hmm", "verdict": "maybe" }), "is not pass or revise"),
        ("review", json!({ "state": "done", "summary": "redo", "verdict": "revise" }), "needs a reason"),
        (
            "review",
            json!({ "state": "blocked", "summary": "stuck", "reason": "no spec", "verdict": "pass" }),
            "verdict goes only with state done",
        ),
    ];
    for (node, report, why) in cases {
        let (chain, created) = story(&bench, Some("tools/build-review")).await;
        let daemon = Daemon::new();
        if node == "review" {
            daemon.report("build", done("built"));
        }
        daemon.report(node, report.clone());
        daemon.report(node, report);
        let notes = all_notes(&bench.drive(&daemon, &created).await);
        let rejections = rejected(&notes);
        let [(code, message), again] = rejections.as_slice() else {
            panic!("{why}: {notes:?}");
        };
        assert_eq!(code, INVALID_REPORT, "{why}");
        assert!(message.contains(why), "{why}: {message}");
        assert_eq!(again, &rejections[0], "{why}: the bounced report is rejected again");
        assert!(moves(&notes).len() <= 1, "{why}: a rejected report moves nothing: {notes:?}");
        let session = session_of(&bench, &chain.workflow, node).await;
        assert_eq!(status(&bench, &session).await, [[json!("failed"), json!("active")]], "{why}");
        assert_eq!(state(&bench, &chain.workflow).await, json!("failed"), "{why}");
        assert_eq!(count(&bench.journal_of(&chain.goal).await, "workflow.report_rejected"), 2, "{why}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_async_waits_keep_the_workflow_running_with_a_subtitle() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-2-async").await;
    let (chain, turn, input) = worker(&bench).await;
    start_job(&bench, &chain.first).await;
    assert_eq!(view(&bench, &chain.workflow).await, ("running", None), "a running turn needs no subtitle");

    let ended = end_turn(
        &bench,
        &chain.first,
        &turn,
        input,
        json!({ "state": "progress", "summary": "tests run in the background" }),
    )
    .await;
    assert!(rejected(&notes_of(&ended)).is_empty(), "{:?}", notes_of(&ended));
    assert!(ended.effects.is_empty(), "the job wakes the session later: {:?}", ended.effects);
    assert_eq!(status(&bench, &chain.first).await, [[json!("ready"), json!("active")]]);
    assert_eq!(state(&bench, &chain.workflow).await, json!("running"));
    assert_eq!(view(&bench, &chain.workflow).await, ("running", Some("background_job")));

    bench
        .execute(
            "UPDATE background_jobs SET state = 'exited', exit_code = 0, ended_at = 5 WHERE session_id = ?1",
            &chain.first,
        )
        .await;
    start_call(&bench, &chain.first).await;
    assert_eq!(view(&bench, &chain.workflow).await, ("running", Some("sub_session_call")));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_3_orchestrator_with_open_children_cannot_close() {
    let dir = temp_dir();
    let bench = chain_bench(dir.path(), "dev-e07-3-guard").await;
    let created = bench.create("Epic", None, "rebuild billing").await.expect("create the Epic");
    let (_, architect, plan, _) = goal_created(&created);
    let (turn, input) = opened(&bench, &plan).await;
    let first = bench.orchestrate(Actor::Session(plan.clone()), work("schema", &[])).await.expect("dispatch");
    let (first_id, _, _) = dispatched(&first);
    let second = bench
        .orchestrate(Actor::Session(plan.clone()), work("api", &[first_id.as_str()]))
        .await
        .expect("dispatch a dependent worker");
    let (second_id, second_state, _) = dispatched(&second);
    assert_eq!(second_state, "pending");
    let ended = end_turn(&bench, &plan, &turn, script_input(input), done("planned")).await;
    let notes = notes_of(&ended);
    let rejections = rejected(&notes);
    let [(code, message)] = rejections.as_slice() else {
        panic!("{notes:?}");
    };
    assert_eq!(code, INVALID_REPORT);
    assert!(
        message.contains(&format!("{first_id} (running)")) && message.contains(&format!("{second_id} (pending)")),
        "{message}"
    );
    assert_eq!(state(&bench, &architect).await, json!("running"), "a chain without a review cannot exit early");

    let created = bench
        .create("Epic", Some("tools/architect-review"), "split payments")
        .await
        .expect("create the Epic");
    let (_, architect, plan, _) = goal_created(&created);
    let (turn, input) = opened(&bench, &plan).await;
    let child = bench
        .orchestrate(Actor::Session(plan.clone()), work("entries", &[]))
        .await
        .expect("dispatch an approved worker");
    let (child_id, _, _) = dispatched(&child);
    let daemon = Daemon::new();
    daemon.report("plan-review", json!({ "state": "done", "summary": "plan holds", "verdict": "pass" }));
    let ended = end_turn(&bench, &plan, &turn, script_input(input), done("planned")).await;
    let reviewed = bench.drive(&daemon, &ended).await;
    let notes = [notes_of(&ended), all_notes(&reviewed)].concat();
    assert!(rejected(&notes).is_empty(), "{notes:?}");
    assert_eq!(
        moves(&notes),
        ["plan->plan-review 0/-", "plan-review->plan 0/2"],
        "the pass hands the token back while {child_id} runs"
    );
    assert_eq!(live(&bench, &architect).await, [[json!("plan"), json!("active")]]);
    assert_eq!(state(&bench, &architect).await, json!("running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_3_orchestrator_chains_close_once_children_finish() {
    let dir = temp_dir();
    let bench = chain_bench(dir.path(), "dev-e07-3-close").await;
    let created = bench
        .create("Epic", Some("tools/architect-review"), "split payments")
        .await
        .expect("create the Epic");
    let (goal, architect, plan, _) = goal_created(&created);
    let (plan_turn, plan_input) = opened(&bench, &plan).await;
    let owner = bench
        .orchestrate(Actor::Session(plan.clone()), module("tools/module-review"))
        .await
        .expect("dispatch a module owner");
    let (owner_id, _, owner_session) = dispatched(&owner);
    let owner_session = owner_session.expect("the owner session");
    let (own_turn, own_input) = opened(&bench, &owner_session).await;
    let child = bench
        .orchestrate(Actor::Session(owner_session.clone()), work("entries", &[]))
        .await
        .expect("the module owner dispatches a worker");
    let (child_id, _, _) = dispatched(&child);

    let daemon = Daemon::new();
    daemon
        .report("work", done("entries ready"))
        .report("own-review", json!({ "state": "done", "summary": "ledger holds", "verdict": "pass" }))
        .report("plan-review", json!({ "state": "done", "summary": "plan holds", "verdict": "pass" }));
    bench.drive(&daemon, &child).await;
    assert_eq!(state(&bench, &child_id).await, json!("done"));

    let owned = end_turn(&bench, &owner_session, &own_turn, script_input(own_input), done("ledger owned")).await;
    let reviewed = bench.drive(&daemon, &owned).await;
    let notes = [notes_of(&owned), all_notes(&reviewed)].concat();
    assert!(rejected(&notes).is_empty(), "{notes:?}");
    assert_eq!(moves(&notes), ["own->own-review 0/-"]);
    assert_eq!(
        nodes(&bench, &owner_id).await,
        [[json!("own"), json!("done"), json!(0)], [json!("own-review"), json!("done"), json!(0)]]
    );
    assert_eq!(state(&bench, &owner_id).await, json!("done"));

    let planned = end_turn(&bench, &plan, &plan_turn, script_input(plan_input), done("planned")).await;
    let closed = bench.drive(&daemon, &planned).await;
    let notes = [notes_of(&planned), all_notes(&closed)].concat();
    assert!(rejected(&notes).is_empty(), "{notes:?}");
    assert_eq!(moves(&notes), ["plan->plan-review 0/-"]);
    assert_eq!(
        transitions(&notes).last(),
        Some(&format!("goal running->completed by workflow {architect} done"))
    );
    let row = bench.workflow(&architect).await;
    assert_eq!((&row["state"], &row["closing_state"]), (&json!("done"), &json!("done")));
    assert_eq!(bench.goal(&goal).await["state"], json!("completed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_4_reports_that_ignore_a_waiting_review_conflict() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-4-conflict").await;
    for report in [
        done("tidied"),
        json!({ "state": "blocked", "summary": "stuck", "reason": "the spec is silent" }),
        json!({ "state": "progress", "summary": "later", "wake_after_s": 30 }),
    ] {
        let (chain, turn, input) = worker(&bench).await;
        push_review(&bench, &chain).await;
        let notes = rejected_twice(&bench, &chain.first, &turn, input, report.clone()).await;
        let codes: Vec<String> = rejected(&notes).into_iter().map(|(code, _)| code).collect();
        assert_eq!(codes, [CONFLICTING_REPORT_STATE, CONFLICTING_REPORT_STATE], "{report}");
        assert_eq!(status(&bench, &chain.first).await, [[json!("failed"), json!("active")]], "{report}");
        assert_eq!(count(&bench.journal_of(&chain.goal).await, "workflow.report_rejected"), 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_9_a_report_ignoring_a_waiting_review_is_bounced_and_the_echo_then_passes() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-9-conflict").await;
    let (chain, turn, input) = worker(&bench).await;
    push_review(&bench, &chain).await;
    let ended = end_turn(&bench, &chain.first, &turn, input, done("tidied")).await;
    let notes = notes_of(&ended);
    let codes: Vec<String> = rejected(&notes).into_iter().map(|(code, _)| code).collect();
    assert_eq!(codes, [CONFLICTING_REPORT_STATE]);
    assert!(transitions(&notes).is_empty(), "{notes:?}");
    let (retry, input) = turn_effect(&ended, "c2");
    let [block] = input.blocks.as_slice() else {
        panic!("the bounce is the next input: {input:?}");
    };
    assert_eq!((block.origin_kind.as_str(), &block.content["code"]), ("engine", &json!(CONFLICTING_REPORT_STATE)));
    assert_eq!(status(&bench, &chain.first).await, [[json!("running"), json!("active")]]);

    let echoed = end_turn(
        &bench,
        &chain.first,
        retry,
        input.clone(),
        json!({ "state": "waiting", "summary": "asked the person" }),
    )
    .await;
    assert!(rejected(&notes_of(&echoed)).is_empty(), "{:?}", notes_of(&echoed));
    assert_eq!(status(&bench, &chain.first).await, [[json!("ready"), json!("waiting")]]);
    assert_eq!(state(&bench, &chain.workflow).await, json!("waiting"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_4_waiting_echo_or_withdraw_lets_the_report_through() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-4-echo").await;
    let (chain, turn, input) = worker(&bench).await;
    let report = push_review(&bench, &chain).await;
    let ended = end_turn(
        &bench,
        &chain.first,
        &turn,
        input,
        json!({ "state": "waiting", "summary": "asked the person" }),
    )
    .await;
    let notes = notes_of(&ended);
    assert!(rejected(&notes).is_empty(), "{notes:?}");
    assert_eq!(task_moves(&notes), [format!("{} active->waiting", chain.first)]);
    assert_eq!(state(&bench, &chain.workflow).await, json!("waiting"));

    let (answered, notes) = resolve(
        &bench,
        ReportsCommand::Answer {
            report_id: report.clone(),
            version: 1,
            answer: "take the first".to_string(),
        },
    )
    .await;
    assert_eq!(task_moves(&notes), [format!("{} waiting->active", chain.first)]);
    assert_eq!(state(&bench, &chain.workflow).await, json!("running"));
    assert_eq!(
        bench.rows("SELECT state, answer FROM report_versions WHERE report_id = ?1", &report).await,
        [[json!("answered"), json!("take the first")]]
    );
    let (turn, input) = turn_effect(&answered, "c2");
    let [block] = input.blocks.as_slice() else {
        panic!("the answer is the next input: {input:?}");
    };
    assert_eq!((block.origin_kind.as_str(), &block.content["text"]), ("human", &json!("take the first")));
    let ended = end_turn(&bench, &chain.first, turn, input.clone(), done("took the first")).await;
    assert!(rejected(&notes_of(&ended)).is_empty());
    assert_eq!(state(&bench, &chain.workflow).await, json!("done"));

    let (chain, turn, input) = worker(&bench).await;
    let report = push_review(&bench, &chain).await;
    bench
        .execute(
            "UPDATE report_versions SET state = 'withdrawn', withdrawn_reason = 'moot', resolved_at = 1 WHERE report_id = ?1",
            &report,
        )
        .await;
    let ended = end_turn(&bench, &chain.first, &turn, input, done("tidied anyway")).await;
    assert!(rejected(&notes_of(&ended)).is_empty(), "{:?}", notes_of(&ended));
    assert_eq!(state(&bench, &chain.workflow).await, json!("done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_4_waiting_without_a_review_and_terminated_are_rejected() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-4-invalid").await;
    for (report, code, why) in [
        (
            json!({ "state": "waiting", "summary": "asked nobody" }),
            WAITING_WITHOUT_REVIEW_REPORT,
            "no review report waiting",
        ),
        (
            json!({ "state": "terminated", "summary": "giving up" }),
            INVALID_REPORT,
            "state \"terminated\" is not done, blocked, progress or waiting",
        ),
    ] {
        let (chain, turn, input) = worker(&bench).await;
        let notes = rejected_twice(&bench, &chain.first, &turn, input, report).await;
        let rejections = rejected(&notes);
        let [(got, message), again] = rejections.as_slice() else {
            panic!("{why}: {notes:?}");
        };
        assert_eq!(again, &rejections[0], "{why}");
        assert_eq!(got, code);
        assert!(message.contains(why), "{message}");
        assert_eq!(status(&bench, &chain.first).await, [[json!("failed"), json!("active")]]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_4_a_person_resolving_within_the_turn_does_not_misfire() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-4-early").await;
    for skip in [false, true] {
        let (chain, turn, input) = worker(&bench).await;
        let report = push_review(&bench, &chain).await;
        let command = if skip {
            ReportsCommand::Skip {
                report_id: report.clone(),
                version: 1,
                reason: None,
            }
        } else {
            ReportsCommand::Answer {
                report_id: report.clone(),
                version: 1,
                answer: "the first".to_string(),
            }
        };
        let (resolved, notes) = resolve(&bench, command).await;
        assert!(resolved.effects.is_empty(), "the answer waits for the running turn: {:?}", resolved.effects);
        assert!(task_moves(&notes).is_empty(), "{notes:?}");

        let ended = end_turn(
            &bench,
            &chain.first,
            &turn,
            input,
            json!({ "state": "waiting", "summary": "asked the person" }),
        )
        .await;
        let notes = notes_of(&ended);
        assert!(rejected(&notes).is_empty(), "skip {skip}: {notes:?}");
        assert_eq!(
            task_moves(&notes),
            [format!("{} active->waiting", chain.first), format!("{} waiting->active", chain.first)],
            "skip {skip}"
        );
        let (next, _) = turn_effect(&ended, "c2");
        assert_eq!(bench.rows("SELECT trigger FROM turns WHERE id = ?1", next).await, [[json!("report_reply")]]);
        assert_eq!(state(&bench, &chain.workflow).await, json!("running"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_done_with_pending_async_is_rejected() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e07-8-async").await;
    for wait in ["background_job", "sub_session_call"] {
        let (chain, turn, input) = worker(&bench).await;
        if wait == "background_job" {
            start_job(&bench, &chain.first).await;
        } else {
            start_call(&bench, &chain.first).await;
        }
        let notes = rejected_twice(&bench, &chain.first, &turn, input, done("all done")).await;
        let rejections = rejected(&notes);
        let [(code, message), again] = rejections.as_slice() else {
            panic!("{wait}: {notes:?}");
        };
        assert_eq!(again, &rejections[0], "{wait}");
        assert_eq!(code, PENDING_ASYNC_ON_DONE);
        assert!(message.contains(wait), "{message}");
        assert_eq!(status(&bench, &chain.first).await, [[json!("failed"), json!("active")]]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_answer_after_max_rounds_buys_exactly_one_more_rollback() {
    let dir = temp_dir();
    let bench = chain_bench(dir.path(), "dev-e07-8-rounds").await;
    let (chain, review, _) = escalate(&bench).await;
    let report = report_id(&bench, &chain.workflow).await;
    let Err(refused) = bench
        .apply(
            Actor::Engine,
            Command::Reports(ReportsCommand::Answer {
                report_id: report.clone(),
                version: 1,
                answer: "go on".to_string(),
            }),
        )
        .await
    else {
        panic!("only a person answers a review report");
    };
    assert_eq!(refused.code, AUTHZ_DENIED);

    let (answered, notes) = resolve(
        &bench,
        ReportsCommand::Answer {
            report_id: report.clone(),
            version: 1,
            answer: "try once more".to_string(),
        },
    )
    .await;
    assert_eq!(task_moves(&notes), [format!("{review} waiting->active")]);
    assert_eq!(
        transitions(&notes),
        [
            "workflow waiting->running by TurnStart".to_string(),
            format!("goal waiting->running by workflow {} running", chain.workflow),
        ]
    );
    assert_eq!(
        nodes(&bench, &chain.workflow).await,
        [[json!("build"), json!("done"), json!(0)], [json!("review"), json!("active"), json!(0)]],
        "the answer gives the gate one more round"
    );
    let daemon = Daemon::new();
    daemon
        .report("review", revise("flaky again", "one test still flakes"))
        .report("build", done("built v3"))
        .report("review", revise("not yet", "it still flakes"));
    let rerun = bench.drive(&daemon, &answered).await;
    assert_eq!(
        moves(&all_notes(&rerun)),
        ["review->build 1/1", "build->review 0/-"],
        "exactly one more rollback, then the person decides again"
    );
    assert_eq!(
        nodes(&bench, &chain.workflow).await,
        [[json!("build"), json!("done"), json!(0)], [json!("review"), json!("waiting"), json!(1)]]
    );
    assert_eq!(
        reviews(&bench, &chain.workflow).await,
        [[json!(1), json!("answered"), json!(review)], [json!(2), json!("waiting"), json!(review)]]
    );

    let (skipped, notes) = resolve(
        &bench,
        ReportsCommand::Skip {
            report_id: report.clone(),
            version: 2,
            reason: Some("good enough".to_string()),
        },
    )
    .await;
    assert_eq!(task_moves(&notes), [format!("{review} waiting->active")]);
    let daemon = Daemon::new();
    daemon.report("review", json!({ "state": "done", "summary": "ship it", "verdict": "pass" }));
    let closed = bench.drive(&daemon, &skipped).await;
    let notes = all_notes(&closed);
    assert!(moves(&notes).is_empty(), "{notes:?}");
    assert_eq!(
        transitions(&notes),
        [
            "workflow running->done by report".to_string(),
            format!("goal running->completed by workflow {} done", chain.workflow),
        ]
    );
    assert!(live(&bench, &chain.workflow).await.is_empty(), "pass empties Live");
    let row = bench.workflow(&chain.workflow).await;
    assert_eq!((&row["state"], &row["closing_state"]), (&json!("done"), &json!("done")));
    assert_eq!(
        reviews(&bench, &chain.workflow).await,
        [[json!(1), json!("answered"), json!(review)], [json!(2), json!("skipped"), json!(review)]]
    );
    assert_eq!(count(&bench.journal_of(&chain.goal).await, "report.answered"), 2);
}
