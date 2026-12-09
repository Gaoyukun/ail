#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use ail_config::{CapacityOverride, Catalog, CfgRecords, HarnessBinding, Official};
use ail_engine::zones::clients::ClientsReply;
use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{
    Dispatch, ModuleDispatch, OrchestrationCommand, OrchestrationReply, ScopeBudget, scope_budget,
};
use ail_engine::zones::sessions::{
    Block, InputBlock, InspectFailure, Inspection, NewSession, Note, OpenedInfo, Owner, SessionsCommand, SessionsEffect,
    SessionsReply, Settings, TurnEnd, TurnInput,
};
use ail_engine::zones::tools::seats::SeatsReply;
use ail_engine::zones::tools::machines::MachineDir;
use ail_engine::zones::tools::{ToolsEffect, ToolsReply};
use ail_engine::zones::worktree::{Settled, WorktreeCommand, WorktreeEffect, WorktreeReply};
use ail_engine::{Actor, Clock, Command, Ctx, Effect, EffectAction, Engine, EngineError, Outcome, Reply};
use ail_store::{HotDb, Store, StoreConfig, StoreError};
use ail_testkit::ManualClock;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

pub const ROUTER: &str = "official/router";
pub const ASSISTANT: &str = "official/assistant";

pub const PLUGIN_YAML: &str = "version: 1
roles:
  - name: checker
    executor: script
    script: {mode: report_file, argv: [check, '{plugin}/scripts/check.txt'], timeout_s: 30}
    permissions: [workspace_read]
workflows:
  - name: check-flow
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: check, role: checker}
goals:
  - name: check
    input_schema:
      type: object
      required: [target]
      properties: {target: {type: string}}
      additionalProperties: false
    nodes:
      - {id: run, workflow: check-flow}
";

const OFFICIAL_YAML: &str = "version: 1
parallel: 4
intents:
  implement: worker
  research: research
  architect: architect
  module-owner: module-owner
idle_close_minutes: 30
quota_rules: ['usage limit reached']
";

const OFFICIAL_PLUGIN_YAML: &str = "version: 1
roles:
  - {name: router, prompt: prompts/router.md, permissions: [workspace_read, goal_manage, workflow_dispatch, workflow_control]}
  - {name: assistant, prompt: prompts/assistant.md, permissions: [workspace_read]}
  - name: worker
    executor: script
    script: {mode: report_file, argv: [work], timeout_s: 30}
    permissions: [workspace_read]
  - name: architect
    executor: script
    script: {mode: report_file, argv: [plan], timeout_s: 30}
    permissions: [workspace_read, workflow_dispatch, module_dispatch]
  - name: module-owner
    executor: script
    script: {mode: report_file, argv: [own], timeout_s: 30}
    permissions: [workspace_read, workflow_dispatch]
workflows:
  - {name: worker, role_class: worker, graph: execute, closing_mode: none, chain: [{node: work, role: worker}]}
  - {name: research, role_class: worker, graph: explore, closing_mode: none, chain: [{node: research, role: worker}]}
  - {name: architect, role_class: architect, graph: execute, closing_mode: none, chain: [{node: architect, role: architect}]}
  - {name: module-owner, role_class: module_owner, graph: execute, closing_mode: none, chain: [{node: module-owner, role: module-owner}]}
  - {name: verify, role_class: worker, graph: execute, closing_mode: none, budget_exempt: true, chain: [{node: verify, role: worker}]}
";

pub fn test_official() -> Official {
    let mut files = Official::embedded().expect("embedded official").files().clone();
    files.insert("official.yaml".to_string(), OFFICIAL_YAML.as_bytes().to_vec());
    files.insert("plugin.yaml".to_string(), OFFICIAL_PLUGIN_YAML.as_bytes().to_vec());
    Official::from_files(files).unwrap_or_else(|errors| panic!("the test official loads: {errors:?}"))
}

pub struct Bench {
    pub store: Store,
    official: Arc<Official>,
    pub clock: Arc<ManualClock>,
    cfg: Mutex<Arc<CfgRecords>>,
    catalog: Mutex<Option<Arc<Catalog>>>,
}

impl Bench {
    pub async fn open(dir: &Path, instance: &str) -> Bench {
        Bench::open_with(dir, instance, &[]).await
    }

    pub async fn open_with(dir: &Path, instance: &str, files: &[(&str, &str)]) -> Bench {
        Bench::open_official(dir, instance, files, test_official()).await
    }

    pub async fn open_official(dir: &Path, instance: &str, files: &[(&str, &str)], official: Official) -> Bench {
        let mut pushed = BTreeMap::from([
            ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
            ("tools/.ail/plugin.yaml".to_string(), PLUGIN_YAML.as_bytes().to_vec()),
            ("tools/.ail/scripts/check.txt".to_string(), b"probe".to_vec()),
        ]);
        pushed.extend(files.iter().map(|(path, text)| (path.to_string(), text.as_bytes().to_vec())));
        let store = Store::open(StoreConfig::new(dir, instance)).expect("open the store");
        store
            .write(HotDb::Desk, |tx| {
                for name in ["c1", "c2"] {
                    tx.execute(
                        "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
                         VALUES (?1, ?2, 0, 'online', 'linux', 'x86_64', 'test', '[]', 0, 0)",
                        params![name, format!("fp-{name}")],
                    )?;
                }
                Ok::<_, StoreError>(())
            })
            .await
            .expect("insert clients");
        let bindings: Vec<HarnessBinding> =
            serde_yaml::from_str("[{scope: tier, key: default, harness: claude}]").expect("binding yaml");
        let bench = Bench {
            store,
            official: Arc::new(official),
            clock: Arc::new(ManualClock::new(1_000)),
            cfg: Mutex::new(Arc::new(CfgRecords {
                bindings,
                ..CfgRecords::default()
            })),
            catalog: Mutex::new(None),
        };
        bench
            .apply(
                Actor::Human,
                Command::Config(ConfigCommand::RegisterMainRepo {
                    client: "c1".to_string(),
                    name: "main".to_string(),
                    remote: None,
                }),
            )
            .await
            .expect("register main on c1");
        let pushed = bench
            .apply(
                Actor::Client("c1".to_string()),
                Command::Config(ConfigCommand::PushConfig {
                    commits: BTreeMap::from([
                        ("main".to_string(), "c0ffee".to_string()),
                        ("tools".to_string(), "beef".to_string()),
                    ]),
                    files: pushed,
                }),
            )
            .await
            .expect("push the configuration");
        assert!(
            matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })),
            "{:?}",
            pushed.reply
        );
        bench
    }

    async fn write_with_online<F>(&self, online: Vec<MachineDir>, op: F) -> Result<Outcome, EngineError>
    where
        F: FnOnce(&mut Ctx<'_>) -> Result<Outcome, EngineError> + Send + 'static,
    {
        let official = self.official.clone();
        let clock = self.clock.clone();
        let cfg = self.cfg.lock().expect("cfg mutex").clone();
        let catalog = self.catalog.lock().expect("catalog mutex").clone();
        let (outcome, catalog) = self
            .store
            .write(HotDb::Desk, move |tx| {
                let mut ctx = Ctx {
                    tx,
                    clock: &*clock,
                    official: &official,
                    cfg: &cfg,
                    catalog,
                    online: &online,
                };
                let outcome = op(&mut ctx)?;
                Ok::<_, EngineError>((outcome, ctx.catalog))
            })
            .await?;
        *self.catalog.lock().expect("catalog mutex") = catalog;
        Ok(outcome)
    }

    async fn write<F>(&self, op: F) -> Result<Outcome, EngineError>
    where
        F: FnOnce(&mut Ctx<'_>) -> Result<Outcome, EngineError> + Send + 'static,
    {
        self.write_with_online(Vec::new(), op).await
    }

    pub async fn apply(&self, actor: Actor, command: Command) -> Result<Outcome, EngineError> {
        self.apply_online(actor, Vec::new(), command).await
    }

    pub async fn apply_online(
        &self,
        actor: Actor,
        online: Vec<MachineDir>,
        command: Command,
    ) -> Result<Outcome, EngineError> {
        self.clock.advance(1);
        self.write_with_online(online, move |ctx| Engine::apply(ctx, actor, command))
            .await
    }

    pub fn set_capacities(&self, items: &[(&str, &str, i64)]) {
        let mut cfg = self.cfg.lock().expect("cfg mutex");
        let capacities = items
            .iter()
            .map(|(resource, client, capacity)| CapacityOverride {
                resource: resource.to_string(),
                client_name: client.to_string(),
                capacity: *capacity,
            })
            .collect();
        *cfg = Arc::new(CfgRecords {
            capacities,
            ..CfgRecords::clone(&cfg)
        });
    }

    pub fn set_bindings(&self, yaml: &str) {
        let bindings: Vec<HarnessBinding> = serde_yaml::from_str(yaml).expect("binding yaml");
        let mut cfg = self.cfg.lock().expect("cfg mutex");
        *cfg = Arc::new(CfgRecords {
            bindings,
            ..CfgRecords::clone(&cfg)
        });
    }

    pub async fn orchestrate(&self, actor: Actor, command: OrchestrationCommand) -> Result<Outcome, EngineError> {
        let dispatches = matches!(
            command,
            OrchestrationCommand::WorkflowDispatch(_) | OrchestrationCommand::ModuleDispatch(_)
        );
        let outcome = self.orchestrate_unapproved(actor, command).await?;
        Ok(match dispatches {
            true => self.approved(outcome).await,
            false => outcome,
        })
    }

    pub async fn orchestrate_unapproved(&self, actor: Actor, command: OrchestrationCommand) -> Result<Outcome, EngineError> {
        self.apply(actor, Command::Orchestration(command)).await
    }

    pub async fn verify(&self, actor: Actor, workflow_id: &str) -> Result<Outcome, EngineError> {
        self.orchestrate_unapproved(
            actor,
            OrchestrationCommand::VerifyWorkflow {
                workflow_id: workflow_id.to_string(),
            },
        )
        .await
    }

    pub async fn approved(&self, outcome: Outcome) -> Outcome {
        let Reply::Orchestration(OrchestrationReply::Dispatched { workflow_id, .. }) = &outcome.reply else {
            return outcome;
        };
        if self.workflow(workflow_id).await["verified"] == json!(1) {
            return outcome;
        }
        let verified = self
            .verify(Actor::Human, workflow_id)
            .await
            .expect("a person approves the dispatched workflow");
        let Reply::Orchestration(OrchestrationReply::Verified {
            state,
            session_id,
            notes: approval,
            ..
        }) = verified.reply
        else {
            panic!("not a verified reply: {:?}", verified.reply);
        };
        let Reply::Orchestration(OrchestrationReply::Dispatched {
            workflow_id,
            budget_exempt,
            scope_budget,
            notes,
            ..
        }) = outcome.reply
        else {
            unreachable!("matched as dispatched above");
        };
        let mut effects = outcome.effects;
        effects.extend(verified.effects);
        let mut appends = outcome.appends;
        appends.extend(verified.appends);
        Outcome {
            reply: Reply::Orchestration(OrchestrationReply::Dispatched {
                workflow_id,
                state,
                session_id,
                budget_exempt,
                scope_budget,
                notes: [notes, approval].concat(),
            }),
            effects,
            appends,
        }
    }

    pub async fn tick(&self) -> Outcome {
        self.write(Engine::tick).await.expect("the tick commits")
    }

    pub async fn recover(&self) -> Outcome {
        self.write(Engine::recover).await.expect("the recovery commits")
    }

    pub async fn next_deadline(&self) -> Option<i64> {
        self.store
            .read(HotDb::Desk, |conn| Engine::next_deadline(conn))
            .await
            .expect("read the next deadline")
    }

    pub async fn advance_and_tick(&self, ms: i64) -> Outcome {
        self.clock.advance(ms);
        self.tick().await
    }

    pub fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    pub async fn read<T, F>(&self, op: F) -> Result<T, EngineError>
    where
        F: FnOnce(&Connection) -> Result<T, EngineError> + Send + 'static,
        T: Send + 'static,
    {
        self.store.write(HotDb::Desk, move |tx| op(tx)).await
    }

    pub async fn execute(&self, sql: &str, arg: &str) -> usize {
        let sql = sql.to_string();
        let arg = arg.to_string();
        self.store
            .write(HotDb::Desk, move |tx| Ok::<_, StoreError>(tx.execute(&sql, params![arg])?))
            .await
            .expect("write desk.db")
    }

    pub async fn create_goal(&self, inputs: Value) -> Result<Outcome, EngineError> {
        self.apply(
            Actor::Human,
            Command::Orchestration(OrchestrationCommand::CreateGoal {
                kind: "Playbook".to_string(),
                project: "app".to_string(),
                title: "check".to_string(),
                request: None,
                template: Some("tools/check".to_string()),
                inputs: Some(inputs),
                idempotency_key: None,
            }),
        )
        .await
    }

    pub async fn create(&self, kind: &str, template: Option<&str>, title: &str) -> Result<Outcome, EngineError> {
        self.apply(
            Actor::Human,
            Command::Orchestration(OrchestrationCommand::CreateGoal {
                kind: kind.to_string(),
                project: "app".to_string(),
                title: title.to_string(),
                request: None,
                template: template.map(str::to_string),
                inputs: None,
                idempotency_key: None,
            }),
        )
        .await
    }

    pub async fn rows(&self, sql: &str, arg: &str) -> Vec<Vec<Value>> {
        self.objects(sql, arg)
            .await
            .into_iter()
            .map(|row| row.into_iter().map(|(_, value)| value).collect())
            .collect()
    }

    pub async fn objects(&self, sql: &str, arg: &str) -> Vec<Vec<(String, Value)>> {
        let sql = sql.to_string();
        let arg = arg.to_string();
        self.store
            .write(HotDb::Desk, move |tx| {
                let mut statement = tx.prepare(&sql)?;
                let names: Vec<String> = statement.column_names().into_iter().map(str::to_string).collect();
                let rows = statement
                    .query_map(params![arg], |row| {
                        names
                            .iter()
                            .enumerate()
                            .map(|(i, name)| {
                                Ok((
                                    name.clone(),
                                    match row.get_ref(i)? {
                                        ValueRef::Null => Value::Null,
                                        ValueRef::Integer(v) => json!(v),
                                        ValueRef::Real(v) => json!(v),
                                        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                                        ValueRef::Blob(b) => json!(b.len()),
                                    },
                                ))
                            })
                            .collect::<rusqlite::Result<Vec<(String, Value)>>>()
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok::<_, StoreError>(rows)
            })
            .await
            .expect("query desk.db")
    }

    pub async fn count(&self, table: &str) -> i64 {
        let rows = self.rows(&format!("SELECT COUNT(*) FROM {table} WHERE ?1 = ?1"), "").await;
        rows[0][0].as_i64().expect("a count")
    }

    pub async fn backlog(&self, session_id: &str, entries: &[(&str, &str, Value)]) {
        let session_id = session_id.to_string();
        let entries: Vec<(String, String, String)> = entries
            .iter()
            .map(|(kind, origin, body)| (kind.to_string(), origin.to_string(), body.to_string()))
            .collect();
        self.store
            .write(HotDb::Desk, move |tx| {
                for (kind, origin, body) in &entries {
                    tx.execute(
                        "INSERT INTO session_inbox (session_id, kind, origin_kind, body, created_at) VALUES (?1, ?2, ?3, ?4, 0)",
                        params![session_id, kind, origin, body],
                    )?;
                }
                Ok::<_, StoreError>(())
            })
            .await
            .expect("queue entries the way other producers will");
    }

    async fn record(&self, sql: &str, id: &str) -> Value {
        let mut rows = self.objects(sql, id).await;
        assert_eq!(rows.len(), 1, "one row for {id}: {sql}");
        Value::Object(rows.remove(0).into_iter().collect::<Map<String, Value>>())
    }

    async fn records(&self, sql: &str, id: &str) -> Vec<Value> {
        self.objects(sql, id)
            .await
            .into_iter()
            .map(|row| Value::Object(row.into_iter().collect::<Map<String, Value>>()))
            .collect()
    }

    pub async fn goal(&self, id: &str) -> Value {
        self.record("SELECT * FROM goals WHERE id = ?1", id).await
    }

    pub async fn workflow(&self, id: &str) -> Value {
        self.record("SELECT * FROM workflows WHERE id = ?1", id).await
    }

    pub async fn session(&self, id: &str) -> Value {
        self.record("SELECT * FROM sessions WHERE id = ?1", id).await
    }

    pub async fn workflows_of(&self, goal_id: &str) -> Vec<Value> {
        self.records("SELECT * FROM workflows WHERE goal_id = ?1 ORDER BY created_at, id", goal_id)
            .await
    }

    pub async fn sessions_of(&self, workflow_id: &str) -> Vec<Value> {
        self.records("SELECT * FROM sessions WHERE workflow_id = ?1 ORDER BY created_at, id", workflow_id)
            .await
    }

    pub async fn events_of(&self, goal_id: &str) -> Vec<Value> {
        self.records("SELECT * FROM events WHERE goal_id = ?1 ORDER BY id", goal_id).await
    }

    pub async fn journal_of(&self, goal_id: &str) -> Vec<String> {
        self.rows("SELECT kind FROM journal WHERE goal_id = ?1 ORDER BY id", goal_id)
            .await
            .into_iter()
            .map(|row| row[0].as_str().expect("a journal kind").to_string())
            .collect()
    }

    pub async fn router(&self) -> String {
        let outcome = self
            .apply(
                Actor::Engine,
                Command::Sessions(SessionsCommand::Create(NewSession {
                    owner: Owner::Server,
                    role: ROUTER.to_string(),
                    permissions: ["goal_manage", "workflow_dispatch", "workflow_control"].map(str::to_string).to_vec(),
                    harness: "claude".to_string(),
                    settings: Settings::default(),
                    client: "c1".to_string(),
                    project: None,
                    cwd: None,
                    machines: None,
                })),
            )
            .await
            .expect("open the Router session");
        let Reply::Sessions(SessionsReply::Applied { session_id, .. }) = outcome.reply else {
            panic!("not a session reply: {:?}", outcome.reply);
        };
        session_id
    }

    pub async fn terminate(&self, workflow_id: &str) {
        let changed = self
            .execute(
                "UPDATE workflows SET state = 'terminated', finished_at = 1 WHERE id = ?1",
                workflow_id,
            )
            .await;
        assert_eq!(changed, 1, "terminate {workflow_id}");
    }

    pub async fn terminate_goal(&self, goal_id: &str) {
        let changed = self
            .execute(
                "UPDATE goals SET explicitly_terminated = 1, state = 'terminated', finished_at = 1 WHERE id = ?1",
                goal_id,
            )
            .await;
        assert_eq!(changed, 1, "terminate goal {goal_id}");
    }

    pub async fn dispatch(&self, by: &str, request: Dispatch) -> Result<Outcome, EngineError> {
        self.orchestrate(Actor::Session(by.to_string()), OrchestrationCommand::WorkflowDispatch(request))
            .await
    }

    pub async fn dispatch_module(&self, by: &str, request: ModuleDispatch) -> Result<Outcome, EngineError> {
        self.orchestrate(Actor::Session(by.to_string()), OrchestrationCommand::ModuleDispatch(request))
            .await
    }

    pub async fn budget(&self, goal_id: &str, module: Option<&str>) -> ScopeBudget {
        let (goal_id, module) = (goal_id.to_string(), module.map(str::to_string));
        self.read(move |conn| scope_budget(conn, &goal_id, module.as_deref()))
            .await
            .expect("read the scope budget")
    }

    pub async fn drive(&self, daemon: &Daemon, outcome: &Outcome) -> Vec<Outcome> {
        let mut queue: VecDeque<Effect> = outcome.effects.iter().cloned().collect();
        let mut answered = Vec::new();
        while let Some(effect) = queue.pop_front() {
            if let Some(reply) = daemon.answer(self, effect).await {
                queue.extend(reply.effects.iter().cloned());
                answered.push(reply);
            }
        }
        answered
    }

    pub async fn seed(&self, sql: String) {
        self.store
            .write(HotDb::Desk, move |tx| {
                tx.execute_batch(&sql)?;
                Ok::<_, StoreError>(())
            })
            .await
            .expect("write rows the way other producers will");
    }

    pub async fn chat_node(&self, name: &str) -> (String, String) {
        self.node(name, "worker", &["workspace_read"]).await
    }

    pub async fn node(&self, name: &str, role_class: &str, permissions: &[&str]) -> (String, String) {
        self.node_as(name, role_class, permissions, ASSISTANT).await
    }

    pub async fn node_as(&self, name: &str, role_class: &str, permissions: &[&str], role: &str) -> (String, String) {
        let goal = format!("g_{name}");
        let workflow = format!("w_{name}");
        self.seed(format!(
            "INSERT INTO goals (id, kind, title, state, playbook_template, playbook_inputs, created_at) \
             VALUES ('{goal}', 'Playbook', '{name}', 'running', 'tools/check', '{{}}', 0); \
             INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, budget_exempt, \
             title, request, state, created_at) \
             VALUES ('{workflow}', '{goal}', 'app', '{role_class}', 'execute', 'chat', 'tools/check-flow', 'none', 0, '{name}', '{{}}', \
             'running', 0);"
        ))
        .await;
        let created = self
            .apply(
                Actor::Engine,
                Command::Sessions(SessionsCommand::Create(NewSession {
                    owner: Owner::Workflow {
                        workflow_id: workflow.clone(),
                        node_id: "check".to_string(),
                    },
                    role: role.to_string(),
                    permissions: permissions.iter().map(|p| p.to_string()).collect(),
                    harness: "claude".to_string(),
                    settings: Settings::default(),
                    client: "c2".to_string(),
                    project: None,
                    cwd: None,
                    machines: None,
                })),
            )
            .await
            .expect("open a workflow node on an LLM harness");
        let SessionsEffect::Open { session_id, .. } = only_effect(&created, "c2") else {
            panic!("creating a session opens it: {:?}", created.effects);
        };
        let session_id = session_id.clone();
        self.seed(format!(
            "UPDATE sessions SET status = 'ready', process_alive = 1, cwd = '/projects/app' WHERE id = '{session_id}'"
        ))
        .await;
        (workflow, session_id)
    }

    pub async fn epic(&self) {
        self.seed(
            "INSERT INTO goals (id, kind, title, state, created_at) VALUES ('g_epic', 'Epic', 'billing', 'running', 0); \
             INSERT INTO budget_scopes (id, goal_id, module_name, explore_limit, execute_limit) \
             VALUES ('g_epic/', 'g_epic', '', 20, 20), ('g_epic/m1', 'g_epic', 'm1', 20, 20); \
             INSERT INTO workflows (id, goal_id, project, parent_workflow_id, role_class, module_name, graph, intent, template, \
             closing_mode, budget_exempt, budget_scope_id, title, request, state, created_at) VALUES \
             ('w_arch', 'g_epic', 'app', NULL, 'architect', NULL, 'execute', 'architect', 'official/architect', 'none', 0, NULL, \
              'billing', 'plan billing', 'running', 0), \
             ('w_mo', 'g_epic', 'app', 'w_arch', 'module_owner', 'm1', 'execute', 'module-owner', 'official/module-owner', 'none', 0, \
              'g_epic/', 'm1', 'own m1', 'running', 1), \
             ('w_probe', 'g_epic', 'app', 'w_mo', 'worker', NULL, 'explore', 'research', 'official/research', 'none', 0, \
              'g_epic/m1', 'probe m1', 'probe m1', 'running', 2);"
                .to_string(),
        )
        .await;
    }

    pub async fn live_session(&self, owner: Owner, client: &str) -> String {
        self.live_role_session(owner, ASSISTANT, client).await
    }

    pub async fn live_role_session(&self, owner: Owner, role: &str, client: &str) -> String {
        let actor = if owner == Owner::User { Actor::Human } else { Actor::Engine };
        let created = self
            .apply(
                actor,
                Command::Sessions(SessionsCommand::Create(NewSession {
                    owner,
                    role: role.to_string(),
                    permissions: vec!["workspace_read".to_string()],
                    harness: "claude".to_string(),
                    settings: Settings::default(),
                    client: client.to_string(),
                    project: None,
                    cwd: None,
                    machines: None,
                })),
            )
            .await
            .expect("create an LLM session");
        let SessionsEffect::Open { session_id, .. } = only_effect(&created, client) else {
            panic!("creating a session opens it: {:?}", created.effects);
        };
        let session_id = session_id.clone();
        let opened = self.live_opened(client, &session_id).await;
        assert!(opened.effects.is_empty(), "nothing is queued yet: {:?}", opened.effects);
        session_id
    }

    pub async fn live_opened(&self, client: &str, session_id: &str) -> Outcome {
        self.apply(
            Actor::Client(client.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.to_string(),
                opened: OpenedInfo {
                    external_session_id: "ext-live".to_string(),
                    cwd: "/projects/app".to_string(),
                    interactive: true,
                    boot_duration_ms: 2,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the client reports the session open")
    }

    pub async fn say(&self, session_id: &str, text: &str) -> Outcome {
        self.apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Message {
                session_id: session_id.to_string(),
                text: text.to_string(),
            }),
        )
        .await
        .expect("the message is taken")
    }

    pub async fn control(&self, command: SessionsCommand) -> Result<Outcome, EngineError> {
        self.apply(Actor::Human, Command::Sessions(command)).await
    }

    pub async fn finish(
        &self,
        client: &str,
        session_id: &str,
        turn_id: &str,
        input: TurnInput,
        stop: &str,
        report: Option<Value>,
    ) -> Outcome {
        self.apply(
            Actor::Client(client.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                inspected: None,
                end: TurnEnd {
                    stop_reason: stop.to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "sure".to_string(),
                        content: json!({ "text": "sure" }),
                    }],
                    raw: "sure".to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report,
                    duration_ms: 5,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn end is applied")
    }
}

pub type Inspected = Option<Result<Inspection, InspectFailure>>;

#[derive(Default)]
pub struct Daemon {
    reports: Mutex<BTreeMap<String, VecDeque<Value>>>,
    inspections: Mutex<BTreeMap<String, VecDeque<Inspected>>>,
    worktree: Mutex<BTreeMap<String, VecDeque<Settled>>>,
}

pub fn clean_at(head: &str) -> Inspected {
    Some(Ok(Inspection {
        head: head.to_string(),
        clean: true,
        changed_paths: Vec::new(),
    }))
}

impl Daemon {
    pub fn new() -> Daemon {
        Daemon::default()
    }

    pub fn inspection(&self, node: &str, inspected: Inspected) -> &Daemon {
        self.inspections
            .lock()
            .expect("daemon script mutex")
            .entry(node.to_string())
            .or_default()
            .push_back(inspected);
        self
    }

    pub fn worktree_answer(&self, op: &str, settled: Settled) -> &Daemon {
        self.worktree
            .lock()
            .expect("daemon script mutex")
            .entry(op.to_string())
            .or_default()
            .push_back(settled);
        self
    }

    fn next_worktree(&self, op: &str, default: Settled) -> Settled {
        self.worktree
            .lock()
            .expect("daemon script mutex")
            .get_mut(op)
            .and_then(VecDeque::pop_front)
            .unwrap_or(default)
    }

    fn next_inspection(&self, node: &str) -> Inspected {
        self.inspections
            .lock()
            .expect("daemon script mutex")
            .get_mut(node)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| clean_at("c0ffee"))
    }

    pub fn report(&self, node: &str, report: Value) -> &Daemon {
        self.reports
            .lock()
            .expect("daemon script mutex")
            .entry(node.to_string())
            .or_default()
            .push_back(report);
        self
    }

    fn next_report(&self, node: &str) -> Option<Value> {
        self.reports
            .lock()
            .expect("daemon script mutex")
            .get_mut(node)
            .and_then(VecDeque::pop_front)
    }

    async fn answer(&self, bench: &Bench, effect: Effect) -> Option<Outcome> {
        let client = Actor::Client(effect.client.clone());
        let command = match effect.action {
            EffectAction::Sessions(SessionsEffect::Open {
                session_id, project, cwd, ..
            }) => {
                Command::Sessions(SessionsCommand::Opened {
                    session_id,
                    opened: OpenedInfo {
                        external_session_id: String::new(),
                        cwd: cwd.unwrap_or_else(|| format!("/projects/{}", project.as_deref().unwrap_or("none"))),
                        interactive: false,
                        boot_duration_ms: 3,
                        configs: Vec::new(),
                        process_alive: false,
                    },
                })
            }
            EffectAction::Sessions(SessionsEffect::Turn {
                session_id,
                turn_id,
                input,
                inspect,
            }) => {
                let node = bench
                    .rows("SELECT node_id FROM sessions WHERE id = ?1", &session_id)
                    .await
                    .remove(0)
                    .remove(0);
                let node = node.as_str().expect("a workflow session has a node");
                let report = self.next_report(node)?;
                let inspected = match inspect {
                    Some(_) => self.next_inspection(node),
                    None => None,
                };
                Command::Sessions(SessionsCommand::TurnEnded {
                    session_id,
                    turn_id,
                    input,
                    end: script_end(report),
                    inspected,
                })
            }
            EffectAction::Tools(ToolsEffect::Jobs(_)) => return None,
            EffectAction::Sessions(SessionsEffect::Close { session_id }) => Command::Sessions(SessionsCommand::Closed {
                session_id,
                killed_pids: Vec::new(),
            }),
            EffectAction::Worktree(effect) => {
                let (worktree_id, settled) = match effect {
                    WorktreeEffect::Add {
                        worktree_id,
                        project,
                        name,
                        base,
                    } => (
                        worktree_id,
                        self.next_worktree(
                            "add",
                            Settled::Added {
                                path: format!("/projects/.worktrees/{name}/{project}"),
                                branch: format!("ail/{name}"),
                                base,
                            },
                        ),
                    ),
                    WorktreeEffect::Inspect { worktree_id, .. } => (
                        worktree_id,
                        Settled::Inspected {
                            head: "c0ffee".to_string(),
                            clean: true,
                            changed_paths: Vec::new(),
                        },
                    ),
                    WorktreeEffect::Land { worktree_id, .. } => (
                        worktree_id,
                        self.next_worktree(
                            "land",
                            Settled::Landed {
                                commit: "1a2b3c".to_string(),
                            },
                        ),
                    ),
                    WorktreeEffect::Discard { worktree_id, .. } => (worktree_id, Settled::Dropped),
                };
                Command::Worktree(WorktreeCommand::Settle { worktree_id, settled })
            }
            other => panic!("the daemon double has no answer for {other:?}"),
        };
        Some(
            bench
                .apply(client, command)
                .await
                .unwrap_or_else(|err| panic!("the daemon double's answer is applied: {err}")),
        )
    }
}

pub fn flips(notes: &[Note]) -> Vec<(String, String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::SessionState { field, from, to, trigger, .. } if field == "schedulable" => {
                Some((from.clone(), to.clone(), trigger.clone()))
            }
            _ => None,
        })
        .collect()
}

pub fn flip(from: bool, to: bool, trigger: &str) -> Vec<(String, String, String)> {
    vec![(from.to_string(), to.to_string(), trigger.to_string())]
}

pub fn tick_notes(outcome: &Outcome) -> Vec<Note> {
    let Reply::Tick { notes, .. } = &outcome.reply else {
        panic!("not a tick reply: {:?}", outcome.reply);
    };
    notes.clone()
}

pub fn ops(pairs: &[(&str, usize)]) -> Vec<(String, usize)> {
    pairs.iter().map(|(op, count)| (op.to_string(), *count)).collect()
}

pub fn input_block(kind: &str, origin_kind: &str, summary: &str, content: Value) -> InputBlock {
    InputBlock {
        kind: kind.to_string(),
        origin_kind: origin_kind.to_string(),
        summary: summary.to_string(),
        content,
    }
}

pub fn notes(outcome: &Outcome) -> Vec<Note> {
    match &outcome.reply {
        Reply::Sessions(
            SessionsReply::Applied { notes, .. } | SessionsReply::Called { notes, .. } | SessionsReply::Recovered { notes },
        )
        | Reply::Tick { notes, .. } => notes.clone(),
        Reply::Orchestration(
            OrchestrationReply::GoalCreated { notes, .. }
            | OrchestrationReply::Dispatched { notes, .. }
            | OrchestrationReply::BudgetRaised { notes, .. }
            | OrchestrationReply::Sent { notes, .. }
            | OrchestrationReply::Verified { notes, .. }
            | OrchestrationReply::Terminated { notes, .. }
            | OrchestrationReply::EventQueued { notes, .. }
            | OrchestrationReply::RouterRebuilt { notes, .. }
            | OrchestrationReply::ShortcutStarted { notes, .. }
            | OrchestrationReply::Settled { notes },
        )
        | Reply::Tools(ToolsReply::Seats(SeatsReply::Admitted { notes }))
        | Reply::Clients(ClientsReply::Released { notes, .. })
        | Reply::Worktree(WorktreeReply::Settled { notes }) => notes.clone(),
        other => panic!("no notes in {other:?}"),
    }
}

pub fn all_notes(outcomes: &[Outcome]) -> Vec<Note> {
    outcomes.iter().flat_map(notes).collect()
}

pub fn goal_created(outcome: &Outcome) -> (String, String, String, Vec<Note>) {
    let Reply::Orchestration(OrchestrationReply::GoalCreated {
        goal_id,
        workflow_ids,
        session_ids,
        notes,
    }) = &outcome.reply
    else {
        panic!("not a created goal: {:?}", outcome.reply);
    };
    assert_eq!((workflow_ids.len(), session_ids.len()), (1, 1), "one node, one workflow, one session");
    (goal_id.clone(), workflow_ids[0].clone(), session_ids[0].clone(), notes.clone())
}

pub fn dispatched(outcome: &Outcome) -> (String, String, Option<String>) {
    let Reply::Orchestration(OrchestrationReply::Dispatched {
        workflow_id,
        state,
        session_id,
        ..
    }) = &outcome.reply
    else {
        panic!("not a dispatch: {:?}", outcome.reply);
    };
    (workflow_id.clone(), state.clone(), session_id.clone())
}

pub fn work(template: &str, title: &str) -> Dispatch {
    Dispatch {
        project: "app".to_string(),
        template: template.to_string(),
        title: title.to_string(),
        request: format!("{title}, please"),
        goal_id: None,
        task_id: None,
        depends_on: Vec::new(),
        basis: Vec::new(),
        target_paths: Vec::new(),
        replaces: None,
        idempotency_key: None,
    }
}

pub fn module(name: &str) -> ModuleDispatch {
    ModuleDispatch {
        project: "app".to_string(),
        module_name: name.to_string(),
        title: format!("own {name}"),
        request: format!("build the {name} module"),
        template: None,
        task_id: None,
        depends_on: Vec::new(),
        basis: Vec::new(),
        replaces: None,
        adopt_children: None,
        idempotency_key: None,
    }
}

pub fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

pub fn receipt(outcome: &Outcome) -> (String, String, Option<String>, bool, ScopeBudget) {
    let Reply::Orchestration(OrchestrationReply::Dispatched {
        workflow_id,
        state,
        session_id,
        budget_exempt,
        scope_budget,
        ..
    }) = &outcome.reply
    else {
        panic!("not a dispatch: {:?}", outcome.reply);
    };
    let budget = scope_budget.clone().unwrap_or_else(|| panic!("the receipt of {workflow_id} carries the scope budget"));
    (workflow_id.clone(), state.clone(), session_id.clone(), *budget_exempt, budget)
}

pub fn applied(outcome: &Outcome) -> (Option<String>, Vec<Note>) {
    let Reply::Sessions(SessionsReply::Applied { turn_id, notes, .. }) = &outcome.reply else {
        panic!("not a sessions reply: {:?}", outcome.reply);
    };
    (turn_id.clone(), notes.clone())
}

pub fn only_effect<'a>(outcome: &'a Outcome, on: &str) -> &'a SessionsEffect {
    let [Effect {
        client,
        action: EffectAction::Sessions(effect),
        ..
    }] = outcome.effects.as_slice()
    else {
        panic!("expected one sessions effect: {:?}", outcome.effects);
    };
    assert_eq!(client, on, "the effect goes to the session's client");
    effect
}

pub fn turn_effect<'a>(outcome: &'a Outcome, on: &str) -> (&'a str, &'a TurnInput) {
    let SessionsEffect::Turn { turn_id, input, .. } = only_effect(outcome, on) else {
        panic!("expected a turn effect: {:?}", outcome.effects);
    };
    (turn_id, input)
}

pub fn transitions(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowTransition { from, to, trigger, .. } => Some(format!("workflow {from}->{to} by {trigger}")),
            Note::GoalTransition { from, to, trigger, .. } => Some(format!("goal {from}->{to} by {trigger}")),
            _ => None,
        })
        .collect()
}

pub fn inbox_ops(notes: &[Note]) -> Vec<(String, usize)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::Inbox { op, count, .. } => Some((op.clone(), *count)),
            _ => None,
        })
        .collect()
}

pub async fn opened(bench: &Bench, session_id: &str) -> (String, Value) {
    let outcome = bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.to_string(),
                opened: OpenedInfo {
                    external_session_id: String::new(),
                    cwd: "/projects/app".to_string(),
                    interactive: false,
                    boot_duration_ms: 3,
                    configs: Vec::new(),
                    process_alive: false,
                },
            }),
        )
        .await
        .expect("the project client reports the session open");
    let (turn_id, _) = applied(&outcome);
    let (effect_turn, input) = turn_effect(&outcome, "c2");
    let TurnInput {
        blocks,
        script: Some(script),
        inject: None,
        handoff: false,
    } = input
    else {
        panic!("opening a script node starts its first turn with script input: {input:?}");
    };
    assert!(blocks.is_empty(), "the first script turn has no inbox blocks: {blocks:?}");
    let turn_id = turn_id.expect("the reply names the first turn");
    assert_eq!(effect_turn, turn_id);
    (turn_id, script.clone())
}

pub fn script_end(report: Value) -> TurnEnd {
    TurnEnd {
        stop_reason: "end_turn".to_string(),
        blocks: vec![Block {
            kind: "assistant_message".to_string(),
            summary: "checked".to_string(),
            content: json!({ "text": "checked src" }),
        }],
        raw: "checked src\n".to_string(),
        usage: None,
        context: None,
        tool_spans: Vec::new(),
        report: Some(report),
        duration_ms: 7,
        ttft_ms: None,
        process_alive: false,
        injection: None,
    }
}

pub async fn end_turn(bench: &Bench, session_id: &str, turn_id: &str, input: TurnInput, report: Value) -> Outcome {
    bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                end: script_end(report),
                inspected: None,
            }),
        )
        .await
        .expect("the turn end is applied")
}

pub fn script_input(script: Value) -> TurnInput {
    TurnInput {
        blocks: Vec::new(),
        script: Some(script),
        inject: None,
        handoff: false,
    }
}
