mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{INVALID_PLAYBOOK_INPUT, OrchestrationCommand, OrchestrationReply};
use ail_engine::zones::sessions::{Note, PLAYBOOK_TOPOLOGY_FROZEN};
use ail_engine::{Actor, Command, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, Daemon, all_notes, end_turn, notes as notes_of, opened, script_input, work};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const PIPELINE_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: linter, executor: script, script: {mode: report_file, argv: [lint], timeout_s: 30}, permissions: [workspace_read]}
  - {name: tester, executor: script, script: {mode: report_file, argv: [test], timeout_s: 30}, permissions: [workspace_read]}
  - {name: shipper, executor: script, script: {mode: report_file, argv: [ship], timeout_s: 30}, permissions: [workspace_read, workspace_write]}
workflows:
  - {name: lint-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: lint, role: linter}]}
  - {name: test-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: test, role: tester}]}
  - name: ship-flow
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: package, role: shipper}
      - {node: publish, role: shipper}
goals:
  - name: pipeline
    input_schema:
      type: object
      required: [target]
      properties: {target: {type: string}}
      additionalProperties: false
    nodes:
      - {id: ship, workflow: ship-flow, depends_on: [lint, test]}
      - {id: lint, workflow: lint-flow}
      - {id: test, workflow: test-flow}
";

struct Pipeline {
    goal: String,
    created: Outcome,
    ids: BTreeMap<String, String>,
}

impl Pipeline {
    fn id(&self, node: &str) -> &str {
        &self.ids[node]
    }

    fn name(&self, workflow_id: &str) -> String {
        self.ids
            .iter()
            .find(|(_, id)| id.as_str() == workflow_id)
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| panic!("workflow {workflow_id} is not a node of the pipeline"))
    }

    fn story(&self, notes: &[Note]) -> Vec<String> {
        notes
            .iter()
            .filter_map(|note| match note {
                Note::WorkflowTransition {
                    workflow_id,
                    from,
                    to,
                    trigger,
                } => Some(format!("{} {from}->{to} by {trigger}", self.name(workflow_id))),
                Note::GoalTransition { from, to, .. } => Some(format!("goal {from}->{to}")),
                _ => None,
            })
            .collect()
    }

    fn faults(&self, notes: &[Note]) -> Vec<String> {
        notes
            .iter()
            .filter_map(|note| match note {
                Note::WorkflowFault {
                    workflow_id,
                    kind,
                    reason,
                    action,
                } => Some(format!("{} {kind} {action}: {reason}", self.name(workflow_id))),
                _ => None,
            })
            .collect()
    }
}

async fn pipeline_bench(dir: &Path, instance: &str) -> Bench {
    let bench = Bench::open(dir, instance).await;
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "9a7e".to_string()),
                ]),
                files: BTreeMap::from([
                    ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
                    ("tools/.ail/plugin.yaml".to_string(), PIPELINE_PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push the pipeline template");
    assert!(
        matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
        "{:?}",
        pushed.reply
    );
    bench
}

fn create(inputs: Value) -> OrchestrationCommand {
    OrchestrationCommand::CreateGoal {
        kind: "Playbook".to_string(),
        project: "app".to_string(),
        title: "release".to_string(),
        request: None,
        template: Some("tools/pipeline".to_string()),
        inputs: Some(inputs),
        idempotency_key: None,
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

fn done(summary: &str) -> Value {
    json!({ "state": "done", "summary": summary })
}

async fn pipeline(bench: &Bench) -> Pipeline {
    let created = bench
        .orchestrate(Actor::Human, create(json!({ "target": "src" })))
        .await
        .expect("create the Playbook");
    let Reply::Orchestration(OrchestrationReply::GoalCreated { goal_id, .. }) = &created.reply else {
        panic!("not a created goal: {:?}", created.reply);
    };
    let goal = goal_id.clone();
    let ids = bench
        .rows("SELECT intent, id FROM workflows WHERE goal_id = ?1", &goal)
        .await
        .into_iter()
        .map(|row| (row[0].as_str().expect("intent").to_string(), row[1].as_str().expect("id").to_string()))
        .collect();
    Pipeline { goal, created, ids }
}

async fn states(bench: &Bench, p: &Pipeline) -> Vec<(String, Value, Value)> {
    bench
        .rows("SELECT intent, state, fault_kind FROM workflows WHERE goal_id = ?1 ORDER BY intent", &p.goal)
        .await
        .into_iter()
        .map(|row| (row[0].as_str().expect("intent").to_string(), row[1].clone(), row[2].clone()))
        .collect()
}

async fn goal_row(bench: &Bench, p: &Pipeline) -> (Value, bool) {
    let row = bench
        .rows("SELECT state, finished_at IS NOT NULL FROM goals WHERE id = ?1", &p.goal)
        .await
        .remove(0);
    (row[0].clone(), row[1] == json!(1))
}

async fn delivered(bench: &Bench) -> (Pipeline, Vec<Outcome>) {
    let p = pipeline(bench).await;
    let daemon = Daemon::new();
    daemon
        .report("lint", done("clean"))
        .report("test", done("green"))
        .report("package", done("packed"))
        .report("publish", done("published"));
    let outcomes = bench.drive(&daemon, &p.created).await;
    (p, outcomes)
}

fn s(states: &[(&str, &str, Option<&str>)]) -> Vec<(String, Value, Value)> {
    states
        .iter()
        .map(|(name, state, fault)| (name.to_string(), json!(state), json!(fault)))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_playbook_full_bad_input_starts_nothing() {
    let dir = temp_dir();
    let bench = pipeline_bench(dir.path(), "dev-e06-11-full-input").await;
    for inputs in [json!({}), json!({ "target": 7 }), json!({ "target": "src", "extra": 1 })] {
        let err = bench.orchestrate(Actor::Human, create(inputs.clone())).await.expect_err("inputs outside the schema");
        assert_eq!(err.code, INVALID_PLAYBOOK_INPUT, "{inputs}: {err}");
        assert_eq!(err.details, Some(json!({ "template": "tools/pipeline" })), "{inputs}");
    }
    for table in ["goals", "workflows", "workflow_edges", "sessions", "events"] {
        assert_eq!(bench.count(table).await, 0, "a refused Playbook leaves no {table} rows");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_playbook_full_expands_once_and_joins_at_the_exit() {
    let dir = temp_dir();
    let bench = pipeline_bench(dir.path(), "dev-e06-11-full-dag").await;
    let p = pipeline(&bench).await;

    let Reply::Orchestration(OrchestrationReply::GoalCreated {
        workflow_ids,
        session_ids,
        notes,
        ..
    }) = &p.created.reply
    else {
        panic!("not a created goal: {:?}", p.created.reply);
    };
    assert_eq!(
        workflow_ids.iter().map(|id| p.name(id)).collect::<Vec<_>>(),
        ["lint", "test", "ship"],
        "the whole DAG is laid out in one go, dependencies first"
    );
    assert_eq!(session_ids.len(), 2, "only the two nodes without dependencies start");
    assert!(notes.contains(&Note::GoalCreated {
        goal_id: p.goal.clone(),
        kind: "Playbook".to_string(),
        project: "app".to_string(),
        template: "tools/pipeline".to_string(),
        input_valid: true,
    }));
    assert_eq!(
        notes.iter().filter(|note| matches!(note, Note::WorkflowCreated { .. })).count(),
        3
    );
    assert_eq!(p.story(notes), ["lint pending->running by created", "test pending->running by created"]);
    assert_eq!(
        states(&bench, &p).await,
        s(&[("lint", "running", None), ("ship", "pending", None), ("test", "running", None)])
    );
    let edges: Vec<(String, String, Value)> = bench
        .rows(
            "SELECT e.from_id, e.to_id, e.kind FROM workflow_edges e JOIN workflows w ON w.id = e.to_id \
             WHERE w.goal_id = ?1 ORDER BY e.from_id",
            &p.goal,
        )
        .await
        .into_iter()
        .map(|row| (p.name(row[0].as_str().expect("from")), p.name(row[1].as_str().expect("to")), row[2].clone()))
        .collect();
    assert_eq!(
        edges,
        [
            ("lint".to_string(), "ship".to_string(), json!("depends_on")),
            ("test".to_string(), "ship".to_string(), json!("depends_on")),
        ]
    );
    assert!(bench.sessions_of(p.id("ship")).await.is_empty(), "the join waits for both");
    assert_eq!(
        bench.journal_of(&p.goal).await[..4],
        ["goal.created", "workflow.created", "workflow.created", "workflow.created"],
        "the goal and every node are written in the creating transaction"
    );

    let daemon = Daemon::new();
    daemon
        .report("lint", done("clean"))
        .report("test", done("green"))
        .report("package", done("packed"))
        .report("publish", done("published"));
    let outcomes = bench.drive(&daemon, &p.created).await;
    assert_eq!(
        p.story(&all_notes(&outcomes)),
        [
            "lint running->done by report",
            "test running->done by report",
            "ship pending->running by dependencies_done",
            "ship running->done by report",
            "goal running->completed",
        ]
    );
    assert_eq!(
        states(&bench, &p).await,
        s(&[("lint", "done", None), ("ship", "done", None), ("test", "done", None)])
    );
    let ship_nodes: Vec<Value> = bench
        .sessions_of(p.id("ship"))
        .await
        .iter()
        .map(|session| session["node_id"].clone())
        .collect();
    assert_eq!(ship_nodes, [json!("package"), json!("publish")], "the exit node runs its own chain");
    assert_eq!(goal_row(&bench, &p).await, (json!("completed"), true));
    assert_eq!(bench.count("events").await, 0, "delivery wakes no Router");
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_playbook_full_topology_is_frozen_while_it_runs() {
    let dir = temp_dir();
    let bench = pipeline_bench(dir.path(), "dev-e06-11-full-frozen").await;
    let router = bench.router().await;
    let p = pipeline(&bench).await;
    let lint_session = bench.sessions_of(p.id("lint")).await[0]["id"].as_str().expect("session id").to_string();
    let (turn_id, input) = opened(&bench, &lint_session).await;
    let footprint = (bench.count("workflows").await, bench.count("workflow_edges").await);

    let mut from_router = work("implement", "one more node");
    from_router.goal_id = Some(p.goal.clone());
    let err = bench.dispatch(&router, from_router).await.expect_err("the Router adds no node");
    assert_eq!(err.code, PLAYBOOK_TOPOLOGY_FROZEN, "{err}");
    let err = bench.dispatch(&lint_session, work("implement", "a helper")).await.expect_err("a node adds no node");
    assert_eq!(err.code, PLAYBOOK_TOPOLOGY_FROZEN, "{err}");

    let ended = end_turn(
        &bench,
        &lint_session,
        &turn_id,
        script_input(input),
        json!({ "state": "done", "summary": "clean", "next": { "template": "implement", "request": "and more" } }),
    )
    .await;
    let rejected: Vec<String> = notes_of(&ended)
        .iter()
        .filter_map(|note| match note {
            Note::ReportRejected { code, .. } => Some(code.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(rejected, [PLAYBOOK_TOPOLOGY_FROZEN], "a node report cannot ask for a next step");
    assert_eq!(
        (bench.count("workflows").await, bench.count("workflow_edges").await),
        footprint,
        "the frozen topology is untouched"
    );
    assert_eq!(bench.count("events").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_playbook_full_blocked_node_fails_in_place_and_send_unblocks() {
    let dir = temp_dir();
    let bench = pipeline_bench(dir.path(), "dev-e06-11-full-blocked").await;
    let router = bench.router().await;
    let p = pipeline(&bench).await;
    let daemon = Daemon::new();
    daemon.report("lint", done("clean")).report(
        "test",
        json!({ "state": "blocked", "summary": "stuck", "reason": "the signing key is missing" }),
    );
    let outcomes = bench.drive(&daemon, &p.created).await;
    let notes = all_notes(&outcomes);
    assert_eq!(
        p.story(&notes),
        [
            "lint running->done by report",
            "test running->failed by report",
            "goal running->failed",
        ]
    );
    assert_eq!(p.faults(&notes), ["test orphan_blocked set: the signing key is missing"]);
    assert_eq!(
        states(&bench, &p).await,
        s(&[("lint", "done", None), ("ship", "pending", None), ("test", "failed", Some("orphan_blocked"))])
    );
    assert_eq!(
        bench.rows("SELECT task_state FROM sessions WHERE workflow_id = ?1", p.id("test")).await,
        [[json!("blocked")]],
        "the node keeps its blocked task state"
    );
    assert_eq!(goal_row(&bench, &p).await, (json!("failed"), false));
    assert_eq!(bench.count("events").await, 0, "no event goes to the Router");
    assert_eq!(
        bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", &router).await,
        [[json!(0)]],
        "the Router's queue stays empty"
    );

    let sent = bench
        .orchestrate(Actor::Human, send(p.id("test"), "the key is in place"))
        .await
        .expect("send unblocks the node");
    let notes = notes_of(&sent);
    assert_eq!(
        p.faults(&notes),
        ["test orphan_blocked cleared: the signing key is missing"]
    );
    assert_eq!(p.story(&notes), ["test failed->running by TurnStart", "goal failed->running"]);

    daemon
        .report("test", done("green"))
        .report("package", done("packed"))
        .report("publish", done("published"));
    let outcomes = bench.drive(&daemon, &sent).await;
    assert_eq!(
        p.story(&all_notes(&outcomes)),
        [
            "test running->done by report",
            "ship pending->running by dependencies_done",
            "ship running->done by report",
            "goal running->completed",
        ]
    );
    assert_eq!(
        states(&bench, &p).await,
        s(&[("lint", "done", None), ("ship", "done", None), ("test", "done", None)])
    );
    assert_eq!(goal_row(&bench, &p).await, (json!("completed"), true));
    assert_eq!(bench.count("events").await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_playbook_full_send_after_delivery_reopens_the_exit() {
    let dir = temp_dir();
    let bench = pipeline_bench(dir.path(), "dev-e06-11-full-retouch").await;
    let (p, _) = delivered(&bench).await;
    assert_eq!(goal_row(&bench, &p).await, (json!("completed"), true));

    let sent = bench
        .orchestrate(Actor::Human, send(p.id("ship"), "say which commit was published"))
        .await
        .expect("send reopens the delivered exit");
    let Reply::Orchestration(OrchestrationReply::Sent { target_node_id, .. }) = &sent.reply else {
        panic!("not a send receipt: {:?}", sent.reply);
    };
    assert_eq!(target_node_id, "publish", "the last writing node takes the touch-up");
    assert_eq!(
        p.story(&notes_of(&sent)),
        ["ship done->running by TurnStart", "goal completed->running"]
    );
    assert_eq!(goal_row(&bench, &p).await, (json!("running"), false));

    let daemon = Daemon::new();
    daemon.report("publish", done("published c0ffee"));
    let outcomes = bench.drive(&daemon, &sent).await;
    assert_eq!(
        p.story(&all_notes(&outcomes)),
        ["ship running->done by report", "goal running->completed"]
    );
    assert_eq!(
        states(&bench, &p).await,
        s(&[("lint", "done", None), ("ship", "done", None), ("test", "done", None)])
    );
    assert_eq!(goal_row(&bench, &p).await, (json!("completed"), true));
    for node in ["lint", "test"] {
        assert_eq!(bench.sessions_of(p.id(node)).await.len(), 1, "{node} does not run again");
    }
    assert_eq!(bench.count("events").await, 0);
}
