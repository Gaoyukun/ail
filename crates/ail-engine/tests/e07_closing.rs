mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{CLOSING_TIMEOUT_MS, Dispatch, OrchestrationCommand};
use ail_engine::zones::sessions::{
    INVALID_REPORT, InspectFailure, Inspection, Note, OpenedInfo, SessionsCommand, SessionsEffect, TurnEnd, TurnInput, TurnInspect,
};
use ail_engine::zones::tools::ToolsEffect;
use ail_engine::zones::tools::jobs::JobsEffect;
use ail_engine::zones::worktree::{
    SPEC_WRITE_DENIED, Settled, WORKTREE_DIRTY, WorktreeCommand, WorktreeEffect, inspect_effect_id,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, Effect, EffectAction, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{
    Bench, Daemon, Inspected, all_notes, clean_at, dispatched, goal_created, notes as notes_of, opened, script_end,
};

const TASK: &str = "261205-login";
const TITLE: &str = "ship the login";
const SHIP: &str = "tools/ship";
const SHIP_AUDITED: &str = "tools/ship-audited";
const SHIP_LIVE: &str = "tools/ship-live";
const LANDED: &str = "1a2b3c";

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const CLOSING_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: builder, executor: script, script: {mode: report_file, argv: [build], timeout_s: 30}, permissions: [workspace_read]}
  - {name: reviewer, executor: script, script: {mode: report_file, argv: [review], timeout_s: 30}, permissions: [workspace_read]}
workflows:
  - name: ship
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: implement, role: builder}
      - {node: review, role: reviewer, rollback_to: implement, max_rounds: 2}
  - name: ship-audited
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: implement, role: builder}
      - {node: review, role: reviewer, rollback_to: implement, max_rounds: 2}
      - {node: audit, role: reviewer, rollback_to: implement, max_rounds: 2}
  - name: ship-live
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: implement, role: official/assistant}
      - {node: review, role: official/assistant, rollback_to: implement, max_rounds: 2}
";

struct Epic {
    workflow: String,
    architect: String,
}

struct Shipped {
    workflow: String,
    outcomes: Vec<Outcome>,
}

async fn closing_bench(dir: &Path, instance: &str) -> (Bench, Epic) {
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
                    ("tools/.ail/plugin.yaml".to_string(), CLOSING_PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push the git_archive templates");
    assert!(
        matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
        "{:?}",
        pushed.reply
    );
    let created = bench.create("Epic", None, "rebuild the login").await.expect("create the Epic");
    let (_, workflow, architect, _) = goal_created(&created);
    opened(&bench, &architect).await;
    (bench, Epic { workflow, architect })
}

fn request(template: &str, task: Option<&str>, replaces: Option<&str>) -> Dispatch {
    Dispatch {
        project: "app".to_string(),
        template: template.to_string(),
        title: TITLE.to_string(),
        request: "build the login page".to_string(),
        goal_id: None,
        task_id: task.map(str::to_string),
        depends_on: Vec::new(),
        basis: Vec::new(),
        target_paths: Vec::new(),
        replaces: replaces.map(str::to_string),
        idempotency_key: None,
    }
}

async fn ship(bench: &Bench, epic: &Epic, daemon: &Daemon, template: &str, task: &str) -> Shipped {
    let dispatch = bench
        .dispatch(&epic.architect, request(template, Some(task), None))
        .await
        .expect("dispatch the git_archive worker");
    let (workflow, state, session) = dispatched(&dispatch);
    assert_eq!((state.as_str(), session), ("queued", None), "a git_archive worker waits for its worktree");
    let answered = bench.drive(daemon, &dispatch).await;
    let mut outcomes = vec![dispatch];
    outcomes.extend(answered);
    Shipped { workflow, outcomes }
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

fn inspected(head: &str, clean: bool, paths: &[&str]) -> Inspected {
    Some(Ok(Inspection {
        head: head.to_string(),
        clean,
        changed_paths: paths.iter().map(|path| path.to_string()).collect(),
    }))
}

fn effects<'a>(outcomes: impl IntoIterator<Item = &'a Outcome>) -> Vec<Effect> {
    outcomes.into_iter().flat_map(|outcome| outcome.effects.iter().cloned()).collect()
}

fn worktree_effects<'a>(outcomes: impl IntoIterator<Item = &'a Outcome>) -> Vec<(String, WorktreeEffect)> {
    effects(outcomes)
        .into_iter()
        .filter_map(|effect| match effect.action {
            EffectAction::Worktree(action) => Some((effect.id, action)),
            _ => None,
        })
        .collect()
}

fn lands<'a>(outcomes: impl IntoIterator<Item = &'a Outcome>) -> Vec<(String, String)> {
    worktree_effects(outcomes)
        .into_iter()
        .filter_map(|(_, action)| match action {
            WorktreeEffect::Land {
                expected_head, message, ..
            } => Some((expected_head, message)),
            _ => None,
        })
        .collect()
}

fn turns<'a>(outcomes: impl IntoIterator<Item = &'a Outcome>) -> Vec<(String, String, TurnInput, Option<TurnInspect>)> {
    effects(outcomes)
        .into_iter()
        .filter_map(|effect| match effect.action {
            EffectAction::Sessions(SessionsEffect::Turn {
                session_id,
                turn_id,
                input,
                inspect,
            }) => Some((session_id, turn_id, input, inspect)),
            _ => None,
        })
        .collect()
}

fn verified(notes: &[Note]) -> Vec<(String, String, bool)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::VerifiedCommit { node_id, commit, ok, .. } => Some((node_id.clone(), commit.clone(), *ok)),
            _ => None,
        })
        .collect()
}

fn closings(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowClosing { closing_state, .. } => Some(closing_state.clone()),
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

fn worktree_rejected(notes: &[Note]) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::WorktreeRejected { code, message, .. } => Some((code.clone(), message.clone())),
            _ => None,
        })
        .collect()
}

fn faults(notes: &[Note], of: &str) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowFault {
                workflow_id,
                kind,
                action,
                ..
            } if workflow_id == of => Some((kind.clone(), action.clone())),
            _ => None,
        })
        .collect()
}

async fn rows(bench: &Bench) -> Vec<Vec<Value>> {
    bench
        .rows(
            "SELECT workflow_id, session_id, task_id, path, branch, state, merged_commit FROM worktrees WHERE ?1 = ?1 ORDER BY id",
            "",
        )
        .await
}

async fn active_rows(bench: &Bench) -> i64 {
    bench.rows("SELECT COUNT(*) FROM worktrees WHERE state = ?1", "active").await[0][0]
        .as_i64()
        .expect("a count")
}

async fn closing(bench: &Bench, workflow_id: &str) -> (Value, Value, Value, Value) {
    let row = bench.workflow(workflow_id).await;
    (
        row["state"].clone(),
        row["closing_state"].clone(),
        row["verified_commit"].clone(),
        row["fault_kind"].clone(),
    )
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

async fn journaled(bench: &Bench, workflow_id: &str, kind: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT detail FROM journal WHERE workflow_id || '/' || kind = ?1 ORDER BY id",
            &format!("{workflow_id}/{kind}"),
        )
        .await
        .into_iter()
        .map(|row| serde_json::from_str(row[0].as_str().expect("a detail")).expect("JSON detail"))
        .collect()
}

async fn default_branch(bench: &Bench) -> String {
    bench.rows("SELECT default_branch FROM projects WHERE name = ?1", "app").await[0][0]
        .as_str()
        .expect("a default branch")
        .to_string()
}

async fn end_turn(
    bench: &Bench,
    session_id: &str,
    turn_id: &str,
    input: TurnInput,
    report: Value,
    inspected: Inspected,
) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                end: script_end(report),
                inspected,
            }),
        )
        .await
}

async fn end_held(bench: &Bench, shipped: &Shipped, node: &str, report: Value, inspected: Inspected) -> Outcome {
    let session = session_of(bench, &shipped.workflow, node).await;
    let (_, turn, input, inspect) = turns(&shipped.outcomes)
        .into_iter()
        .filter(|(session_id, ..)| session_id == &session)
        .last()
        .unwrap_or_else(|| panic!("node {node} has a turn in flight"));
    assert!(inspect.is_some(), "the turn of {node} is due an inspection");
    end_turn(bench, &session, &turn, input, report, inspected)
        .await
        .expect("the turn end is applied")
}

async fn settle(bench: &Bench, worktree_id: i64, settled: Settled) -> Outcome {
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Worktree(WorktreeCommand::Settle { worktree_id, settled }),
        )
        .await
        .expect("the client settles the worktree call")
}

async fn terminate(bench: &Bench, workflow_id: &str) -> Outcome {
    bench
        .orchestrate(
            Actor::Human,
            OrchestrationCommand::WorkflowTerminate {
                workflow_id: Some(workflow_id.to_string()),
                goal_id: None,
                reason: "not needed".to_string(),
            },
        )
        .await
        .expect("terminate the workflow")
}

async fn retry(bench: &Bench, workflow_id: &str) -> Result<Outcome, EngineError> {
    bench
        .orchestrate(
            Actor::Human,
            OrchestrationCommand::RetryClosing {
                workflow_id: workflow_id.to_string(),
            },
        )
        .await
}

fn worktree_id(outcomes: &[Outcome]) -> i64 {
    match worktree_effects(outcomes).first() {
        Some((_, WorktreeEffect::Add { worktree_id, .. })) => *worktree_id,
        other => panic!("the dispatch prepares a worktree first: {other:?}"),
    }
}

fn discarded(outcome: &Outcome) -> Vec<i64> {
    worktree_effects([outcome])
        .into_iter()
        .filter_map(|(_, action)| match action {
            WorktreeEffect::Discard { worktree_id, .. } => Some(worktree_id),
            _ => None,
        })
        .collect()
}

async fn held_closing(bench: &Bench, epic: &Epic, task: &str) -> (Shipped, Outcome) {
    let daemon = Daemon::new();
    daemon.report("implement", done("built")).inspection("implement", clean_at("a1"));
    let shipped = ship(bench, epic, &daemon, SHIP, task).await;
    let passed = end_held(bench, &shipped, "review", pass("looks right"), clean_at("b2")).await;
    assert_eq!(
        closing(bench, &shipped.workflow).await,
        (json!("running"), json!("running"), json!("b2"), Value::Null)
    );
    assert_eq!(lands([&passed]).len(), 1, "the pass starts the landing: {:?}", passed.effects);
    (shipped, passed)
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_closing_prepares_the_worktree_verifies_and_lands_one_squash() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-2-closing").await;
    let base = default_branch(&bench).await;
    let daemon = Daemon::new();
    daemon
        .report("implement", done("built"))
        .inspection("implement", clean_at("a1"))
        .report("review", pass("looks right"))
        .inspection("review", clean_at("b2"));
    let shipped = ship(&bench, &epic, &daemon, SHIP, TASK).await;
    let worktree = worktree_id(&shipped.outcomes);

    match worktree_effects(&shipped.outcomes[..1]).as_slice() {
        [(_, WorktreeEffect::Add { project, name, base: from, .. })] => {
            assert_eq!((project.as_str(), name.as_str(), from), ("app", TASK, &base))
        }
        other => panic!("the dispatch itself asks for exactly the worktree: {other:?}"),
    }
    let path = format!("/projects/.worktrees/{TASK}/app");
    let cwds = bench
        .rows("SELECT node_id, cwd FROM sessions WHERE workflow_id = ?1 ORDER BY created_at, id", &shipped.workflow)
        .await;
    assert_eq!(cwds, [[json!("implement"), json!(path)], [json!("review"), json!(path)]]);
    let due = TurnInspect {
        client: "c2".to_string(),
        worktree_id: worktree,
        project: "app".to_string(),
        name: TASK.to_string(),
        base: base.clone(),
    };
    let nodes = [
        session_of(&bench, &shipped.workflow, "implement").await,
        session_of(&bench, &shipped.workflow, "review").await,
    ];
    let node_turns: Vec<Option<TurnInspect>> = turns(&shipped.outcomes)
        .into_iter()
        .filter(|(session, ..)| nodes.contains(session))
        .map(|(.., inspect)| inspect)
        .collect();
    assert_eq!(node_turns, [Some(due.clone()), Some(due)], "every node turn is inspected at its end");

    assert_eq!(lands(&shipped.outcomes), [("b2".to_string(), format!("{TITLE}\n\nAil-Task: {TASK}"))]);
    assert_eq!(
        closing(&bench, &shipped.workflow).await,
        (json!("done"), json!("done"), json!("b2"), Value::Null)
    );
    assert_eq!(
        rows(&bench).await,
        [[
            json!(shipped.workflow),
            Value::Null,
            json!(TASK),
            json!(format!(".worktrees/{TASK}/app")),
            json!(format!("ail/{TASK}")),
            json!("merged"),
            json!(LANDED)
        ]]
    );
    let notes = all_notes(&shipped.outcomes);
    assert_eq!(verified(&notes), [("review".to_string(), "b2".to_string(), true)]);
    assert_eq!(closings(&notes), ["running", "done"]);
    assert_eq!(
        journaled(&bench, &shipped.workflow, "workflow.verified_commit").await,
        [json!({ "node_id": "review", "commit": "b2", "changed_paths": [] })]
    );
    let closed = journaled(&bench, &shipped.workflow, "workflow.closing").await;
    assert_eq!(
        closed,
        [
            json!({ "trigger": "exit", "closing_state": "running" }),
            json!({ "commit": LANDED, "worktree_id": worktree, "closing_state": "done" })
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_closing_keeps_one_worktree_per_workflow_through_every_end() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-2-one-to-one").await;

    let first = ship(&bench, &epic, &Daemon::new(), SHIP, TASK).await;
    let first_tree = worktree_id(&first.outcomes);
    assert_eq!(active_rows(&bench).await, 1);
    let again = bench
        .dispatch(&epic.architect, request(SHIP, Some(TASK), None))
        .await
        .expect_err("the task and its worktree are taken");
    assert_eq!(again.code, INVALID_ARGUMENT, "{again}");
    assert_eq!(active_rows(&bench).await, 1, "no second worktree");
    let ended = terminate(&bench, &first.workflow).await;
    assert_eq!(discarded(&ended), [first_tree]);
    settle(&bench, first_tree, Settled::Dropped).await;
    assert_eq!(closing(&bench, &first.workflow).await.0, json!("terminated"));

    let daemon = Daemon::new();
    daemon
        .report("implement", done("built"))
        .report("review", pass("looks right"))
        .inspection("review", inspected("b2", false, &["src/login.rs"]))
        .report("review", pass("looks right"))
        .inspection("review", inspected("b2", false, &["src/login.rs"]));
    let second = ship(&bench, &epic, &daemon, SHIP, TASK).await;
    let second_tree = worktree_id(&second.outcomes);
    assert_eq!(closing(&bench, &second.workflow).await.0, json!("failed"));
    assert_eq!(rows(&bench).await[1][5], json!("active"), "a failed workflow keeps its worktree");
    assert_eq!(active_rows(&bench).await, 1);
    let ended = terminate(&bench, &second.workflow).await;
    assert_eq!(discarded(&ended), [second_tree], "terminating the failed workflow drops it");
    settle(&bench, second_tree, Settled::Dropped).await;

    let daemon = Daemon::new();
    daemon.report("implement", done("built")).report("review", pass("looks right"));
    let third = ship(&bench, &epic, &daemon, SHIP, TASK).await;
    assert_eq!(closing(&bench, &third.workflow).await.0, json!("done"));
    let states: Vec<(Value, Value)> = rows(&bench).await.into_iter().map(|row| (row[0].clone(), row[5].clone())).collect();
    assert_eq!(
        states,
        [
            (json!(first.workflow), json!("dropped")),
            (json!(second.workflow), json!("dropped")),
            (json!(third.workflow), json!("merged"))
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_closing_rejects_a_pass_on_a_dirty_worktree() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-2-dirty").await;
    let daemon = Daemon::new();
    daemon
        .report("implement", done("built"))
        .report("review", pass("looks right"))
        .inspection("review", inspected("b2", false, &["src/login.rs"]))
        .report("review", pass("looks right"))
        .inspection("review", inspected("b2", false, &["src/login.rs"]));
    let shipped = ship(&bench, &epic, &daemon, SHIP, TASK).await;
    let notes = all_notes(&shipped.outcomes);
    let [(code, message), again] = rejected(&notes).try_into().expect("two rejections");
    assert_eq!(again, (code.clone(), message.clone()), "the bounced pass is rejected again");
    assert_eq!(code, WORKTREE_DIRTY, "{message}");
    assert_eq!(
        verified(&notes),
        [("review".to_string(), "b2".to_string(), false), ("review".to_string(), "b2".to_string(), false)]
    );
    assert!(lands(&shipped.outcomes).is_empty());
    assert_eq!(
        closing(&bench, &shipped.workflow).await,
        (json!("failed"), json!("none"), Value::Null, Value::Null)
    );
    assert_eq!(rows(&bench).await[0][5], json!("active"));
    assert_eq!(
        journaled(&bench, &shipped.workflow, "workflow.report_rejected").await,
        [json!({ "code": WORKTREE_DIRTY, "message": message }), json!({ "code": WORKTREE_DIRTY, "message": message })]
    );
    assert!(journaled(&bench, &shipped.workflow, "workflow.verified_commit").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_closing_rejects_a_turn_without_a_successful_inspection() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-2-uninspected").await;
    let failure = InspectFailure {
        code: "PROJECT_UNAVAILABLE".to_string(),
        message: "client c2 is offline".to_string(),
    };
    let cases: [(&str, Inspected, &str); 2] = [
        ("261205-missing", None, INVALID_ARGUMENT),
        ("261205-failed", Some(Err(failure)), "PROJECT_UNAVAILABLE"),
    ];
    for (task, answer, want) in cases {
        let shipped = ship(&bench, &epic, &Daemon::new(), SHIP, task).await;
        let bounced = end_held(&bench, &shipped, "implement", done("built"), answer.clone()).await;
        let [(session, turn, input, inspect)] = turns([&bounced]).try_into().expect("the bounce starts one turn");
        assert!(inspect.is_some(), "{task}: the bounced turn is inspected again");
        let ended = end_turn(&bench, &session, &turn, input, done("built"), answer)
            .await
            .expect("the turn end is applied");
        let notes = [notes_of(&bounced), notes_of(&ended)].concat();
        let [(code, message), again] = rejected(&notes).try_into().expect("two rejections");
        assert_eq!(again, (code.clone(), message.clone()), "{task}");
        assert_eq!(code, want, "{task}: {message}");
        assert_eq!(closing(&bench, &shipped.workflow).await.0, json!("failed"), "{task}");
        let session = session_of(&bench, &shipped.workflow, "implement").await;
        let error = bench.session(&session).await["error"].clone();
        assert_eq!(error, json!(format!("{want}: {message}")), "{task}");
        assert_eq!(
            journaled(&bench, &shipped.workflow, "workflow.report_rejected").await,
            [json!({ "code": want, "message": message }), json!({ "code": want, "message": message })],
            "{task}"
        );
        let review = bench
            .rows("SELECT COUNT(*) FROM sessions WHERE workflow_id || '/' || node_id = ?1", &format!("{}/review", shipped.workflow))
            .await;
        assert_eq!(review, [[json!(0)]], "{task}: nothing moves on without an inspection");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_closing_inspects_each_turn_under_its_own_effect_and_the_later_pass_wins() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-2-rounds").await;
    let daemon = Daemon::new();
    daemon
        .report("implement", done("built v1"))
        .inspection("implement", clean_at("a1"))
        .report("review", pass("v1 reads well"))
        .inspection("review", clean_at("a1"))
        .report("audit", revise("v1 leaks a token", "drop the token from the log"))
        .inspection("audit", clean_at("a1"))
        .report("implement", done("built v2"))
        .inspection("implement", clean_at("a2"))
        .report("review", pass("v2 reads well"))
        .inspection("review", clean_at("a2"))
        .report("audit", pass("v2 is clean"))
        .inspection("audit", clean_at("a2"));
    let shipped = ship(&bench, &epic, &daemon, SHIP_AUDITED, TASK).await;
    let review = session_of(&bench, &shipped.workflow, "review").await;
    let review_turns: Vec<String> = turns(&shipped.outcomes)
        .into_iter()
        .filter(|(session, ..)| session == &review)
        .map(|(_, turn, ..)| turn)
        .collect();
    let [first, second] = review_turns.as_slice() else {
        panic!("the review node ran two turns: {review_turns:?}");
    };
    assert_ne!(inspect_effect_id(first), inspect_effect_id(second));
    assert_eq!(
        verified(&all_notes(&shipped.outcomes)),
        [
            ("review".to_string(), "a1".to_string(), true),
            ("review".to_string(), "a2".to_string(), true),
            ("audit".to_string(), "a2".to_string(), true)
        ]
    );
    let commits: Vec<Value> = journaled(&bench, &shipped.workflow, "workflow.verified_commit")
        .await
        .into_iter()
        .map(|detail| detail["commit"].clone())
        .collect();
    assert_eq!(commits, [json!("a1"), json!("a2"), json!("a2")]);
    assert_eq!(lands(&shipped.outcomes)[0].0, "a2", "the closing lands the commit passed last");
    assert_eq!(
        closing(&bench, &shipped.workflow).await,
        (json!("done"), json!("done"), json!("a2"), Value::Null)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_closing_failure_and_timeout_fail_the_workflow_until_retried() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-8-closing-failed").await;
    let daemon = Daemon::new();
    daemon
        .report("implement", done("built"))
        .report("review", pass("looks right"))
        .inspection("review", clean_at("b2"))
        .worktree_answer(
            "land",
            Settled::LandFailed {
                code: "HEAD_MISMATCH".to_string(),
                message: "HEAD is c3, not b2".to_string(),
            },
        );
    let shipped = ship(&bench, &epic, &daemon, SHIP, TASK).await;
    let notes = all_notes(&shipped.outcomes);
    assert_eq!(
        worktree_rejected(&notes),
        [("HEAD_MISMATCH".to_string(), "HEAD is c3, not b2".to_string())]
    );
    assert_eq!(faults(&notes, &shipped.workflow), [("closing_failed".to_string(), "set".to_string())]);
    assert_eq!(
        closing(&bench, &shipped.workflow).await,
        (json!("failed"), json!("running"), json!("b2"), json!("closing_failed"))
    );
    assert_eq!(rows(&bench).await[0][5], json!("active"), "a failed closing keeps the worktree for the retry");
    assert_eq!(journaled(&bench, &shipped.workflow, "workflow.fault").await.len(), 1);

    let busy = retry(&bench, &epic.workflow).await.expect_err("only a closing_failed workflow retries");
    assert_eq!(busy.code, INVALID_ARGUMENT, "{busy}");
    let retried = retry(&bench, &shipped.workflow).await.expect("retry the closing");
    let notes = notes_of(&retried);
    assert_eq!(faults(&notes, &shipped.workflow), [("closing_failed".to_string(), "cleared".to_string())]);
    assert_eq!(closings(&notes), ["running"]);
    let landed = bench.drive(&Daemon::new(), &retried).await;
    assert_eq!(lands([&retried]), [("b2".to_string(), format!("{TITLE}\n\nAil-Task: {TASK}"))]);
    assert_eq!(closings(&all_notes(&landed)), ["done"]);
    assert_eq!(
        closing(&bench, &shipped.workflow).await,
        (json!("done"), json!("done"), json!("b2"), Value::Null)
    );
    assert_eq!(rows(&bench).await[0][5], json!("merged"));

    let (held, passed) = held_closing(&bench, &epic, "261205-timeout").await;
    let land = worktree_effects([&passed]).remove(0);
    let recovered = bench.recover().await;
    assert_eq!(
        worktree_effects([&recovered]),
        [land.clone()],
        "a restarted Desk resends the landing in flight under the same effect id"
    );
    let early = bench.advance_and_tick(CLOSING_TIMEOUT_MS - 1).await;
    assert!(faults(&notes_of(&early), &held.workflow).is_empty());
    let late = bench.advance_and_tick(1).await;
    assert_eq!(faults(&notes_of(&late), &held.workflow), [("closing_failed".to_string(), "set".to_string())]);
    let (state, closing_state, _, fault) = closing(&bench, &held.workflow).await;
    assert_eq!((state, closing_state, fault), (json!("failed"), json!("running"), json!("closing_failed")));
    let reason = bench.workflow(&held.workflow).await["fault_reason"].clone();
    assert_eq!(reason, json!(format!("closing timed out after {} s", CLOSING_TIMEOUT_MS / 1000)));
    let retried = retry(&bench, &held.workflow).await.expect("retry the timed-out closing");
    let again = worktree_effects([&retried]);
    assert_eq!(again.len(), 1);
    assert_ne!(again[0].0, land.0, "the retry is a new landing call");
    bench.drive(&Daemon::new(), &retried).await;
    assert_eq!(closing(&bench, &held.workflow).await.0, json!("done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_closing_terminated_midway_drops_the_worktree() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-8-closing-terminated").await;
    let (held, _) = held_closing(&bench, &epic, TASK).await;
    let tree = worktree_id(&held.outcomes);
    let ended = terminate(&bench, &held.workflow).await;
    assert_eq!(closings(&notes_of(&ended)), ["none"]);
    assert_eq!(discarded(&ended), [tree]);
    assert_eq!(
        closing(&bench, &held.workflow).await,
        (json!("terminated"), json!("none"), json!("b2"), Value::Null)
    );
    settle(&bench, tree, Settled::Dropped).await;
    assert_eq!(rows(&bench).await[0][5], json!("dropped"));
    let closed = journaled(&bench, &held.workflow, "workflow.closing").await;
    assert_eq!(closed.last(), Some(&json!({ "trigger": "terminated", "closing_state": "none" })));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_8_closing_replacement_kills_jobs_first_and_takes_the_worktree_over() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-8-closing-replace").await;
    let old = ship(&bench, &epic, &Daemon::new(), SHIP, TASK).await;
    let tree = worktree_id(&old.outcomes);
    let builder = session_of(&bench, &old.workflow, "implement").await;
    bench
        .execute(
            "INSERT INTO background_jobs (id, session_id, client, call_id, command, state, log_path, created_at, started_at) \
             VALUES ('job_build', ?1, 'c2', 'call-job', 'cargo test', 'running', 'jobs/job.log', 0, 0)",
            &builder,
        )
        .await;

    let replaced = bench
        .dispatch(&epic.architect, request(SHIP, None, Some(&old.workflow)))
        .await
        .expect("replace the worker");
    let (new, state, session) = dispatched(&replaced);
    assert_eq!(state, "running");
    let session = session.expect("the replacement opens at once in the inherited worktree");
    let kill = replaced
        .effects
        .iter()
        .position(|effect| {
            effect.action
                == EffectAction::Tools(ToolsEffect::Jobs(JobsEffect::Kill {
                    job_id: "job_build".to_string(),
                    session_id: builder.clone(),
                }))
        })
        .unwrap_or_else(|| panic!("the replacement kills the old job: {:?}", replaced.effects));
    let open = replaced
        .effects
        .iter()
        .position(|effect| matches!(&effect.action, EffectAction::Sessions(SessionsEffect::Open { session_id, .. }) if session_id == &session))
        .unwrap_or_else(|| panic!("the replacement node opens: {:?}", replaced.effects));
    assert!(kill < open, "the kill goes out before the new node starts: {:?}", replaced.effects);
    assert!(worktree_effects([&replaced]).is_empty(), "no worktree is prepared or dropped: {:?}", replaced.effects);
    match &replaced.effects[open].action {
        EffectAction::Sessions(SessionsEffect::Open { cwd, .. }) => {
            assert_eq!(cwd.as_deref(), Some(format!("/projects/.worktrees/{TASK}/app").as_str()))
        }
        other => panic!("not an open: {other:?}"),
    }
    let owned = rows(&bench).await;
    assert_eq!((owned.len(), &owned[0][0], &owned[0][5]), (1, &json!(new), &json!("active")));
    assert_eq!(bench.workflow(&new).await["task_id"], json!(TASK));
    let handed = journaled(&bench, &new, "workflow.replaced").await;
    assert_eq!(handed.last().map(|detail| detail["worktree_id"].clone()), Some(json!(tree)));
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_4_closing_refuses_a_same_named_worktree_held_by_another_owner() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e04-4-closing").await;
    let started = bench
        .apply(
            Actor::Session(epic.architect.clone()),
            Command::Worktree(WorktreeCommand::Start {
                project: "app".to_string(),
                name: "261205-taken".to_string(),
            }),
        )
        .await
        .expect("a session opens its own worktree");
    assert_eq!(worktree_effects([&started]).len(), 1);
    let taken = bench
        .dispatch(&epic.architect, request(SHIP, Some("261205-taken"), None))
        .await
        .expect_err("the name is held by the session");
    assert_eq!(taken.code, INVALID_ARGUMENT, "{taken}");
    assert!(taken.message.contains(&format!("held by session {}", epic.architect)), "{taken}");

    let daemon = Daemon::new();
    daemon.report("implement", done("built")).inspection("implement", clean_at("a1"));
    let shipped = ship(&bench, &epic, &daemon, SHIP, TASK).await;
    bench
        .seed(format!(
            "UPDATE worktrees SET workflow_id = '{}' WHERE workflow_id = '{}'",
            epic.workflow, shipped.workflow
        ))
        .await;
    let passed = end_held(&bench, &shipped, "review", pass("looks right"), None).await;
    let notes = notes_of(&passed);
    let [(code, message)] = worktree_rejected(&notes).try_into().expect("one rejection");
    assert_eq!(code, AUTHZ_DENIED, "{message}");
    assert!(message.contains(&format!("held by workflow {}", epic.workflow)), "{message}");
    assert!(lands([&passed]).is_empty(), "nothing lands another owner's worktree");
    let (state, closing_state, _, fault) = closing(&bench, &shipped.workflow).await;
    assert_eq!((state, closing_state, fault), (json!("failed"), json!("running"), json!("closing_failed")));
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_5_closing_spec_changes_need_spec_write_at_delivery_and_at_landing() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e04-5-closing").await;
    let daemon = Daemon::new();
    for _ in 0..2 {
        daemon
            .report("implement", done("rewrote the spec"))
            .inspection("implement", inspected("a1", true, &["src/login.rs", ".ail/spec/architecture.md"]));
    }
    let delivered = ship(&bench, &epic, &daemon, SHIP, "261205-spec-node").await;
    let [(code, message), again] = rejected(&all_notes(&delivered.outcomes)).try_into().expect("two rejections");
    assert_eq!(again, (code.clone(), message.clone()), "the bounced delivery is rejected again");
    assert_eq!(code, SPEC_WRITE_DENIED, "{message}");
    assert!(message.contains(".ail/spec/architecture.md"), "{message}");
    assert_eq!(closing(&bench, &delivered.workflow).await.0, json!("failed"));

    let daemon = Daemon::new();
    daemon
        .report("implement", done("built"))
        .report("review", pass("looks right"))
        .inspection("review", clean_at("b2"))
        .worktree_answer(
            "land",
            Settled::LandFailed {
                code: "MERGE_CONFLICT".to_string(),
                message: "README.md conflicts".to_string(),
            },
        );
    let shipped = ship(&bench, &epic, &daemon, SHIP, TASK).await;
    assert_eq!(closing(&bench, &shipped.workflow).await.3, json!("closing_failed"));
    let detail = json!({ "node_id": "review", "commit": "b2", "changed_paths": [".ail/spec/login.md"] });
    bench
        .seed(format!(
            "INSERT INTO journal (at, kind, goal_id, project, workflow_id, summary, detail) \
             SELECT {}, 'workflow.verified_commit', goal_id, project, id, 'node review passed commit b2', '{detail}' \
             FROM workflows WHERE id = '{}'",
            bench.now(),
            shipped.workflow
        ))
        .await;
    let retried = retry(&bench, &shipped.workflow).await.expect("retry the closing");
    let [(code, message)] = worktree_rejected(&notes_of(&retried)).try_into().expect("one rejection");
    assert_eq!(code, SPEC_WRITE_DENIED, "{message}");
    assert!(lands([&retried]).is_empty(), "the closing lands no spec change without spec_write");
    let (state, _, _, fault) = closing(&bench, &shipped.workflow).await;
    assert_eq!((state, fault), (json!("failed"), json!("closing_failed")));
    let reason = bench.workflow(&shipped.workflow).await["fault_reason"].clone();
    assert!(reason.as_str().is_some_and(|reason| reason.starts_with(SPEC_WRITE_DENIED)), "{reason}");
}

async fn ship_unbound(bench: &Bench, epic: &Epic, daemon: &Daemon) -> Shipped {
    let dispatch = bench
        .dispatch(&epic.architect, request(SHIP, None, None))
        .await
        .expect("dispatch a git_archive worker without a task");
    let (workflow, state, session) = dispatched(&dispatch);
    assert_eq!((state.as_str(), session), ("queued", None), "a git_archive worker waits for its worktree");
    let answered = bench.drive(daemon, &dispatch).await;
    let mut outcomes = vec![dispatch];
    outcomes.extend(answered);
    Shipped { workflow, outcomes }
}

fn with_task(mut report: Value, task: &str) -> Value {
    report["task_id"] = json!(task);
    report
}

fn bind_rejections(notes: &[Note]) -> Vec<(String, String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::TaskBindRejected {
                workflow_id,
                task_id,
                code,
            } => Some((workflow_id.clone(), task_id.clone(), code.clone())),
            _ => None,
        })
        .collect()
}

async fn status(bench: &Bench, workflow_id: &str, node: &str) -> Value {
    let session = session_of(bench, workflow_id, node).await;
    bench.session(&session).await["status"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_9_an_unbound_git_archive_workflow_binds_its_first_reported_task_for_good() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-9-bind").await;
    let other = "261205-other";
    let daemon = Daemon::new();
    daemon
        .report("implement", with_task(done("built"), TASK))
        .inspection("implement", clean_at("a1"))
        .report("review", with_task(pass("looks right"), other))
        .inspection("review", clean_at("b2"))
        .report("review", pass("looks right"))
        .inspection("review", clean_at("b2"));
    let shipped = ship_unbound(&bench, &epic, &daemon).await;
    let workflow = shipped.workflow.clone();
    match worktree_effects(&shipped.outcomes[..1]).as_slice() {
        [(_, WorktreeEffect::Add { name, .. })] => assert_eq!(name, &workflow, "an unbound worktree is named after its workflow"),
        other => panic!("the dispatch asks for exactly the worktree: {other:?}"),
    }

    let notes = all_notes(&shipped.outcomes);
    assert_eq!(bind_rejections(&notes), [(workflow.clone(), other.to_string(), INVALID_REPORT.to_string())]);
    let [(code, message)] = rejected(&notes).try_into().expect("one rejection");
    assert_eq!(code, INVALID_REPORT);
    assert!(message.contains(&format!("is bound to task {TASK}; a bound task cannot change to {other}")), "{message}");
    assert_eq!(journaled(&bench, &workflow, "workflow.task_bound").await, [json!({ "task_id": TASK })]);
    assert_eq!(bench.workflow(&workflow).await["task_id"], json!(TASK));
    assert_eq!(
        rows(&bench).await,
        [[
            json!(workflow),
            Value::Null,
            json!(TASK),
            json!(format!(".worktrees/{workflow}/app")),
            json!(format!("ail/{workflow}")),
            json!("merged"),
            json!(LANDED)
        ]],
        "binding keeps the worktree's name"
    );
    assert_eq!(lands(&shipped.outcomes), [("b2".to_string(), format!("{TITLE}\n\nAil-Task: {TASK}"))]);
    assert_eq!(closing(&bench, &workflow).await.0, json!("done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_9_a_task_held_by_another_live_workflow_is_not_bound() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-9-held").await;
    let held = ship(&bench, &epic, &Daemon::new(), SHIP, TASK).await;
    let daemon = Daemon::new();
    daemon.report("implement", with_task(done("built"), TASK)).inspection("implement", clean_at("a1"));
    let shipped = ship_unbound(&bench, &epic, &daemon).await;

    let notes = all_notes(&shipped.outcomes);
    assert_eq!(bind_rejections(&notes), [(shipped.workflow.clone(), TASK.to_string(), INVALID_REPORT.to_string())]);
    let [(code, message)] = rejected(&notes).try_into().expect("one rejection");
    assert_eq!(code, INVALID_REPORT);
    assert!(message.contains(&format!("held by workflow {}", held.workflow)), "{message}");
    assert_eq!(bench.workflow(&shipped.workflow).await["task_id"], Value::Null);
    assert!(journaled(&bench, &shipped.workflow, "workflow.task_bound").await.is_empty());
    assert_eq!(status(&bench, &shipped.workflow, "implement").await, json!("running"), "the refusal is bounced");
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_9_an_unbound_workflow_cannot_finish_its_chain_without_a_task() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-9-unbound").await;
    let daemon = Daemon::new();
    daemon
        .report("implement", done("built"))
        .inspection("implement", clean_at("a1"))
        .report("review", pass("looks right"))
        .inspection("review", clean_at("b2"));
    let shipped = ship_unbound(&bench, &epic, &daemon).await;

    let notes = all_notes(&shipped.outcomes);
    let [(code, message)] = rejected(&notes).try_into().expect("only the chain's end is rejected");
    assert_eq!(code, INVALID_REPORT);
    assert!(message.contains("finishes its chain without a task"), "{message}");
    assert!(bind_rejections(&notes).is_empty());
    assert!(lands(&shipped.outcomes).is_empty());
    assert_eq!(closing(&bench, &shipped.workflow).await.0, json!("running"));
    assert_eq!(status(&bench, &shipped.workflow, "review").await, json!("running"), "the refusal is bounced");
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_postmortem_cold_start_uses_workflow_project_after_worktree_lands() {
    let dir = temp_dir();
    let (bench, epic) = closing_bench(dir.path(), "dev-e07-2-postmortem-cwd").await;
    let base = default_branch(&bench).await;
    let started = bench
        .dispatch(&epic.architect, request(SHIP_LIVE, Some(TASK), None))
        .await
        .expect("dispatch ship-live");
    let (workflow, _, _) = dispatched(&started);
    let worktree = worktree_id(&[started]);
    let path = format!("/projects/.worktrees/{TASK}/app");
    let added = settle(
        &bench,
        worktree,
        Settled::Added {
            path: path.clone(),
            branch: format!("ail/{TASK}"),
            base,
        },
    )
    .await;
    let impl_session = match added.effects.as_slice() {
        [Effect {
            action: EffectAction::Sessions(SessionsEffect::Open { session_id, project, cwd, .. }),
            ..
        }] => {
            assert_eq!((project.as_deref(), cwd.as_deref()), (None, Some(path.as_str())));
            session_id.clone()
        }
        other => panic!("expected implement open: {other:?}"),
    };
    let open_live = |id: &str, ext: &str, cwd: &str| {
        Command::Sessions(SessionsCommand::Opened {
            session_id: id.to_string(),
            opened: OpenedInfo {
                external_session_id: ext.to_string(),
                cwd: cwd.to_string(),
                interactive: true,
                boot_duration_ms: 2,
                configs: Vec::new(),
                process_alive: true,
            },
        })
    };
    let turn_end = |report: Option<Value>| TurnEnd {
        stop_reason: "end_turn".to_string(),
        blocks: Vec::new(),
        raw: String::new(),
        usage: None,
        context: None,
        tool_spans: Vec::new(),
        report,
        duration_ms: 5,
        ttft_ms: Some(1),
        process_alive: true,
        injection: None,
    };
    let impl_opened = bench
        .apply(Actor::Client("c2".to_string()), open_live(&impl_session, "ext-impl", &path))
        .await
        .expect("open implement");
    let (impl_turn, impl_input) = match impl_opened.effects.as_slice() {
        [Effect {
            action: EffectAction::Sessions(SessionsEffect::Turn { turn_id, input, .. }),
            ..
        }] => (turn_id.clone(), input.clone()),
        other => panic!("expected implement turn: {other:?}"),
    };
    let advanced = bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: impl_session.clone(),
                turn_id: impl_turn,
                input: impl_input,
                end: turn_end(Some(done("built"))),
                inspected: clean_at("a1"),
            }),
        )
        .await
        .expect("implement done");
    let review_session = match advanced.effects.as_slice() {
        [Effect {
            action: EffectAction::Sessions(SessionsEffect::Open { session_id, .. }),
            ..
        }] => session_id.clone(),
        other => panic!("expected review open: {other:?}"),
    };

    bench.control(SessionsCommand::Close { session_id: impl_session.clone() }).await.expect("close implement");
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: impl_session.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("implement closed");
    let while_active = bench.say(&impl_session, "still in worktree").await;
    match while_active.effects.as_slice() {
        [Effect {
            action: EffectAction::Sessions(SessionsEffect::Open { project, cwd, resume, .. }),
            ..
        }] => assert_eq!(
            (project.as_deref(), cwd.as_deref(), resume.as_deref()),
            (None, Some(path.as_str()), Some("ext-impl")),
            "while the worktree is active, cold start keeps the worktree cwd"
        ),
        other => panic!("expected active-worktree cold open: {other:?}"),
    }
    let chat_opened = bench
        .apply(Actor::Client("c2".to_string()), open_live(&impl_session, "ext-impl", &path))
        .await
        .expect("reopen implement");
    let (chat_turn, chat_input) = match chat_opened.effects.as_slice() {
        [Effect {
            action: EffectAction::Sessions(SessionsEffect::Turn { turn_id, input, .. }),
            ..
        }] => (turn_id.clone(), input.clone()),
        other => panic!("expected chat turn: {other:?}"),
    };
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: impl_session.clone(),
                turn_id: chat_turn,
                input: chat_input,
                end: turn_end(None),
                inspected: None,
            }),
        )
        .await
        .expect("end active chat");
    bench.control(SessionsCommand::Close { session_id: impl_session.clone() }).await.expect("close implement again");
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: impl_session.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("implement closed again");

    let review_opened = bench
        .apply(Actor::Client("c2".to_string()), open_live(&review_session, "ext-rev", &path))
        .await
        .expect("open review");
    let (review_turn, review_input) = match review_opened.effects.as_slice() {
        [Effect {
            action: EffectAction::Sessions(SessionsEffect::Turn { turn_id, input, .. }),
            ..
        }] => (turn_id.clone(), input.clone()),
        other => panic!("expected review turn: {other:?}"),
    };
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: review_session,
                turn_id: review_turn,
                input: review_input,
                end: turn_end(Some(pass("looks right"))),
                inspected: clean_at("b2"),
            }),
        )
        .await
        .expect("review pass");
    settle(&bench, worktree, Settled::Landed { commit: LANDED.to_string() }).await;
    assert_eq!(closing(&bench, &workflow).await.0, json!("done"));

    let after_land = bench.say(&impl_session, "fix directly").await;
    match after_land.effects.as_slice() {
        [Effect {
            action: EffectAction::Sessions(SessionsEffect::Open { project, cwd, resume, .. }),
            ..
        }] => assert_eq!(
            (project.as_deref(), cwd.as_deref(), resume.as_deref()),
            (Some("app"), None, Some("ext-impl")),
            "after the worktree lands, cold start opens in the workflow project while keeping resume"
        ),
        other => panic!("expected project-dir cold open: {other:?}"),
    }
    let cold_logs = bench
        .rows("SELECT detail FROM journal WHERE session_id = ?1 AND kind = 'session.cold_start' ORDER BY id DESC LIMIT 1", &impl_session)
        .await;
    let detail: Value = serde_json::from_str(cold_logs[0][0].as_str().expect("json detail")).expect("valid json");
    assert_eq!(detail["reopened_project"], json!("app"));
    assert_eq!(detail["former_cwd"], json!(path));
}
