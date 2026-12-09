mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_config::{Column, Official, Permission};
use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{
    Dispatch, GOAL_TERMINATED, ModuleDispatch, OrchestrationCommand, OrchestrationQuery, OrchestrationReply,
};
use ail_engine::zones::sessions::{
    INVALID_REPORT, NewSession, Note, Owner, SessionsCommand, SessionsEffect, SessionsReply, Settings, TurnInput,
};
use ail_engine::{
    AUTHZ_DENIED, Actor, Command, EffectAction, Engine, INVALID_ARGUMENT, NOT_FOUND, Outcome, Query, Reply,
};
use ail_store::HotDb;
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, Daemon, dispatched, end_turn, goal_created, notes as notes_of, opened, script_input};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const VERIFY_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: builder, executor: script, script: {mode: report_file, argv: [build], timeout_s: 30}, permissions: [workspace_read]}
  - {name: planner, executor: script, script: {mode: report_file, argv: [plan], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch, module_dispatch]}
  - {name: owner, executor: script, script: {mode: report_file, argv: [own], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch]}
  - {name: approver, executor: script, script: {mode: report_file, argv: [approve], timeout_s: 30}, permissions: [workspace_read, workflow_verify]}
workflows:
  - {name: build, role_class: worker, graph: execute, closing_mode: none, chain: [{node: build, role: builder}]}
  - {name: probe, role_class: worker, graph: explore, closing_mode: none, chain: [{node: probe, role: builder}]}
  - name: epic
    role_class: architect
    graph: execute
    closing_mode: none
    chain:
      - {node: plan, role: planner}
      - {node: plan-review, role: approver, rollback_to: plan, max_rounds: 2}
  - name: module
    role_class: module_owner
    graph: execute
    closing_mode: none
    chain:
      - {node: own, role: owner}
      - {node: own-review, role: approver, rollback_to: own, max_rounds: 2}
goals:
  - name: check
    input_schema:
      type: object
      required: [target]
      properties: {target: {type: string}}
      additionalProperties: false
    nodes:
      - {id: run, workflow: build}
";

async fn verify_bench(dir: &Path, instance: &str) -> Bench {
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
                    ("tools/.ail/plugin.yaml".to_string(), VERIFY_PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push the approval templates");
    assert!(
        matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
        "{:?}",
        pushed.reply
    );
    bench
}

fn build(template: &str, title: &str, depends_on: &[&str], replaces: Option<&str>) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowDispatch(Dispatch {
        project: "app".to_string(),
        template: template.to_string(),
        title: title.to_string(),
        request: format!("{title}, please"),
        goal_id: None,
        task_id: None,
        depends_on: depends_on.iter().map(|id| id.to_string()).collect(),
        basis: Vec::new(),
        target_paths: Vec::new(),
        replaces: replaces.map(str::to_string),
        idempotency_key: None,
    })
}

fn ledger() -> OrchestrationCommand {
    OrchestrationCommand::ModuleDispatch(ModuleDispatch {
        project: "app".to_string(),
        module_name: "ledger".to_string(),
        title: "own the ledger".to_string(),
        request: "own the ledger module".to_string(),
        template: Some("tools/module".to_string()),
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

fn pass(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary, "verdict": "pass" })
}

fn revise(summary: &str, reason: &str) -> Value {
    json!({ "state": "done", "summary": summary, "verdict": "revise", "reason": reason })
}

fn verified(outcome: &Outcome) -> (String, Option<String>) {
    let Reply::Orchestration(OrchestrationReply::Verified { state, session_id, .. }) = &outcome.reply else {
        panic!("not a verified reply: {:?}", outcome.reply);
    };
    (state.clone(), session_id.clone())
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

fn turn_for(outcome: &Outcome, session_id: &str) -> (String, TurnInput) {
    outcome
        .effects
        .iter()
        .find_map(|effect| match &effect.action {
            EffectAction::Sessions(SessionsEffect::Turn {
                session_id: on,
                turn_id,
                input,
                ..
            }) if on == session_id => Some((turn_id.clone(), input.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no turn for {session_id}: {:?}", outcome.effects))
}

async fn flag(bench: &Bench, workflow_id: &str) -> Value {
    bench.workflow(workflow_id).await["verified"].clone()
}

async fn state(bench: &Bench, workflow_id: &str) -> Value {
    bench.workflow(workflow_id).await["state"].clone()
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

async fn rounds(bench: &Bench, session_id: &str) -> Value {
    bench.session(session_id).await["rounds"].clone()
}

async fn refused(bench: &Bench, actor: Actor, workflow_id: &str) -> String {
    bench.verify(actor, workflow_id).await.expect_err("the verify is refused").code
}

async fn journaled(bench: &Bench, goal_id: &str, kind: &str) -> usize {
    bench.journal_of(goal_id).await.iter().filter(|entry| entry.as_str() == kind).count()
}

async fn epic(bench: &Bench, title: &str) -> (String, String, String, String, TurnInput) {
    let created = bench.create("Epic", Some("tools/epic"), title).await.expect("create the Epic");
    let (goal, architect, plan, _) = goal_created(&created);
    let (turn, input) = opened(bench, &plan).await;
    (goal, architect, plan, turn, script_input(input))
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_10_orchestrator_execute_children_start_unverified_and_everything_else_verified() {
    let dir = temp_dir();
    let bench = verify_bench(dir.path(), "dev-e07-10-defaults").await;
    let (_, architect, plan, _, _) = epic(&bench, "rebuild billing").await;
    assert_eq!(flag(&bench, &architect).await, json!(1), "the architect itself is dispatched by the Router side");

    let owner = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), ledger())
        .await
        .expect("dispatch a module owner");
    let worker = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), build("tools/build", "schema", &[], None))
        .await
        .expect("dispatch an execute worker");
    for outcome in [&owner, &worker] {
        let (id, state, session) = dispatched(outcome);
        assert_eq!((state.as_str(), session), ("pending", None), "{id} waits for approval");
        assert_eq!(flag(&bench, &id).await, json!(0), "{id}");
        assert!(bench.sessions_of(&id).await.is_empty(), "{id} has no session");
    }
    let probe = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), build("tools/probe", "probe the ledger", &[], None))
        .await
        .expect("dispatch an explore worker");
    let (probe_id, _, probe_session) = dispatched(&probe);
    assert!(probe_session.is_some(), "exploration needs no approval");
    assert_eq!(flag(&bench, &probe_id).await, json!(1));

    let (worker_id, _, _) = dispatched(&worker);
    for (id, want) in [(&worker_id, false), (&probe_id, true)] {
        let query = OrchestrationQuery::Workflow { workflow_id: id.clone() };
        let view = bench
            .store
            .read(HotDb::Desk, move |conn| Engine::query(conn, Actor::Human, Query::Orchestration(query)))
            .await
            .expect("read the workflow view");
        assert_eq!(view["verified"], json!(want), "{view}");
    }

    let story = bench.create("Story", Some("tools/build"), "fix the login").await.expect("create a Story");
    let (story_goal, story_workflow, _, _) = goal_created(&story);
    assert_eq!(flag(&bench, &story_workflow).await, json!(1));
    let router = bench.router().await;
    let routed = bench
        .orchestrate_unapproved(
            Actor::Session(router),
            OrchestrationCommand::WorkflowDispatch(Dispatch {
                goal_id: Some(story_goal),
                ..match build("tools/build", "follow up", &[], None) {
                    OrchestrationCommand::WorkflowDispatch(dispatch) => dispatch,
                    other => panic!("{other:?}"),
                }
            }),
        )
        .await
        .expect("the Router dispatches into the Story");
    let (routed_id, _, routed_session) = dispatched(&routed);
    assert!(routed_session.is_some(), "the Router's dispatch starts at once");
    assert_eq!(flag(&bench, &routed_id).await, json!(1));

    let playbook = bench.create_goal(json!({ "target": "src" })).await.expect("create a Playbook");
    let Reply::Orchestration(OrchestrationReply::GoalCreated { workflow_ids, session_ids, .. }) = &playbook.reply else {
        panic!("not a created goal: {:?}", playbook.reply);
    };
    assert_eq!(session_ids.len(), 1, "the Playbook node starts at once");
    assert_eq!(flag(&bench, &workflow_ids[0]).await, json!(1));
}

#[test]
fn e07_10_only_the_official_review_roles_hold_workflow_verify() {
    let official = Official::embedded().expect("embedded official");
    let holds = |name: &str| {
        official
            .roles()
            .find(|role| role.name == name)
            .unwrap_or_else(|| panic!("official role {name}"))
            .permissions
            .contains(&Permission::WorkflowVerify)
    };
    for orchestrator in ["architect", "module-owner"] {
        assert!(!holds(orchestrator), "{orchestrator} cannot approve its own dispatches");
    }
    for review in ["architect-review", "module-review"] {
        assert!(holds(review), "{review} approves the dispatches of its chain");
    }
    let allowed: Vec<&str> = Column::ALL
        .into_iter()
        .filter(|column| Permission::WorkflowVerify.allowed_in(*column))
        .map(Column::name)
        .collect();
    assert_eq!(allowed, ["module_owner", "architect", "user"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_10_review_approves_node_by_node_revises_the_rest_hands_back_and_closes() {
    let dir = temp_dir();
    let bench = verify_bench(dir.path(), "dev-e07-10-chain").await;
    let (goal, architect, plan, plan_turn, plan_input) = epic(&bench, "split payments").await;
    let schema = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), build("tools/build", "schema", &[], None))
        .await
        .expect("dispatch the schema");
    let (schema_id, _, _) = dispatched(&schema);
    let api = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), build("tools/build", "api", &[], None))
        .await
        .expect("dispatch the api");
    let (api_id, _, _) = dispatched(&api);

    let handed = end_turn(&bench, &plan, &plan_turn, plan_input, done("schema and api dispatched")).await;
    let notes = notes_of(&handed);
    assert!(rejected(&notes).is_empty(), "open children no longer hold the orchestrator back: {notes:?}");
    assert_eq!(moves(&notes), ["plan->plan-review 0/-"]);
    let review = session_of(&bench, &architect, "plan-review").await;
    let (review_turn, review_input) = opened(&bench, &review).await;

    let schema_go = bench.verify(Actor::Session(review.clone()), &schema_id).await.expect("approve the schema");
    let (schema_state, schema_session) = verified(&schema_go);
    assert_ne!(schema_state, "pending", "an approved node with no dependencies starts at once");
    assert!(schema_session.is_some());
    assert_eq!(flag(&bench, &schema_id).await, json!(1));
    assert_eq!((state(&bench, &api_id).await, flag(&bench, &api_id).await), (json!("pending"), json!(0)));
    assert_eq!(journaled(&bench, &goal, "workflow.verified").await, 1);

    let revised = end_turn(
        &bench,
        &review,
        &review_turn,
        script_input(review_input),
        revise("api is too coarse", "split the api into read and write"),
    )
    .await;
    assert_eq!(moves(&notes_of(&revised)), ["plan-review->plan 1/2"]);
    assert_eq!(rounds(&bench, &review).await, json!(1));
    assert_ne!(state(&bench, &schema_id).await, json!("pending"), "the approved node keeps going in parallel");
    let (plan_turn, plan_input) = turn_for(&revised, &plan);

    let api_v2 = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), build("tools/build", "api v2", &[], Some(&api_id)))
        .await
        .expect("replace the api");
    let (api_v2_id, api_v2_state, _) = dispatched(&api_v2);
    assert_eq!((api_v2_state.as_str(), flag(&bench, &api_v2_id).await), ("pending", json!(0)));
    assert_eq!(state(&bench, &api_id).await, json!("terminated"));

    let again = end_turn(&bench, &plan, &plan_turn, plan_input, done("api split")).await;
    assert_eq!(moves(&notes_of(&again)), ["plan->plan-review 0/-"]);
    let (review_turn, review_input) = turn_for(&again, &review);
    let early = end_turn(&bench, &review, &review_turn, review_input, pass("looks fine")).await;
    let refusals = rejected(&notes_of(&early));
    let [(code, message)] = refusals.as_slice() else {
        panic!("{:?}", notes_of(&early));
    };
    assert_eq!(code, INVALID_REPORT);
    assert!(message.contains(&api_v2_id) && message.contains("workflow_verify"), "{message}");
    assert!(moves(&notes_of(&early)).is_empty(), "a refused pass moves nothing");
    let (review_turn, review_input) = turn_for(&early, &review);

    let api_go = bench.verify(Actor::Session(review.clone()), &api_v2_id).await.expect("approve the api");
    assert!(verified(&api_go).1.is_some());
    let back = end_turn(&bench, &review, &review_turn, review_input, pass("all approved")).await;
    assert!(rejected(&notes_of(&back)).is_empty(), "{:?}", notes_of(&back));
    assert_eq!(moves(&notes_of(&back)), ["plan-review->plan 0/2"]);
    assert_eq!(rounds(&bench, &review).await, json!(0), "a pass with running children clears the rounds");
    assert_eq!(state(&bench, &architect).await, json!("running"));
    let (plan_turn, plan_input) = turn_for(&back, &plan);

    let daemon = Daemon::new();
    daemon.report("build", done("schema built")).report("build", done("api built"));
    bench.drive(&daemon, &schema_go).await;
    bench.drive(&daemon, &api_go).await;
    assert_eq!(
        (state(&bench, &schema_id).await, state(&bench, &api_v2_id).await),
        (json!("done"), json!("done"))
    );

    let last = end_turn(&bench, &plan, &plan_turn, plan_input, done("billing split")).await;
    assert_eq!(moves(&notes_of(&last)), ["plan->plan-review 0/-"]);
    let (review_turn, review_input) = turn_for(&last, &review);
    let closed = end_turn(&bench, &review, &review_turn, review_input, pass("delivered")).await;
    assert!(rejected(&notes_of(&closed)).is_empty(), "{:?}", notes_of(&closed));
    assert!(moves(&notes_of(&closed)).is_empty(), "the final pass exits the chain");
    let row = bench.workflow(&architect).await;
    assert_eq!((&row["state"], &row["closing_state"]), (&json!("done"), &json!("done")));
    assert_eq!(bench.goal(&goal).await["state"], json!("completed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_10_workflow_verify_checks_scope_goal_and_target_and_repeats_idempotently() {
    let dir = temp_dir();
    let bench = verify_bench(dir.path(), "dev-e07-10-guards").await;
    let (goal, architect, plan, plan_turn, plan_input) = epic(&bench, "rebuild billing").await;
    let schema = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), build("tools/build", "schema", &[], None))
        .await
        .expect("dispatch the schema");
    let (schema_id, _, _) = dispatched(&schema);
    let dropped = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), build("tools/build", "dropped", &[], None))
        .await
        .expect("dispatch a node to drop");
    let (dropped_id, _, _) = dispatched(&dropped);
    let owner = bench
        .orchestrate_unapproved(Actor::Session(plan.clone()), ledger())
        .await
        .expect("dispatch a module owner");
    let (owner_id, _, _) = dispatched(&owner);
    let owner_go = bench.verify(Actor::Human, &owner_id).await.expect("a person approves the module owner");
    let own = verified(&owner_go).1.expect("the module owner starts");
    opened(&bench, &own).await;
    let entries = bench
        .orchestrate_unapproved(Actor::Session(own.clone()), build("tools/build", "entries", &[], None))
        .await
        .expect("the module owner dispatches a worker");
    let (entries_id, entries_state, _) = dispatched(&entries);
    assert_eq!((entries_state.as_str(), flag(&bench, &entries_id).await), ("pending", json!(0)));
    end_turn(&bench, &plan, &plan_turn, plan_input, done("billing dispatched")).await;
    let review = session_of(&bench, &architect, "plan-review").await;

    assert_eq!(
        refused(&bench, Actor::Session(plan.clone()), &schema_id).await,
        AUTHZ_DENIED,
        "the orchestrator cannot approve its own dispatch"
    );
    assert_eq!(
        refused(&bench, Actor::Session(review.clone()), &entries_id).await,
        AUTHZ_DENIED,
        "a grandchild belongs to the module owner's chain"
    );
    let user = bench.live_session(Owner::User, "c1").await;
    assert_eq!(
        refused(&bench, Actor::Session(user), &schema_id).await,
        AUTHZ_DENIED,
        "a session without workflow_verify approves nothing"
    );
    assert_eq!(refused(&bench, Actor::Engine, &schema_id).await, AUTHZ_DENIED);
    assert_eq!(refused(&bench, Actor::Human, "w_missing").await, NOT_FOUND);
    assert_eq!(flag(&bench, &schema_id).await, json!(0), "refusals change nothing");

    let before = journaled(&bench, &goal, "workflow.verified").await;
    let first = bench.verify(Actor::Session(review.clone()), &schema_id).await.expect("the review approves");
    let (first_state, first_session) = verified(&first);
    assert!(first_session.is_some());
    let repeat = bench.verify(Actor::Human, &schema_id).await.expect("approving again succeeds");
    assert_eq!(verified(&repeat), (first_state, None), "the repeat starts nothing");
    assert!(repeat.effects.is_empty(), "{:?}", repeat.effects);
    assert_eq!(journaled(&bench, &goal, "workflow.verified").await, before + 1);

    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "official/assistant".to_string(),
                permissions: vec!["workspace_read".to_string(), "workflow_verify".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: "c1".to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("a person opens a session that may approve");
    let Reply::Sessions(SessionsReply::Applied { session_id: approver, .. }) = created.reply else {
        panic!("not a session reply: {:?}", created.reply);
    };
    let by_user = bench
        .verify(Actor::Session(approver), &entries_id)
        .await
        .expect("a person's own session approves with the person's authority");
    assert!(verified(&by_user).1.is_some());
    assert_eq!(flag(&bench, &entries_id).await, json!(1));

    bench.terminate(&dropped_id).await;
    assert_eq!(refused(&bench, Actor::Human, &dropped_id).await, INVALID_ARGUMENT);
    bench.terminate_goal(&goal).await;
    assert_eq!(refused(&bench, Actor::Human, &entries_id).await, GOAL_TERMINATED);
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_10_approval_and_dependencies_both_gate_the_start() {
    let dir = temp_dir();
    let bench = verify_bench(dir.path(), "dev-e07-10-gates").await;
    let (_, _, plan, _, _) = epic(&bench, "rebuild billing").await;
    let dispatch = |title: &'static str, depends_on: Vec<String>| {
        let plan = plan.clone();
        let bench = &bench;
        async move {
            let deps: Vec<&str> = depends_on.iter().map(String::as_str).collect();
            let outcome = bench
                .orchestrate_unapproved(Actor::Session(plan), build("tools/build", title, &deps, None))
                .await
                .unwrap_or_else(|err| panic!("dispatch {title}: {err}"));
            dispatched(&outcome).0
        }
    };
    let schema = dispatch("schema", Vec::new()).await;
    let api = dispatch("api", vec![schema.clone()]).await;
    let early = bench.verify(Actor::Human, &api).await.expect("approve the api first");
    assert_eq!(verified(&early), ("pending".to_string(), None), "an approved node still waits for its dependencies");
    let schema_go = bench.verify(Actor::Human, &schema).await.expect("approve the schema");
    let daemon = Daemon::new();
    daemon
        .report("build", done("schema built"))
        .report("build", done("api built"))
        .report("build", done("ledger built"));
    bench.drive(&daemon, &schema_go).await;
    assert_eq!(state(&bench, &schema).await, json!("done"));
    assert_ne!(state(&bench, &api).await, json!("pending"), "the approved successor starts when its dependency is done");
    assert_eq!(bench.sessions_of(&api).await.len(), 1);

    let ledger = dispatch("ledger", Vec::new()).await;
    let report = dispatch("report", vec![ledger.clone()]).await;
    let ledger_go = bench.verify(Actor::Human, &ledger).await.expect("approve the ledger");
    bench.drive(&daemon, &ledger_go).await;
    assert_eq!(state(&bench, &ledger).await, json!("done"));
    assert_eq!(
        (state(&bench, &report).await, bench.sessions_of(&report).await.len()),
        (json!("pending"), 0),
        "an unapproved successor stays pending after its dependency is done"
    );
    let late = bench.verify(Actor::Human, &report).await.expect("approve the report");
    let (late_state, late_session) = verified(&late);
    assert_ne!(late_state, "pending");
    assert!(late_session.is_some(), "approval starts a node whose dependencies are done");
}
