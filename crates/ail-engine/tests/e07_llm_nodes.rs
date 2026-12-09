mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_config::Official;
use ail_engine::zones::clients::{ClientsCommand, SwitchEnding};
use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply, workflow_subtitle};
use ail_engine::zones::sessions::{
    CLOSE_FAILED, InputBlock, NewSession, Note, OpenedInfo, Owner, SessionsCommand, SessionsEffect, SessionsReply, Settings, TurnInput,
};
use ail_engine::zones::tools::seats::SeatNote;
use ail_engine::{Actor, Command, EffectAction, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_testkit::{contract_yaml, temp_dir};
use serde_json::{Value, json};

use support::{Bench, dispatched, goal_created, input_block, notes, only_effect, transitions, turn_effect, work};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const LLM_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: coder, prompt: prompts/coder.md, permissions: [workspace_read, workspace_write]}
  - {name: critic, prompt: prompts/critic.md, permissions: [workspace_read], tier: strong}
  - {name: planner, prompt: prompts/planner.md, permissions: [workspace_read, workflow_dispatch, module_dispatch], tier: strong}
workflows:
  - name: code-review
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: implement, role: coder}
      - {node: review, role: critic, rollback_to: implement, max_rounds: 1}
  - {name: plan, role_class: architect, graph: execute, closing_mode: none, chain: [{node: architect, role: planner}]}
goals:
  - name: code
    input_schema: {type: object}
    nodes: [{id: run, workflow: code-review}]
";

const BINDINGS: &str = "
- {scope: tier, key: default, harness: claude}
- {scope: tier, key: strong, harness: codex, model: gpt-strong, thinking: high, client_name: c2}
- {scope: project_role, key: 'app:tools/coder', harness: claude, model: sonnet, thinking: low}
";

const CRITIC_ON_C1: &str = "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: tools/critic, harness: claude, client_name: c1}
- {scope: project_role, key: 'app:tools/coder', harness: claude, model: sonnet, thinking: low}
";

async fn push_llm(bench: &Bench, tools_commit: &str) {
    let files = [
        ("main/.ail/main.yaml", MAIN_YAML),
        ("tools/.ail/plugin.yaml", LLM_PLUGIN_YAML),
        ("tools/.ail/prompts/coder.md", "Write the code."),
        ("tools/.ail/prompts/critic.md", "Review the change."),
        ("tools/.ail/prompts/planner.md", "Plan the work."),
    ];
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), tools_commit.to_string()),
                ]),
                files: files
                    .iter()
                    .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
                    .collect(),
            }),
        )
        .await
        .expect("push the model-role templates");
    assert!(
        matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
        "{:?}",
        pushed.reply
    );
}

async fn llm_bench_bound(dir: &Path, instance: &str, bindings: &str) -> Bench {
    let bench = Bench::open(dir, instance).await;
    bench.set_bindings(bindings);
    push_llm(&bench, "11a7").await;
    bench
}

async fn llm_bench(dir: &Path, instance: &str) -> Bench {
    llm_bench_bound(dir, instance, BINDINGS).await
}

async fn rebind(bench: &Bench, bindings: &str) {
    bench.set_bindings(bindings);
    let rechecked = bench
        .apply(Actor::Human, Command::Config(ConfigCommand::Recheck))
        .await
        .expect("recheck the configuration against the new bindings");
    assert!(
        matches!(rechecked.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
        "{:?}",
        rechecked.reply
    );
}

fn refused_for_another_client(result: Result<Outcome, EngineError>, role: &str, bound: &str, home: &str) {
    let err = result.expect_err("a binding that names another client is refused");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err:?}");
    for part in [role, &format!("client {bound}"), &format!("client is {home}")] {
        assert!(err.message.contains(part), "the refusal names {part:?}: {}", err.message);
    }
}

async fn counts(bench: &Bench, tables: &[&str]) -> Vec<i64> {
    let mut counted = Vec::new();
    for table in tables {
        counted.push(bench.count(table).await);
    }
    counted
}

fn settings(model: &str, thinking: &str) -> Settings {
    Settings {
        mode: None,
        model: Some(model.to_string()),
        thinking: Some(thinking.to_string()),
    }
}

fn acp_open(outcome: &Outcome, session_id: &str) -> (String, String, Settings, Option<String>) {
    outcome
        .effects
        .iter()
        .find_map(|effect| match &effect.action {
            EffectAction::Sessions(SessionsEffect::Open {
                session_id: id,
                harness,
                settings,
                project,
                ..
            }) if id == session_id => {
                assert_eq!(harness["kind"], json!("acp"), "a model session opens over ACP: {harness}");
                let name = harness["name"].as_str().expect("the harness name").to_string();
                Some((effect.client.clone(), name, settings.clone(), project.clone()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no open effect for {session_id}: {:?}", outcome.effects))
}

fn instruction(text: &str, title: &str, workflow_id: &str, node_id: &str) -> Value {
    json!({ "text": text, "title": title, "workflow_id": workflow_id, "node_id": node_id })
}

fn handoff(from_node: &str, summary: &str) -> Value {
    json!({ "text": format!("node {from_node} handed over: {summary}"), "from_node": from_node, "summary": summary })
}

async fn inbox(bench: &Bench, session_id: &str) -> Vec<(String, String, Value)> {
    bench
        .rows("SELECT kind, origin_kind, body FROM session_inbox WHERE session_id = ?1 ORDER BY id", session_id)
        .await
        .into_iter()
        .map(|row| {
            let body = row[2].as_str().expect("an inbox body");
            (
                row[0].as_str().expect("an inbox kind").to_string(),
                row[1].as_str().expect("an inbox origin").to_string(),
                serde_json::from_str(body).unwrap_or_else(|e| panic!("an inbox body is JSON ({e}): {body}")),
            )
        })
        .collect()
}

fn queued(bodies: &[Value]) -> Vec<(String, String, Value)> {
    bodies
        .iter()
        .map(|body| ("instruction".to_string(), "engine".to_string(), body.clone()))
        .collect()
}

async fn row_of(bench: &Bench, session_id: &str) -> [Value; 7] {
    let row = bench.session(session_id).await;
    ["owner", "node_id", "harness", "model", "thinking", "client", "interactive"].map(|field| row[field].clone())
}

fn first_turn(input: &TurnInput, bodies: &[Value]) {
    let blocks: Vec<_> = bodies
        .iter()
        .map(|body| {
            let summary = body["text"].as_str().expect("the instruction text").to_string();
            input_block("event_envelope", "engine", &summary, body.clone())
        })
        .collect();
    assert_eq!(input.blocks, blocks);
    assert!(input.script.is_none(), "a model turn has no script input: {input:?}");
    assert!(input.inject.is_some(), "the first model turn carries the context injection: {input:?}");
}

async fn opened_turn(bench: &Bench, client: &str, session_id: &str) -> (String, TurnInput) {
    let opened = bench.live_opened(client, session_id).await;
    let (turn_id, input) = turn_effect(&opened, client);
    let trigger = bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn_id).await;
    assert_eq!(trigger, [[json!("instruction")]], "the first turn starts from the queued instruction");
    assert!(inbox(bench, session_id).await.is_empty(), "the instruction left the inbox");
    (turn_id.to_string(), input.clone())
}

fn moves(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::ChainMoved { from_node, to_node, .. } => Some(format!("{from_node}->{to_node}")),
            _ => None,
        })
        .collect()
}

struct Handed {
    goal_id: String,
    workflow_id: String,
    implement: String,
    review: String,
    outcome: Outcome,
}

async fn implement_done(bench: &Bench) -> Handed {
    let created = bench
        .create("Story", Some("tools/code-review"), "add search")
        .await
        .expect("create a model-role Story");
    let (goal_id, workflow_id, implement, _) = goal_created(&created);
    let (turn, input) = opened_turn(bench, "c2", &implement).await;
    let outcome = bench
        .finish("c2", &implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "search added" })))
        .await;
    assert_eq!(moves(&notes(&outcome)), ["implement->review"]);
    let review = bench
        .rows("SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = 'review'", &workflow_id)
        .await;
    let review = review[0][0].as_str().expect("the review node got a session").to_string();
    Handed {
        goal_id,
        workflow_id,
        implement,
        review,
        outcome,
    }
}

async fn user_session(bench: &Bench, client: &str, project: Option<&str>, permissions: &[&str]) -> String {
    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: permissions.iter().map(|p| p.to_string()).collect(),
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: client.to_string(),
                project: project.map(str::to_string),
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("open a user session");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, client) else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    session_id.clone()
}

async fn assistant_call(bench: &Bench, caller: &str, preset: &str) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Session(caller.to_string()),
            Command::Sessions(SessionsCommand::Call {
                preset: preset.to_string(),
                request: "look at src".to_string(),
                paths: Vec::new(),
            }),
        )
        .await
}

fn child_of(outcome: &Outcome) -> String {
    let Reply::Sessions(SessionsReply::Called { session_id, .. }) = &outcome.reply else {
        panic!("not a call: {:?}", outcome.reply);
    };
    session_id.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_1_llm_story_opens_an_acp_session_from_the_binding_and_starts_the_first_turn_once_open() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-1-llm-story").await;
    let created = bench
        .create("Story", Some("tools/code-review"), "add search")
        .await
        .expect("create a model-role Story");
    let (_, workflow_id, session_id, _) = goal_created(&created);
    let SessionsEffect::Open { cwd, .. } = only_effect(&created, "c2") else {
        panic!("creating the Story opens its first node: {:?}", created.effects);
    };
    assert_eq!(cwd, &None);
    assert_eq!(
        acp_open(&created, &session_id),
        ("c2".to_string(), "claude".to_string(), settings("sonnet", "low"), Some("app".to_string())),
        "project_role app:tools/coder wins, and a binding without a client runs on the project's client"
    );
    assert_eq!(
        row_of(&bench, &session_id).await,
        [json!("workflow"), json!("implement"), json!("claude"), json!("sonnet"), json!("low"), json!("c2"), json!(1)]
    );
    let row = bench.session(&session_id).await;
    assert_eq!((&row["status"], &row["task_state"]), (&json!("running"), &json!("active")));
    let body = instruction("add search", "add search", &workflow_id, "implement");
    assert_eq!(inbox(&bench, &session_id).await, queued(&[body.clone()]), "the first instruction waits for the open");
    assert_eq!(bench.workflow(&workflow_id).await["state"], json!("running"));

    let (_, input) = opened_turn(&bench, "c2", &session_id).await;
    first_turn(&input, &[body]);
    let row = bench.session(&session_id).await;
    assert_eq!((&row["status"], &row["task_state"]), (&json!("running"), &json!("active")));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_1_llm_epic_dispatch_and_playbook_open_acp_sessions_on_the_project_client() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-1-llm-epic").await;

    let epic = bench
        .create("Epic", Some("tools/plan"), "plan billing")
        .await
        .expect("create a model-role Epic");
    let (_, architect, architect_session, _) = goal_created(&epic);
    only_effect(&epic, "c2");
    assert_eq!(
        acp_open(&epic, &architect_session),
        ("c2".to_string(), "codex".to_string(), settings("gpt-strong", "high"), Some("app".to_string())),
        "tier strong binds the planner to codex and names the project's own client c2"
    );
    assert_eq!(
        row_of(&bench, &architect_session).await,
        [json!("workflow"), json!("architect"), json!("codex"), json!("gpt-strong"), json!("high"), json!("c2"), json!(1)]
    );
    let (_, input) = opened_turn(&bench, "c2", &architect_session).await;
    first_turn(&input, &[instruction("plan billing", "plan billing", &architect, "architect")]);

    let sent = bench
        .dispatch(&architect_session, work("tools/code-review", "search"))
        .await
        .expect("the model architect dispatches a model-role worker");
    let (child, state, child_session) = dispatched(&sent);
    assert_eq!(state, "running");
    let child_session = child_session.expect("a workflow without predecessors opens its first node");
    only_effect(&sent, "c2");
    assert_eq!(
        acp_open(&sent, &child_session),
        ("c2".to_string(), "claude".to_string(), settings("sonnet", "low"), Some("app".to_string()))
    );
    assert_eq!(
        inbox(&bench, &child_session).await,
        queued(&[instruction("search, please", "search", &child, "implement")])
    );

    let playbook = bench
        .apply(
            Actor::Human,
            Command::Orchestration(OrchestrationCommand::CreateGoal {
                kind: "Playbook".to_string(),
                project: "app".to_string(),
                title: "code search".to_string(),
                request: None,
                template: Some("tools/code".to_string()),
                inputs: Some(json!({ "topic": "search" })),
                idempotency_key: None,
            }),
        )
        .await
        .expect("create a model-role Playbook");
    let (_, run, run_session, _) = goal_created(&playbook);
    only_effect(&playbook, "c2");
    assert_eq!(
        acp_open(&playbook, &run_session),
        ("c2".to_string(), "claude".to_string(), settings("sonnet", "low"), Some("app".to_string()))
    );
    let body = instruction(&json!({ "topic": "search" }).to_string(), "run", &run, "implement");
    assert_eq!(inbox(&bench, &run_session).await, queued(&[body.clone()]));
    let (_, input) = opened_turn(&bench, "c2", &run_session).await;
    first_turn(&input, &[body]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_chain_hands_implement_to_review_and_a_pass_closes_the_story() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-chain").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, review) = (&handed.workflow_id, &handed.review);
    assert_eq!(
        acp_open(&handed.outcome, review),
        ("c2".to_string(), "codex".to_string(), settings("gpt-strong", "high"), Some("app".to_string())),
        "the critic's tier strong binding runs it on the project's client"
    );
    assert_eq!(bench.session(&handed.implement).await["task_state"], json!("done"));
    assert_eq!(
        row_of(&bench, review).await,
        [json!("workflow"), json!("review"), json!("codex"), json!("gpt-strong"), json!("high"), json!("c2"), json!(1)]
    );
    assert_eq!(bench.session(review).await["task_state"], json!("active"));

    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let passed = bench
        .finish(
            "c2",
            review,
            &turn,
            input,
            "end_turn",
            Some(json!({ "state": "done", "summary": "search reads well", "verdict": "pass" })),
        )
        .await;
    assert_eq!(
        transitions(&notes(&passed)),
        [
            "workflow running->done by report".to_string(),
            format!("goal running->completed by workflow {workflow_id} done"),
        ]
    );
    let workflow = bench.workflow(workflow_id).await;
    assert_eq!((&workflow["state"], &workflow["closing_state"]), (&json!("done"), &json!("done")));
    assert_eq!(bench.goal(&handed.goal_id).await["state"], json!("completed"));
    assert_eq!(bench.session(review).await["task_state"], json!("done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_first_created_successor_starts_with_the_instruction_and_the_previous_node_s_summary() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-handoff").await;
    let handed = implement_done(&bench).await;
    let bodies = [
        instruction("add search", "add search", &handed.workflow_id, "review"),
        handoff("implement", "search added"),
    ];
    assert_eq!(
        inbox(&bench, &handed.review).await,
        queued(&bodies),
        "the new review node waits with the workflow instruction and the handoff, as a reused node gets it"
    );
    let (_, input) = opened_turn(&bench, "c2", &handed.review).await;
    first_turn(&input, &bodies);
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_llm_a_workflow_node_bound_to_another_client_borrows_that_client_and_injects_remote_workspace() {
    let dir = temp_dir();
    let bench = llm_bench_bound(dir.path(), "dev-e04-7-llm-node", CRITIC_ON_C1).await;
    let created = bench
        .create("Story", Some("tools/code-review"), "add search")
        .await
        .expect("a workflow with a cross-machine reviewer opens its first node on the project client");
    let (_, workflow_id, implement, _) = goal_created(&created);
    assert_eq!(
        acp_open(&created, &implement),
        ("c2".to_string(), "claude".to_string(), settings("sonnet", "low"), Some("app".to_string())),
    );
    let (turn, input) = opened_turn(&bench, "c2", &implement).await;
    let handed = bench
        .finish("c2", &implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "search added" })))
        .await;
    let review = bench
        .rows("SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = 'review'", &workflow_id)
        .await[0][0]
        .as_str()
        .expect("review session created")
        .to_string();
    assert_eq!(
        acp_open(&handed, &review),
        ("c1".to_string(), "claude".to_string(), Settings::default(), None),
        "the review node borrows client c1 in its local draft dir while keeping project app in sessions.project"
    );
    assert_eq!(bench.session(&review).await["project"], json!("app"));
    let (_, review_input) = opened_turn(&bench, "c1", &review).await;
    let inject = review_input.inject.as_ref().expect("first turn carries injection");
    assert!(
        inject
            .items
            .iter()
            .any(|item| item.name == "remote_workspace" && item.value["host"] == json!("c2") && item.value["project"] == json!("app")),
        "borrowed reviewer receives remote_workspace pointing to c2: {:?}",
        inject.items
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_llm_the_router_bound_to_another_client_is_refused_and_otherwise_opens_on_the_main_client() {
    let dir = temp_dir();
    let official = Official::embedded().expect("the embedded official");
    let bench = Bench::open_official(dir.path(), "dev-e04-7-llm-router", &[], official).await;
    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: claude, client_name: c2}
",
    )
    .await;
    let tables = ["sessions", "events"];
    let before = counts(&bench, &tables).await;
    let message = OrchestrationCommand::RouterMessage { text: "what is new?".to_string() };
    refused_for_another_client(bench.orchestrate(Actor::Human, message.clone()).await, "official/router", "c2", "c1");
    assert_eq!(counts(&bench, &tables).await, before, "neither the Router nor the message is written");

    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: claude, client_name: c1}
",
    )
    .await;
    let asked = bench
        .orchestrate(Actor::Human, message)
        .await
        .expect("a Router bound to the main repo's client opens");
    let router = bench.rows("SELECT id FROM sessions WHERE owner = ?1", "server").await;
    let router = router[0][0].as_str().expect("the Router session").to_string();
    assert_eq!(
        acp_open(&asked, &router),
        ("c1".to_string(), "claude".to_string(), Settings::default(), Some("main".to_string()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_llm_router_rebuild_switches_harness_and_rotates_epoch() {
    let dir = temp_dir();
    let official = Official::embedded().expect("the embedded official");
    let bench = Bench::open_official(dir.path(), "dev-e04-7-llm-router-rebuild", &[], official).await;
    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: claude, client_name: c1}
",
    )
    .await;
    let first = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect("rebuilding before a Router exists creates it");
    let router = bench.rows("SELECT id FROM sessions WHERE owner = ?1", "server").await;
    let router = router[0][0].as_str().expect("the Router session").to_string();
    assert_eq!(
        acp_open(&first, &router),
        ("c1".to_string(), "claude".to_string(), Settings::default(), Some("main".to_string()))
    );
    bench.live_opened("c1", &router).await;

    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: codex, model: gpt-5, thinking: high, client_name: c1}
",
    )
    .await;
    let rebuilt = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect("rebuilding an idle live Router closes the old process and rotates epoch");
    assert_eq!(
        rebuilt.effects.len(),
        1,
        "closing old Router first: {:?}",
        rebuilt.effects
    );
    assert!(matches!(
        &rebuilt.effects[0].action,
        EffectAction::Sessions(SessionsEffect::Close { session_id }) if session_id == &router
    ));
    let closed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: router.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("closing old Router triggers reopening with the new harness");
    assert_eq!(
        acp_open(&closed, &router),
        (
            "c1".to_string(),
            "codex".to_string(),
            Settings {
                mode: None,
                model: Some("gpt-5".to_string()),
                thinking: Some("high".to_string()),
            },
            Some("main".to_string())
        )
    );
    assert_eq!(bench.session(&router).await["context_epoch"], json!(1));
    assert_eq!(bench.session(&router).await["harness"], json!("codex"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_llm_router_rebuild_recovers_after_desk_restart() {
    let dir = temp_dir();
    let official = Official::embedded().expect("the embedded official");
    let bench = Bench::open_official(dir.path(), "dev-e04-7-llm-router-rebuild-recover", &[], official).await;
    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: claude, client_name: c1}
",
    )
    .await;
    bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect("create the Router");
    let router = bench.rows("SELECT id FROM sessions WHERE owner = ?1", "server").await[0][0]
        .as_str()
        .expect("the Router session")
        .to_string();
    bench.live_opened("c1", &router).await;

    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: codex, model: gpt-5, thinking: high, client_name: c1}
",
    )
    .await;
    let rebuilt = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect("rebuild live Router");
    assert!(matches!(
        &rebuilt.effects[0].action,
        EffectAction::Sessions(SessionsEffect::Close { session_id }) if session_id == &router
    ));

    let recovered = bench.recover().await;
    assert_eq!(bench.session(&router).await["status"], json!("running"));
    assert_eq!(bench.session(&router).await["error"], Value::Null);
    assert!(
        recovered.effects.iter().any(|effect| matches!(
            &effect.action,
            EffectAction::Sessions(SessionsEffect::Close { session_id }) if session_id == &router
        )),
        "recover resends Close while rebuilding live Router: {:?}",
        recovered.effects
    );

    let reopened = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: router.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("closing old Router opens new harness");
    assert_eq!(acp_open(&reopened, &router).1, "codex");
    bench.live_opened("c1", &router).await;

    bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::Close { session_id: router.clone() }))
        .await
        .expect("close Router so next message triggers a cold start");
    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: router.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("Router closed");
    let messaged = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterMessage { text: "ping".to_string() })
        .await
        .expect("queue Router message");
    assert!(
        messaged.effects.iter().any(|effect| matches!(
            &effect.action,
            EffectAction::Sessions(SessionsEffect::Open { session_id, resume: Some(_), .. }) if session_id == &router
        )),
        "cold start opens with resume: {:?}",
        messaged.effects
    );
    let cold_opened = bench.live_opened("c1", &router).await;
    let (turn_id, input) = turn_effect(&cold_opened, "c1");
    bench.finish("c1", &router, turn_id, input.clone(), "end_turn", None).await;

    bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::Close { session_id: router.clone() }))
        .await
        .expect("close Router again before second rebuild");
    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: router.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("Router closed before second rebuild");

    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: claude, model: opus, thinking: max, client_name: c1}
",
    )
    .await;
    let rebuilt2 = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect("rebuild closed Router directly opens new harness");
    assert_eq!(acp_open(&rebuilt2, &router).1, "claude");

    let recovered2 = bench.recover().await;
    assert_eq!(bench.session(&router).await["status"], json!("running"));
    assert_eq!(bench.session(&router).await["context_epoch"], json!(2));
    assert!(
        recovered2.effects.iter().any(|effect| matches!(
            &effect.action,
            EffectAction::Sessions(SessionsEffect::Open { session_id, resume: None, .. }) if session_id == &router
        )),
        "recover resends fresh Open after rebuild even when an older cold_start exists in journal: {:?}",
        recovered2.effects
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_llm_router_rebuild_rejects_invalid_states() {
    let dir = temp_dir();
    let official = Official::embedded().expect("the embedded official");
    let bench = Bench::open_official(dir.path(), "dev-e04-7-llm-router-rebuild-guards", &[], official).await;
    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: claude, client_name: c1}
",
    )
    .await;
    bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect("create the Router");
    let router = bench.rows("SELECT id FROM sessions WHERE owner = ?1", "server").await[0][0]
        .as_str()
        .expect("the Router session")
        .to_string();

    let opening_err = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect_err("rebuilding while Router is still opening must be rejected");
    assert_eq!(opening_err.code, INVALID_ARGUMENT, "{opening_err:?}");

    bench.live_opened("c1", &router).await;

    let msg = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterMessage { text: "busy".to_string() })
        .await
        .expect("start a Router turn");
    let (turn_id, input) = turn_effect(&msg, "c1");
    let turn_err = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect_err("rebuilding with a turn in progress must be rejected");
    assert_eq!(turn_err.code, INVALID_ARGUMENT, "{turn_err:?}");
    bench.finish("c1", &router, turn_id, input.clone(), "end_turn", None).await;

    bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::Close { session_id: router.clone() }))
        .await
        .expect("begin closing Router");
    let closing_err = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect_err("rebuilding while Router is closing must be rejected");
    assert_eq!(closing_err.code, INVALID_ARGUMENT, "{closing_err:?}");

    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::CloseFailed {
                session_id: router.clone(),
                message: "child stuck".to_string(),
                surviving_pids: vec![4242],
            }),
        )
        .await
        .expect("mark close failed");
    let close_failed_err = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect_err("rebuilding after close_failed must return CLOSE_FAILED");
    assert_eq!(close_failed_err.code, CLOSE_FAILED, "{close_failed_err:?}");

    bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::ConfirmCloseFailed { session_id: router.clone() }))
        .await
        .expect("confirm close failed");
    bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: router.clone(),
                killed_pids: vec![4242],
            }),
        )
        .await
        .expect("finish forced close");

    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: script-engine, client_name: c1}
",
    )
    .await;
    let script_err = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect_err("rebuilding Router onto script-engine must be rejected");
    assert_eq!(script_err.code, INVALID_ARGUMENT, "{script_err:?}");

    rebind(
        &bench,
        "
- {scope: tier, key: default, harness: claude}
- {scope: role, key: official/router, harness: claude, client_name: c2}
",
    )
    .await;
    let client_err = bench
        .orchestrate(Actor::Human, OrchestrationCommand::RouterRebuild)
        .await
        .expect_err("rebuilding Router onto non-main client must be rejected");
    assert_eq!(client_err.code, INVALID_ARGUMENT, "{client_err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_llm_a_sub_session_in_a_project_defaults_to_the_project_client_or_borrows_its_bound_client() {
    let dir = temp_dir();
    let bench = llm_bench_bound(dir.path(), "dev-e04-7-llm-subcall", CRITIC_ON_C1).await;
    let in_app = user_session(&bench, "c1", Some("app"), &["workspace_read", "workspace_write", "assistant_call"]).await;

    let borrowed = assistant_call(&bench, &in_app, "tools/critic")
        .await
        .expect("a sub-session explicitly bound to c1 borrows c1 while keeping project app");
    let critic_child = child_of(&borrowed);
    assert_eq!(
        acp_open(&borrowed, &critic_child),
        ("c1".to_string(), "claude".to_string(), Settings::default(), None),
        "explicit client_name c1 opens on c1 without requiring a local app checkout on c1"
    );
    assert_eq!(bench.session(&critic_child).await["project"], json!("app"));

    let called = assistant_call(&bench, &in_app, "tools/coder")
        .await
        .expect("a sub-session whose binding names no client opens");
    let child = child_of(&called);
    assert_eq!(
        acp_open(&called, &child),
        ("c2".to_string(), "claude".to_string(), settings("sonnet", "low"), Some("app".to_string())),
        "the child works in project app, so an unbound client defaults to app's client c2"
    );

    let free = user_session(&bench, "c2", None, &["workspace_read", "assistant_call"]).await;
    let called = assistant_call(&bench, &free, "tools/critic")
        .await
        .expect("a sub-session without a project follows its binding");
    let child = child_of(&called);
    assert_eq!(
        acp_open(&called, &child),
        ("c1".to_string(), "claude".to_string(), Settings::default(), None),
        "without a project the binding's client c1 wins over the caller's c2"
    );
}

const CODEX_SEAT: &str = "core:harness:codex";

fn idle_ms() -> i64 {
    let minutes = contract_yaml("harness/defs.yaml")["globals"]["idle_close_minutes"]
        .as_i64()
        .expect("globals.idle_close_minutes");
    minutes * 60_000
}

fn revise(summary: &str, reason: &str) -> Value {
    json!({ "state": "done", "summary": summary, "verdict": "revise", "reason": reason })
}

fn rolled_back(reason: &str) -> Value {
    json!({ "text": reason, "verdict": "revise", "from_node": "review", "rounds": 1, "max_rounds": 1 })
}

fn envelope(body: &Value) -> Vec<InputBlock> {
    let summary = body["text"].as_str().expect("the instruction text");
    vec![input_block("event_envelope", "engine", summary, body.clone())]
}

async fn node_row(bench: &Bench, session_id: &str) -> [Value; 3] {
    let row = bench.session(session_id).await;
    [row["task_state"].clone(), row["status"].clone(), row["process_alive"].clone()]
}

fn open_of<'a>(outcome: &'a Outcome, session_id: &str) -> Option<&'a Option<String>> {
    outcome.effects.iter().find_map(|effect| match &effect.action {
        EffectAction::Sessions(SessionsEffect::Open { session_id: id, resume, .. }) if id == session_id => Some(resume),
        _ => None,
    })
}

fn turn_of(outcome: &Outcome, session_id: &str) -> Option<(String, TurnInput)> {
    outcome.effects.iter().find_map(|effect| match &effect.action {
        EffectAction::Sessions(SessionsEffect::Turn {
            session_id: id,
            turn_id,
            input,
            ..
        }) if id == session_id => Some((turn_id.clone(), input.clone())),
        _ => None,
    })
}

async fn trigger_of(bench: &Bench, turn_id: &str) -> Value {
    bench.rows("SELECT trigger FROM turns WHERE id = ?1", turn_id).await[0][0].clone()
}

async fn opened_without_external(bench: &Bench, session_id: &str) -> (String, TurnInput) {
    let opened = bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.to_string(),
                opened: OpenedInfo {
                    external_session_id: String::new(),
                    cwd: "/projects/app".to_string(),
                    interactive: true,
                    boot_duration_ms: 2,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the client reports the node open without a harness session id");
    let (turn_id, input) = turn_effect(&opened, "c2");
    assert_eq!(bench.session(session_id).await["external_session_id"], Value::Null);
    (turn_id.to_string(), input.clone())
}

async fn idle_tick(bench: &Bench, session_id: &str) -> Vec<String> {
    bench.clock.advance(idle_ms());
    let ticked = bench.tick().await;
    let closing: Vec<String> = ticked
        .effects
        .iter()
        .filter_map(|effect| match &effect.action {
            EffectAction::Sessions(SessionsEffect::Close { session_id }) => Some(session_id.clone()),
            _ => None,
        })
        .collect();
    assert!(closing.iter().any(|id| id == session_id), "the idle tick closes {session_id}: {:?}", ticked.effects);
    closing
}

async fn report_closed(bench: &Bench, session_id: &str) -> Outcome {
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: session_id.to_string(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("the client reports the idle node closed")
}

async fn idle_close(bench: &Bench, session_id: &str) {
    for id in idle_tick(bench, session_id).await {
        let closed = report_closed(bench, &id).await;
        assert!(closed.effects.is_empty(), "closing an idle node starts nothing: {:?}", closed.effects);
    }
    let row = bench.session(session_id).await;
    assert_eq!((&row["status"], &row["process_alive"]), (&json!("ready"), &json!(0)), "{row}");
}

async fn held_with_the_token(bench: &Bench, outcome: &Outcome, workflow_id: &str, session_id: &str, body: &Value) {
    assert!(
        open_of(outcome, session_id).is_none() && turn_of(outcome, session_id).is_none(),
        "the held node starts nothing yet: {:?}",
        outcome.effects
    );
    assert_eq!(
        node_row(bench, session_id).await,
        [json!("active"), json!("ready"), json!(1)],
        "the node holds the token while its input is held"
    );
    let workflow = bench.workflow(workflow_id).await;
    assert_eq!(
        (&workflow["state"], &workflow["fault_kind"]),
        (&json!("running"), &Value::Null),
        "the held input drives the workflow; no driver is lost"
    );
    let id = workflow_id.to_string();
    let subtitle = bench
        .read(move |conn| workflow_subtitle(conn, &id))
        .await
        .expect("read the workflow subtitle");
    assert_eq!(subtitle, Some("held_input"));
    assert_eq!(inbox(bench, session_id).await, queued(std::slice::from_ref(body)), "the input waits for the hold to end");
}

async fn seat_taken(bench: &Bench) -> (String, String, TurnInput) {
    bench.set_capacities(&[(CODEX_SEAT, "c2", 1)]);
    let chat = codex_chat(bench).await;
    let asked = bench.say(&chat, "what changed?").await;
    let (turn_id, input) = turn_of(&asked, &chat).expect("the chat takes the only codex seat on c2");
    (chat, turn_id, input)
}

async fn queued_with_the_token(bench: &Bench, outcome: &Outcome, workflow_id: &str, session_id: &str, body: &Value) {
    assert!(turn_of(outcome, session_id).is_none(), "the seat is taken: {:?}", outcome.effects);
    assert!(
        notes(outcome).contains(&Note::Seat(SeatNote::Queued {
            key: CODEX_SEAT.to_string(),
            client: "c2".to_string(),
            session_id: session_id.to_string(),
            position: 1,
        })),
        "{:?}",
        notes(outcome)
    );
    assert_eq!(node_row(bench, session_id).await, [json!("active"), json!("queued"), json!(1)]);
    let workflow = bench.workflow(workflow_id).await;
    assert_eq!(
        (&workflow["state"], &workflow["fault_kind"]),
        (&json!("queued"), &Value::Null),
        "the workflow shows queued in the same transaction"
    );
    assert_eq!(inbox(bench, session_id).await, queued(std::slice::from_ref(body)));
}

async fn runs_once_the_seat_frees(
    bench: &Bench,
    chat: (String, String, TurnInput),
    workflow_id: &str,
    session_id: &str,
    body: &Value,
) {
    let (chat, chat_turn, chat_input) = chat;
    let freed = bench.finish("c2", &chat, &chat_turn, chat_input, "end_turn", None).await;
    let (turn_id, input) = turn_of(&freed, session_id).expect("the freed seat goes to the queued node");
    assert_eq!(trigger_of(bench, &turn_id).await, json!("instruction"));
    assert_eq!(input.blocks, envelope(body));
    assert!(inbox(bench, session_id).await.is_empty());
    assert_eq!(node_row(bench, session_id).await, [json!("active"), json!("running"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));
}

async fn begin_switch(bench: &Bench) -> i64 {
    bench
        .seed(format!(
            "INSERT INTO version_switches (client, from_version, to_version, artifact_sha256, phase, started_at) \
             VALUES ('c2', 'test', 'next', 'ab12', 'preflight', {now}); \
             UPDATE clients SET state = 'switching' WHERE name = 'c2';",
            now = bench.now()
        ))
        .await;
    let open = bench
        .rows("SELECT id FROM version_switches WHERE client = ?1 AND ended_at IS NULL", "c2")
        .await;
    open[0][0].as_i64().expect("a switch id is an integer")
}

async fn cold_started(bench: &Bench, outcome: &Outcome, workflow_id: &str, session_id: &str, body: &Value) {
    assert_eq!(
        open_of(outcome, session_id),
        Some(&Some("ext-live".to_string())),
        "the idle-closed node resumes its harness session: {:?}",
        outcome.effects
    );
    assert!(turn_of(outcome, session_id).is_none(), "no turn before the node is open: {:?}", outcome.effects);
    assert_eq!(
        node_row(bench, session_id).await,
        [json!("active"), json!("running"), json!(0)],
        "the node holds the token while it opens"
    );
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));
    assert_eq!(inbox(bench, session_id).await, queued(std::slice::from_ref(body)), "the input waits for the open");
}

async fn reopened(bench: &Bench, session_id: &str, body: &Value) -> (String, TurnInput) {
    let (turn_id, input) = opened_turn(bench, "c2", session_id).await;
    assert_eq!(input.blocks, envelope(body), "the opened node reads the input it took the token with");
    assert_eq!(node_row(bench, session_id).await, [json!("active"), json!("running"), json!(1)]);
    (turn_id, input)
}

async fn codex_chat(bench: &Bench) -> String {
    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "codex".to_string(),
                settings: Settings::default(),
                client: "c2".to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("open a codex chat on c2");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, "c2") else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let session_id = session_id.clone();
    let opened = bench.live_opened("c2", &session_id).await;
    assert!(opened.effects.is_empty(), "an idle chat opens without a turn: {:?}", opened.effects);
    session_id
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_an_idle_closed_node_takes_the_token_and_cold_starts_on_rollback_handoff_and_rework() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-cold").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, implement, review) = (&handed.workflow_id, &handed.implement, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;

    idle_close(&bench, implement).await;
    assert_eq!(node_row(&bench, implement).await, [json!("done"), json!("ready"), json!(0)]);
    let rolled = bench
        .finish("c2", review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    assert_eq!(moves(&notes(&rolled)), ["review->implement"]);
    assert_eq!(bench.session(review).await["task_state"], json!("done"));
    let body = rolled_back("cover the empty query");
    cold_started(&bench, &rolled, workflow_id, implement, &body).await;
    let (turn, input) = reopened(&bench, implement, &body).await;

    idle_close(&bench, review).await;
    let next = bench
        .finish("c2", implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "empty query covered" })))
        .await;
    assert_eq!(moves(&notes(&next)), ["implement->review"]);
    let body = handoff("implement", "empty query covered");
    cold_started(&bench, &next, workflow_id, review, &body).await;
    let (turn, input) = reopened(&bench, review, &body).await;
    bench
        .finish(
            "c2",
            review,
            &turn,
            input,
            "end_turn",
            Some(json!({ "state": "done", "summary": "reads well", "verdict": "pass" })),
        )
        .await;
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("done"));

    idle_close(&bench, implement).await;
    let sent = bench
        .orchestrate(
            Actor::Human,
            OrchestrationCommand::WorkflowSend {
                workflow_id: workflow_id.clone(),
                message: "log the slow queries too".to_string(),
                node_id: None,
                interrupt: None,
                images: Vec::new(),
                idempotency_key: None,
            },
        )
        .await
        .expect("a person sends the done workflow back to work");
    let Reply::Orchestration(OrchestrationReply::Sent {
        target_node_id,
        target_session_id,
        ..
    }) = &sent.reply
    else {
        panic!("not a send receipt: {:?}", sent.reply);
    };
    assert_eq!((target_node_id, target_session_id), (&"implement".to_string(), implement));
    let body = json!({ "text": "log the slow queries too" });
    cold_started(&bench, &sent, workflow_id, implement, &body).await;
    reopened(&bench, implement, &body).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_reused_node_waits_queued_for_a_full_harness_seat_with_the_token() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-seat").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, implement, review) = (&handed.workflow_id, &handed.implement, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let rolled = bench
        .finish("c2", review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    let (turn, input) = turn_of(&rolled, implement).expect("the open implement node starts its rework at once");

    bench.set_capacities(&[(CODEX_SEAT, "c2", 1)]);
    let chat = codex_chat(&bench).await;
    let asked = bench.say(&chat, "what changed?").await;
    let (chat_turn, chat_input) = turn_of(&asked, &chat).expect("the chat takes the only codex seat on c2");

    let next = bench
        .finish("c2", implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "empty query covered" })))
        .await;
    assert_eq!(moves(&notes(&next)), ["implement->review"]);
    assert!(turn_of(&next, review).is_none(), "the seat is taken: {:?}", next.effects);
    assert!(
        notes(&next).contains(&Note::Seat(SeatNote::Queued {
            key: CODEX_SEAT.to_string(),
            client: "c2".to_string(),
            session_id: review.clone(),
            position: 1,
        })),
        "{:?}",
        notes(&next)
    );
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("queued"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("queued"));
    let body = handoff("implement", "empty query covered");
    assert_eq!(inbox(&bench, review).await, queued(std::slice::from_ref(&body)));

    let freed = bench.finish("c2", &chat, &chat_turn, chat_input, "end_turn", None).await;
    let (turn_id, input) = turn_of(&freed, review).expect("the freed seat goes to the queued review node");
    assert_eq!(trigger_of(&bench, &turn_id).await, json!("instruction"));
    assert_eq!(input.blocks, envelope(&body));
    assert!(inbox(&bench, review).await.is_empty());
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("running"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_handoff_into_a_node_without_an_external_session_id_fails_it_cleanly() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-no-external").await;
    let created = bench
        .create("Story", Some("tools/code-review"), "add search")
        .await
        .expect("create a model-role Story");
    let (_, workflow_id, implement, _) = goal_created(&created);
    let (turn, input) = opened_without_external(&bench, &implement).await;
    bench
        .finish("c2", &implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "search added" })))
        .await;
    let review = bench
        .rows("SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = 'review'", &workflow_id)
        .await;
    let review = review[0][0].as_str().expect("the review node got a session").to_string();
    let (turn, input) = opened_turn(&bench, "c2", &review).await;

    idle_close(&bench, &implement).await;
    let rolled = bench
        .finish("c2", &review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    assert_eq!(moves(&notes(&rolled)), ["review->implement"]);
    assert_eq!(open_of(&rolled, &implement), None, "nothing to resume and nothing opens anew: {:?}", rolled.effects);
    assert!(
        notes(&rolled)
            .iter()
            .any(|note| matches!(note, Note::ResumeRequired { session_id, .. } if session_id == &implement)),
        "{:?}",
        notes(&rolled)
    );
    assert_eq!(node_row(&bench, &implement).await, [json!("active"), json!("failed"), json!(0)]);
    let error = bench.session(&implement).await["error"].clone();
    assert!(error.as_str().is_some_and(|e| e.contains("external_session_id")), "{error}");
    let workflow = bench.workflow(&workflow_id).await;
    assert_eq!(
        (&workflow["state"], &workflow["fault_kind"]),
        (&json!("failed"), &Value::Null),
        "the failed node shows; no driver is lost"
    );
    assert_eq!(bench.session(&review).await["task_state"], json!("done"));
    assert_eq!(
        inbox(&bench, &implement).await,
        queued(&[rolled_back("cover the empty query")]),
        "the rework waits for the node to be recovered"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_handoff_into_a_done_node_in_a_chat_turn_takes_the_token_and_runs_after_the_chat() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-chatting").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, implement, review) = (&handed.workflow_id, &handed.implement, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let rolled = bench
        .finish("c2", review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    let (turn, input) = turn_of(&rolled, implement).expect("the open implement node starts its rework at once");

    let asked = bench.say(review, "why the empty query?").await;
    let (chat_turn, chat_input) = turn_of(&asked, review).expect("the done reviewer answers the person");
    assert_eq!(trigger_of(&bench, &chat_turn).await, json!("user_message"));
    assert_eq!(bench.session(review).await["schedulable"], json!(1), "a follow-up on a done node takes nothing over");
    assert_eq!(node_row(&bench, review).await, [json!("done"), json!("running"), json!(1)]);

    let next = bench
        .finish("c2", implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "empty query covered" })))
        .await;
    assert_eq!(moves(&notes(&next)), ["implement->review"]);
    assert!(turn_of(&next, review).is_none(), "the chat turn is still running: {:?}", next.effects);
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("running"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));
    let body = handoff("implement", "empty query covered");
    assert_eq!(inbox(&bench, review).await, queued(std::slice::from_ref(&body)));

    let answered = bench.finish("c2", review, &chat_turn, chat_input, "end_turn", None).await;
    let (turn_id, input) = turn_of(&answered, review).expect("the handoff turn follows the chat");
    assert_eq!(trigger_of(&bench, &turn_id).await, json!("instruction"));
    assert_eq!(input.blocks, envelope(&body));
    assert!(inbox(&bench, review).await.is_empty());
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("running"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_handoff_into_a_failed_done_node_takes_the_token_and_fails_the_workflow() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-failed").await;
    let created = bench
        .create("Story", Some("tools/code-review"), "add search")
        .await
        .expect("create a model-role Story");
    let (_, workflow_id, implement, _) = goal_created(&created);
    let (turn, input) = opened_without_external(&bench, &implement).await;
    bench
        .finish("c2", &implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "search added" })))
        .await;
    let review = bench
        .rows("SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = 'review'", &workflow_id)
        .await;
    let review = review[0][0].as_str().expect("the review node got a session").to_string();
    let (turn, input) = opened_turn(&bench, "c2", &review).await;

    idle_close(&bench, &implement).await;
    let asked = bench.say(&implement, "what did you change?").await;
    assert!(asked.effects.is_empty(), "nothing to resume and nothing opens anew: {:?}", asked.effects);
    assert_eq!(node_row(&bench, &implement).await, [json!("done"), json!("failed"), json!(0)]);
    assert_eq!(bench.workflow(&workflow_id).await["state"], json!("running"));

    let rolled = bench
        .finish("c2", &review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    assert_eq!(moves(&notes(&rolled)), ["review->implement"]);
    assert_eq!(open_of(&rolled, &implement), None, "{:?}", rolled.effects);
    assert_eq!(node_row(&bench, &implement).await, [json!("active"), json!("failed"), json!(0)]);
    let workflow = bench.workflow(&workflow_id).await;
    assert_eq!((&workflow["state"], &workflow["fault_kind"]), (&json!("failed"), &Value::Null));
    assert_eq!(
        inbox(&bench, &implement).await,
        [
            ("user_message".to_string(), "human".to_string(), json!({ "text": "what did you change?" })),
            ("instruction".to_string(), "engine".to_string(), rolled_back("cover the empty query")),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_handoff_into_a_node_whose_idle_close_is_in_flight_takes_the_token_and_cold_starts_once_closed() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-closing").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, implement, review) = (&handed.workflow_id, &handed.implement, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let rolled = bench
        .finish("c2", review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    let (turn, input) = turn_of(&rolled, implement).expect("the open implement node starts its rework at once");

    idle_tick(&bench, review).await;
    assert!(bench.session(review).await["close_sent_at"].is_i64(), "the idle close of the review node is in flight");
    let next = bench
        .finish("c2", implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "empty query covered" })))
        .await;
    assert_eq!(moves(&notes(&next)), ["implement->review"]);
    let body = handoff("implement", "empty query covered");
    held_with_the_token(&bench, &next, workflow_id, review, &body).await;
    assert!(bench.session(review).await["close_sent_at"].is_i64(), "the handoff waits for the close in flight");

    let closed = report_closed(&bench, review).await;
    cold_started(&bench, &closed, workflow_id, review, &body).await;
    reopened(&bench, review, &body).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_handoff_into_a_node_held_by_a_version_switch_takes_the_token_and_runs_once_released() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-switching").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, implement, review) = (&handed.workflow_id, &handed.implement, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let rolled = bench
        .finish("c2", review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    let (turn, input) = turn_of(&rolled, implement).expect("the open implement node starts its rework at once");

    let switch_id = begin_switch(&bench).await;
    let next = bench
        .finish("c2", implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "empty query covered" })))
        .await;
    assert_eq!(moves(&notes(&next)), ["implement->review"]);
    let body = handoff("implement", "empty query covered");
    held_with_the_token(&bench, &next, workflow_id, review, &body).await;

    let released = bench
        .apply(
            Actor::Engine,
            Command::Clients(ClientsCommand::SwitchEnded {
                client: "c2".to_string(),
                switch_id,
                ending: SwitchEnding::Done,
                online: true,
            }),
        )
        .await
        .expect("the switch ends and releases the held input");
    let (turn_id, input) = turn_of(&released, review).expect("the released review node starts its handoff turn");
    assert_eq!(trigger_of(&bench, &turn_id).await, json!("instruction"));
    assert_eq!(input.blocks, envelope(&body));
    assert!(inbox(&bench, review).await.is_empty());
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("running"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_an_input_held_by_a_close_that_meets_a_full_seat_queues_the_workflow_until_the_seat_frees() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-closing-seat").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, implement, review) = (&handed.workflow_id, &handed.implement, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let rolled = bench
        .finish("c2", review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    let (turn, input) = turn_of(&rolled, implement).expect("the open implement node starts its rework at once");

    idle_tick(&bench, review).await;
    let chat = seat_taken(&bench).await;
    let next = bench
        .finish("c2", implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "empty query covered" })))
        .await;
    assert_eq!(moves(&notes(&next)), ["implement->review"]);
    let body = handoff("implement", "empty query covered");
    held_with_the_token(&bench, &next, workflow_id, review, &body).await;

    let closed = report_closed(&bench, review).await;
    cold_started(&bench, &closed, workflow_id, review, &body).await;
    let opened = bench.live_opened("c2", review).await;
    queued_with_the_token(&bench, &opened, workflow_id, review, &body).await;

    runs_once_the_seat_frees(&bench, chat, workflow_id, review, &body).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_a_wake_that_meets_a_full_seat_queues_the_workflow_until_the_seat_frees() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-wake-seat").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, review) = (&handed.workflow_id, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let progress = json!({ "state": "progress", "summary": "waiting on the build", "wake_after_s": 30 });
    bench.finish("c2", review, &turn, input, "end_turn", Some(progress)).await;
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("ready"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));

    let (chat, chat_turn, chat_input) = seat_taken(&bench).await;
    let woken = bench.advance_and_tick(30_000).await;
    assert!(turn_of(&woken, review).is_none(), "the seat is taken: {:?}", woken.effects);
    assert!(
        notes(&woken).contains(&Note::Seat(SeatNote::Queued {
            key: CODEX_SEAT.to_string(),
            client: "c2".to_string(),
            session_id: review.clone(),
            position: 1,
        })),
        "{:?}",
        notes(&woken)
    );
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("queued"), json!(1)]);
    let workflow = bench.workflow(workflow_id).await;
    assert_eq!(
        (&workflow["state"], &workflow["fault_kind"]),
        (&json!("queued"), &Value::Null),
        "the workflow shows queued in the same tick"
    );

    let freed = bench.finish("c2", &chat, &chat_turn, chat_input, "end_turn", None).await;
    let (turn_id, _) = turn_of(&freed, review).expect("the freed seat goes to the woken review node");
    assert_eq!(trigger_of(&bench, &turn_id).await, json!("wake"));
    assert_eq!(node_row(&bench, review).await, [json!("active"), json!("running"), json!(1)]);
    assert_eq!(bench.workflow(workflow_id).await["state"], json!("running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn e07_2_llm_an_input_held_by_a_version_switch_that_meets_a_full_seat_queues_the_workflow_until_the_seat_frees() {
    let dir = temp_dir();
    let bench = llm_bench(dir.path(), "dev-e07-2-llm-switching-seat").await;
    let handed = implement_done(&bench).await;
    let (workflow_id, implement, review) = (&handed.workflow_id, &handed.implement, &handed.review);
    let (turn, input) = opened_turn(&bench, "c2", review).await;
    let rolled = bench
        .finish("c2", review, &turn, input, "end_turn", Some(revise("one gap", "cover the empty query")))
        .await;
    let (turn, input) = turn_of(&rolled, implement).expect("the open implement node starts its rework at once");

    let chat = seat_taken(&bench).await;
    let switch_id = begin_switch(&bench).await;
    let next = bench
        .finish("c2", implement, &turn, input, "end_turn", Some(json!({ "state": "done", "summary": "empty query covered" })))
        .await;
    assert_eq!(moves(&notes(&next)), ["implement->review"]);
    let body = handoff("implement", "empty query covered");
    held_with_the_token(&bench, &next, workflow_id, review, &body).await;

    let released = bench
        .apply(
            Actor::Engine,
            Command::Clients(ClientsCommand::SwitchEnded {
                client: "c2".to_string(),
                switch_id,
                ending: SwitchEnding::Done,
                online: true,
            }),
        )
        .await
        .expect("the switch ends and releases the held input");
    queued_with_the_token(&bench, &released, workflow_id, review, &body).await;

    runs_once_the_seat_frees(&bench, chat, workflow_id, review, &body).await;
}
