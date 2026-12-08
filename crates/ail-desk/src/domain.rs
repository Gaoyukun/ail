use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex as StdMutex};

use ail_config::{
    CONFIG_INVALID, CapacityOverride, Catalog, CfgRecords, ConfigError, Executor, HARNESS_BINDINGS,
    HarnessBinding, MAIN_LOCK_VIOLATION, Official, PERMISSION_FORBIDDEN, PLUGIN_ENVELOPES,
    PluginEnvelope, RESOURCE_CAPACITY, TERMINAL_PTY, TERMINAL_PTY_CAPACITY, UNKNOWN_CLIENT,
    UNKNOWN_HARNESS, UNKNOWN_PROJECT, UNKNOWN_ROLE, UNKNOWN_TEMPLATE,
};
use ail_engine::{
    AUTHZ_DENIED, Actor, Clock, Command, Ctx, Effect, Engine, EngineError, INVALID_ARGUMENT,
    Outcome, Reply, describe_snapshot,
};
use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{
    EVENT_TOO_LARGE, EXPLORATION_NOT_CLEARED, GOAL_TERMINATED, IDEMPOTENCY_CONFLICT, INVALID_EXPLORE_BASIS,
    INVALID_PLAYBOOK_INPUT, RESERVED_EVENT_KIND, SCOPE_WORKFLOW_BUDGET_EXCEEDED, WORKFLOW_ALREADY_DONE,
};
use ail_engine::zones::sessions::{
    CLOSE_FAILED, CONFIG_PENDING, HANDBACK_NO_DRIVER, NON_INTERACTIVE_SESSION, NOT_FOUND, NOT_IMPLEMENTED,
    PLAYBOOK_TOPOLOGY_FROZEN, SESSION_CLOSED, TASK_STATE_CONFLICT, TURN_ALREADY_ACTIVE,
};
use ail_engine::zones::telemetry::TtlCleanup;
use ail_engine::zones::tools::ToolsCommand;
use ail_engine::zones::tools::jobs::JOB_ENDED;
use ail_engine::zones::tools::seats::SeatsCommand;
use ail_proto::fam::tool::ResourceRule;
use ail_proto::{Checkout, ConfigPush, ErrBody, Msg, Placement, ProtoError};
use ail_store::{HotDb, LogBatch, Store, StoreError};
use ail_telemetry::{Telemetry, TelemetryError};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, Notify};

use crate::api::PAGE_LIMIT_EXCEEDED;
use crate::error::DeskError;
use crate::hub::{CLIENT_OFFLINE, Hub, Refusal, Roster};
use crate::projection::{self, Entry};
use crate::push::{ChangeKind, PushPort};
use crate::zones;

pub(crate) const CONFIG_MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const CFG_ITEMS_MAX: usize = 1000;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum CheckoutState {
    Pending { client: String, effect_id: String },
    Ok { client: String },
    Failed { client: String, code: String, message: String },
}

#[derive(Clone)]
struct State {
    catalog: Option<Arc<Catalog>>,
    cfg: Arc<CfgRecords>,
}

#[derive(Clone, Copy)]
enum CfgTable {
    Bindings,
    Capacities,
    Envelopes,
}

impl CfgTable {
    fn name(self) -> &'static str {
        match self {
            Self::Bindings => HARNESS_BINDINGS,
            Self::Capacities => RESOURCE_CAPACITY,
            Self::Envelopes => PLUGIN_ENVELOPES,
        }
    }

    fn len(self, records: &CfgRecords) -> usize {
        match self {
            Self::Bindings => records.bindings.len(),
            Self::Capacities => records.capacities.len(),
            Self::Envelopes => records.envelopes.len(),
        }
    }

    fn index(self, records: &CfgRecords) -> BTreeMap<String, Value> {
        match self {
            Self::Bindings => records.bindings.iter().map(|b| (b.label(), json!(b))).collect(),
            Self::Capacities => records.capacities.iter().map(|c| (c.label(), json!(c))).collect(),
            Self::Envelopes => records.envelopes.iter().map(|e| (e.label(), json!(e))).collect(),
        }
    }
}

pub(crate) struct Domain {
    instance: String,
    store: Store,
    telemetry: Telemetry,
    push: PushPort,
    official: Arc<Official>,
    clock: Arc<dyn Clock>,
    lane: Mutex<()>,
    committed: Notify,
    state: StdMutex<State>,
    checkouts: StdMutex<BTreeMap<String, CheckoutState>>,
    roster: Arc<Roster>,
}

fn store_refusal(err: StoreError) -> Refusal {
    Refusal::new(500, err.code(), err.to_string())
}

pub(crate) fn engine_refusal(err: EngineError) -> Refusal {
    let status = match err.code.as_str() {
        INVALID_ARGUMENT | PAGE_LIMIT_EXCEEDED => 400,
        AUTHZ_DENIED | PERMISSION_FORBIDDEN => 403,
        NOT_FOUND => 404,
        MAIN_LOCK_VIOLATION | NON_INTERACTIVE_SESSION | TURN_ALREADY_ACTIVE | SESSION_CLOSED | CLOSE_FAILED
        | HANDBACK_NO_DRIVER | GOAL_TERMINATED | IDEMPOTENCY_CONFLICT | TASK_STATE_CONFLICT | WORKFLOW_ALREADY_DONE
        | PLAYBOOK_TOPOLOGY_FROZEN | EXPLORATION_NOT_CLEARED | SCOPE_WORKFLOW_BUDGET_EXCEEDED | CONFIG_PENDING | JOB_ENDED => 409,
        UNKNOWN_CLIENT | CLIENT_OFFLINE | CONFIG_INVALID | UNKNOWN_HARNESS | UNKNOWN_PROJECT | UNKNOWN_ROLE
        | UNKNOWN_TEMPLATE | INVALID_PLAYBOOK_INPUT | RESERVED_EVENT_KIND | EVENT_TOO_LARGE | INVALID_EXPLORE_BASIS => 422,
        NOT_IMPLEMENTED => 501,
        _ => 500,
    };
    Refusal {
        status,
        body: ErrBody {
            code: err.code,
            message: err.message,
            details: err.details,
        },
    }
}

fn telemetry_refusal(err: TelemetryError) -> EngineError {
    match err {
        TelemetryError::Store(err) => EngineError::from(err),
        other => EngineError::new(other.code(), other.to_string()),
    }
}

fn invalid(errors: &[ConfigError], message: String) -> ErrBody {
    ErrBody {
        code: CONFIG_INVALID.to_string(),
        message,
        details: Some(json!({ "errors": errors })),
    }
}

fn errors_text(errors: &[ConfigError]) -> String {
    serde_json::to_string(errors).expect("configuration errors encode as JSON")
}

fn load_cfg(conn: &ail_store::ReadConn<'_>) -> Result<CfgRecords, StoreError> {
    let mut bindings = Vec::new();
    let mut statement = conn.prepare(
        "SELECT scope, key, harness, model, thinking, client_name FROM harness_bindings ORDER BY scope, key",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;
    for row in rows {
        let (scope, key, harness, model, thinking, client_name) = row?;
        let scope = ail_config::BindingScope::parse(&scope).ok_or_else(|| StoreError::Io {
            context: format!("harness_bindings row {scope}:{key}"),
            message: format!("unknown scope {scope:?}"),
        })?;
        bindings.push(HarnessBinding {
            scope,
            key,
            harness,
            model,
            thinking,
            client_name,
        });
    }
    let mut statement = conn.prepare(
        "SELECT resource, client_name, capacity FROM resource_capacity ORDER BY resource, client_name",
    )?;
    let capacities = statement
        .query_map([], |row| {
            Ok(CapacityOverride {
                resource: row.get(0)?,
                client_name: row.get(1)?,
                capacity: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut statement = conn.prepare("SELECT project, permissions FROM plugin_envelopes ORDER BY project")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut envelopes = Vec::new();
    for row in rows {
        let (project, permissions) = row?;
        let permissions = serde_json::from_str(&permissions).map_err(|e| StoreError::Io {
            context: format!("plugin_envelopes row {project}"),
            message: format!("permissions is not a JSON list of names: {e}"),
        })?;
        envelopes.push(PluginEnvelope { project, permissions });
    }
    Ok(CfgRecords {
        bindings,
        capacities,
        envelopes,
    })
}

impl Domain {
    pub(crate) async fn open(
        instance: String,
        store: Store,
        telemetry: Telemetry,
        push: PushPort,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Domain>, DeskError> {
        let official = Official::embedded().map_err(|errors| {
            DeskError::io("load the embedded official preset", errors_text(&errors))
        })?;
        let cfg = store.read(HotDb::Cfg, |conn| load_cfg(conn)).await?;
        Ok(Arc::new(Domain {
            instance,
            store,
            telemetry,
            push,
            official: Arc::new(official),
            clock,
            lane: Mutex::new(()),
            committed: Notify::new(),
            state: StdMutex::new(State {
                catalog: None,
                cfg: Arc::new(cfg),
            }),
            checkouts: StdMutex::new(BTreeMap::new()),
            roster: Arc::new(Roster::default()),
        }))
    }

    pub(crate) fn roster(&self) -> &Arc<Roster> {
        &self.roster
    }

    fn state(&self) -> State {
        self.state.lock().expect("domain state mutex poisoned").clone()
    }

    fn install(&self, catalog: Option<Arc<Catalog>>, cfg: Arc<CfgRecords>) {
        *self.state.lock().expect("domain state mutex poisoned") = State { catalog, cfg };
    }

    async fn execute<F>(&self, cfg: Arc<CfgRecords>, entry: Entry, op: F) -> Result<Outcome, EngineError>
    where
        F: FnOnce(&mut Ctx<'_>) -> Result<Outcome, EngineError> + Send + 'static,
    {
        let official = self.official.clone();
        let clock = self.clock.clone();
        let catalog = self.state().catalog;
        let online = self.roster.online();
        let (outcome, catalog, projected) = self
            .store
            .write(HotDb::Desk, move |tx| {
                let mark = projection::journal_mark(tx)?;
                let mut ctx = Ctx {
                    tx,
                    clock: &*clock,
                    official: &official,
                    cfg: &cfg,
                    catalog,
                    online: &online,
                };
                let outcome = op(&mut ctx)?;
                let catalog = ctx.catalog;
                let projected = projection::project(tx, catalog.as_deref(), mark, &entry, &outcome)?;
                Ok::<_, EngineError>((outcome, catalog, projected))
            })
            .await?;
        let cfg = self.state().cfg;
        self.install(catalog, cfg);
        self.committed.notify_one();
        for (kind, id) in projected.changed {
            self.push.changed(kind, id);
        }
        for signal in projected.signals {
            self.push.interaction(signal);
        }
        Ok(outcome)
    }

    pub(crate) fn catalog(&self) -> Option<Arc<Catalog>> {
        self.state().catalog
    }

    pub(crate) fn official(&self) -> &Official {
        &self.official
    }

    async fn run(&self, actor: Actor, command: Command, cfg: Arc<CfgRecords>) -> Result<Outcome, EngineError> {
        let entry = Entry::of(&actor, &command);
        self.execute(cfg, entry, move |ctx| Engine::apply(ctx, actor, command)).await
    }

    pub(crate) async fn apply(&self, actor: Actor, command: Command) -> Result<Outcome, EngineError> {
        let _lane = self.lane.lock().await;
        let cfg = self.state().cfg;
        self.run(actor, command, cfg).await
    }

    pub(crate) async fn committed(&self) {
        self.committed.notified().await;
    }

    pub(crate) async fn next_deadline(&self) -> Result<Option<i64>, EngineError> {
        self.store.read(HotDb::Desk, |conn| Engine::next_deadline(conn)).await
    }

    pub(crate) async fn tick(self: &Arc<Self>, hub: &Arc<Hub>) -> Result<Vec<TtlCleanup>, EngineError> {
        let _lane = self.lane.lock().await;
        let cfg = self.state().cfg;
        let outcome = self.execute(cfg, Entry::engine(), Engine::tick).await?;
        if let Reply::Tick { cleaned, .. } = &outcome.reply {
            for TtlCleanup { table, rows } in cleaned.iter().filter(|batch| batch.rows > 0) {
                tracing::info!(
                    event = "store.ttl_cleanup",
                    instance = %self.instance,
                    table,
                    rows,
                );
            }
        }
        match self.finish(hub, outcome).await? {
            Reply::Tick { notes, cleaned } => {
                zones::announce(hub, &notes);
                Ok(cleaned)
            }
            other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
        }
    }

    pub(crate) async fn apply_and_dispatch(
        self: &Arc<Self>,
        hub: &Arc<Hub>,
        actor: Actor,
        command: Command,
    ) -> Result<Reply, EngineError> {
        let _lane = self.lane.lock().await;
        let cfg = self.state().cfg;
        let outcome = self.run(actor, command, cfg).await?;
        self.finish(hub, outcome).await
    }

    async fn finish(self: &Arc<Self>, hub: &Arc<Hub>, outcome: Outcome) -> Result<Reply, EngineError> {
        self.dispatch(hub, outcome.effects);
        for batch in outcome.appends {
            self.append(batch).await?;
        }
        Ok(outcome.reply)
    }

    pub(crate) fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    async fn append(&self, batch: LogBatch) -> Result<(), EngineError> {
        let kind = batch.kind();
        let appended = match batch {
            LogBatch::Telemetry(batch) => self
                .telemetry
                .record(batch.spans, batch.points)
                .await
                .map_err(telemetry_refusal),
            transcripts => self.store.append(kind, transcripts).await.map_err(EngineError::from),
        };
        if let Err(err) = &appended {
            tracing::error!(
                event = "store.append_failed",
                instance = %self.instance,
                log_kind = kind.name(),
                code = %err.code,
                detail = %err.message,
            );
        }
        appended
    }

    pub(crate) async fn recover(self: &Arc<Self>, hub: &Arc<Hub>) -> Result<(), DeskError> {
        let _lane = self.lane.lock().await;
        let cfg = self.state().cfg;
        let outcome = self
            .run(Actor::Engine, Command::Config(ConfigCommand::Recover), cfg)
            .await
            .map_err(|e| DeskError::io("recover the configuration", e))?;
        if let Reply::Config(ConfigReply::Recovered { commit, errors, .. }) = &outcome.reply
            && !errors.is_empty()
        {
            tracing::error!(
                event = "config.rejected",
                instance = %self.instance,
                commit = commit.as_deref(),
                errors = %errors_text(errors),
                stage = "startup",
            );
        }
        self.dispatch(hub, outcome.effects);
        let cfg = self.state().cfg;
        let outcome = self
            .execute(cfg, Entry::engine(), Engine::recover)
            .await
            .map_err(|e| DeskError::io("recover the sessions and the effects in flight", e))?;
        let reply = self
            .finish(hub, outcome)
            .await
            .map_err(|e| DeskError::io("recover the sessions and the effects in flight", e))?;
        zones::announce_reply(hub, &reply);
        Ok(())
    }

    fn report(&self, reply: &Reply) {
        match reply {
            Reply::Config(ConfigReply::ConfigAccepted {
                snapshot_id,
                commit,
                commits,
                files,
                unchanged: false,
                moved,
            }) => {
                tracing::info!(
                    event = "config.accepted",
                    instance = %self.instance,
                    snapshot_id,
                    commit = commit.as_deref(),
                    commits = %json!(commits),
                    files,
                );
                for change in moved {
                    tracing::info!(
                        event = "project.moved",
                        instance = %self.instance,
                        project = %change.project,
                        from_client = %change.from_client,
                        to_client = %change.to_client,
                    );
                }
            }
            Reply::Config(ConfigReply::ConfigRejected {
                snapshot_id,
                commit,
                errors,
                busy,
                ..
            }) => {
                tracing::error!(
                    event = "config.rejected",
                    instance = %self.instance,
                    snapshot_id,
                    commit = commit.as_deref(),
                    errors = %errors_text(errors),
                );
                for change in busy {
                    tracing::warn!(
                        event = "project.busy_rejected",
                        instance = %self.instance,
                        project = %change.project,
                        op = "move",
                        from_client = %change.from_client,
                        to_client = %change.to_client,
                    );
                }
            }
            _ => {}
        }
    }

    pub(crate) async fn push(self: &Arc<Self>, hub: &Arc<Hub>, client: &str, push: ConfigPush) -> Result<(), ErrBody> {
        let files = push.decode_files().map_err(|e| e.body())?;
        let total: usize = files.values().map(Vec::len).sum();
        if total > CONFIG_MAX_BYTES {
            return Err(ErrBody::new(
                INVALID_ARGUMENT,
                format!("the configuration is {total} bytes; the limit is {CONFIG_MAX_BYTES}"),
            ));
        }
        let _lane = self.lane.lock().await;
        let cfg = self.state().cfg;
        let command = Command::Config(ConfigCommand::PushConfig {
            commits: push.commits,
            files,
        });
        let outcome = match self.run(Actor::Client(client.to_string()), command, cfg).await {
            Ok(outcome) => outcome,
            Err(err) => {
                tracing::warn!(
                    event = "config.push_refused",
                    instance = %self.instance,
                    client,
                    code = %err.code,
                    detail = %err.message,
                );
                return Err(ErrBody::new(&err.code, err.message));
            }
        };
        self.report(&outcome.reply);
        hub.push().changed(ChangeKind::Config, None);
        self.dispatch(hub, outcome.effects);
        match outcome.reply {
            Reply::Config(ConfigReply::ConfigRejected { errors, .. }) => Err(invalid(
                &errors,
                format!("the configuration has {} error(s); the previous configuration stays in effect", errors.len()),
            )),
            _ => Ok(()),
        }
    }

    pub(crate) async fn register(
        self: &Arc<Self>,
        hub: &Arc<Hub>,
        client: String,
        name: String,
        remote: Option<String>,
    ) -> Result<Value, Refusal> {
        let _lane = self.lane.lock().await;
        let cfg = self.state().cfg;
        let previous: Option<String> = self
            .store
            .read(HotDb::Desk, |conn| {
                conn.query_row("SELECT name FROM clients WHERE is_main = 1", [], |row| row.get(0))
                    .optional()
                    .map_err(StoreError::from)
            })
            .await
            .map_err(store_refusal)?;
        let registered = client.clone();
        let outcome = self
            .run(Actor::Human, Command::Config(ConfigCommand::RegisterMainRepo { client, name, remote }), cfg)
            .await
            .map_err(engine_refusal)?;
        hub.push().changed(ChangeKind::Config, None);
        if let Some(previous) = previous.filter(|previous| *previous != registered) {
            hub.push().changed(ChangeKind::Clients, Some(previous));
        }
        hub.push().changed(ChangeKind::Clients, Some(registered));
        self.dispatch(hub, outcome.effects);
        match outcome.reply {
            Reply::Config(ConfigReply::MainRepo { client, name, remote }) => Ok(json!({ "client": client, "name": name, "remote": remote })),
            other => Err(Refusal::new(500, "IO", format!("unexpected engine reply {other:?}"))),
        }
    }

    pub(crate) async fn put_bindings(self: &Arc<Self>, hub: &Arc<Hub>, items: Vec<HarnessBinding>) -> Result<Value, Refusal> {
        self.change_cfg(hub, CfgTable::Bindings, |records| records.bindings = items).await?;
        Ok(json!({ "items": self.state().cfg.bindings }))
    }

    pub(crate) async fn put_capacities(
        self: &Arc<Self>,
        hub: &Arc<Hub>,
        items: Vec<CapacityOverride>,
    ) -> Result<Value, Refusal> {
        self.change_cfg(hub, CfgTable::Capacities, |records| records.capacities = items).await?;
        Ok(json!({ "items": self.state().cfg.capacities }))
    }

    pub(crate) async fn put_envelopes(
        self: &Arc<Self>,
        hub: &Arc<Hub>,
        items: Vec<PluginEnvelope>,
    ) -> Result<Value, Refusal> {
        self.change_cfg(hub, CfgTable::Envelopes, |records| records.envelopes = items).await?;
        Ok(json!({ "items": self.state().cfg.envelopes }))
    }

    async fn change_cfg(
        self: &Arc<Self>,
        hub: &Arc<Hub>,
        kind: CfgTable,
        replace: impl FnOnce(&mut CfgRecords),
    ) -> Result<(), Refusal> {
        let table = kind.name();
        let _lane = self.lane.lock().await;
        let old = self.state().cfg;
        let mut records = (*old).clone();
        replace(&mut records);
        let count = kind.len(&records);
        if count > CFG_ITEMS_MAX {
            return Err(Refusal::new(
                400,
                INVALID_ARGUMENT,
                format!("{table} takes at most {CFG_ITEMS_MAX} items, not {count}"),
            ));
        }
        let new = Arc::new(records);
        let checked = self
            .run(Actor::Human, Command::Config(ConfigCommand::CheckCfg), new.clone())
            .await
            .map_err(engine_refusal)?;
        if let Reply::Config(ConfigReply::CfgChecked { errors }) = &checked.reply
            && !errors.is_empty()
        {
            for error in errors {
                tracing::warn!(
                    event = "cfg.rejected",
                    instance = %self.instance,
                    table,
                    key = %error.key,
                    code = %error.code,
                    detail = %error.message,
                );
            }
            let body = invalid(errors, format!("the {table} change has {} error(s); cfg.db is unchanged", errors.len()));
            return Err(Refusal { status: 422, body });
        }
        let now = self.clock.now_ms();
        let rows = new.clone();
        self.store
            .write(HotDb::Cfg, move |tx| {
                match kind {
                    CfgTable::Bindings => {
                        tx.execute("DELETE FROM harness_bindings", [])?;
                        for b in &rows.bindings {
                            tx.execute(
                                "INSERT INTO harness_bindings (scope, key, harness, model, thinking, client_name, updated_at) \
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                                params![b.scope.name(), b.key, b.harness, b.model, b.thinking, b.client_name, now],
                            )?;
                        }
                    }
                    CfgTable::Capacities => {
                        tx.execute("DELETE FROM resource_capacity", [])?;
                        for c in &rows.capacities {
                            tx.execute(
                                "INSERT INTO resource_capacity (resource, client_name, capacity, updated_at) VALUES (?1, ?2, ?3, ?4)",
                                params![c.resource, c.client_name, c.capacity, now],
                            )?;
                        }
                    }
                    CfgTable::Envelopes => {
                        tx.execute("DELETE FROM plugin_envelopes", [])?;
                        for e in &rows.envelopes {
                            tx.execute(
                                "INSERT INTO plugin_envelopes (project, permissions, updated_at) VALUES (?1, ?2, ?3)",
                                params![e.project, json!(e.permissions).to_string(), now],
                            )?;
                        }
                    }
                }
                Ok::<_, StoreError>(())
            })
            .await
            .map_err(store_refusal)?;
        let catalog = self.state().catalog;
        self.install(catalog, new.clone());
        for key in changed_keys(kind, &old, &new) {
            tracing::info!(
                event = "cfg.changed",
                instance = %self.instance,
                table,
                key = %key,
                actor = "human",
            );
        }
        let outcome = self
            .run(Actor::Human, Command::Config(ConfigCommand::Recheck), new.clone())
            .await
            .map_err(engine_refusal)?;
        self.report(&outcome.reply);
        hub.push().changed(ChangeKind::Config, None);
        self.dispatch(hub, outcome.effects);
        let admitted = self
            .run(Actor::Engine, Command::Tools(ToolsCommand::Seats(SeatsCommand::Admit)), new)
            .await
            .map_err(engine_refusal)?;
        let reply = self.finish(hub, admitted).await.map_err(engine_refusal)?;
        zones::announce_reply(hub, &reply);
        Ok(())
    }

    fn dispatch(&self, hub: &Arc<Hub>, effects: Vec<Effect>) {
        for effect in effects {
            zones::run_effect(hub, effect);
        }
    }

    pub(crate) fn checkout(self: &Arc<Self>, hub: &Arc<Hub>, client: String, body: Checkout) {
        let msg = match Msg::new("project", "checkout", &body) {
            Ok(msg) => msg,
            Err(err) => {
                self.checkout_done(&body.project, &client, Err(err));
                return;
            }
        };
        self.checkouts.lock().expect("checkout mutex poisoned").insert(
            body.project.clone(),
            CheckoutState::Pending {
                client: client.clone(),
                effect_id: body.effect_id,
            },
        );
        let project = body.project;
        let domain = self.clone();
        let hub_task = hub.clone();
        hub.spawn(async move {
            let result = tokio::select! {
                _ = hub_task.stopped() => return,
                result = hub_task.request(&client, msg) => result,
            };
            domain.checkout_done(&project, &client, result);
        });
    }

    fn checkout_done(&self, project: &str, client: &str, result: Result<Msg, ProtoError>) {
        let state = match result {
            Ok(_) => CheckoutState::Ok {
                client: client.to_string(),
            },
            Err(err) => {
                tracing::warn!(
                    event = "project.checkout_failed",
                    instance = %self.instance,
                    project,
                    client,
                    code = %err.code,
                    detail = %err.message,
                );
                CheckoutState::Failed {
                    client: client.to_string(),
                    code: err.code,
                    message: err.message,
                }
            }
        };
        self.checkouts
            .lock()
            .expect("checkout mutex poisoned")
            .insert(project.to_string(), state);
        self.push.changed(ChangeKind::Config, None);
    }

    pub(crate) async fn welcome(&self, client: &str) -> Result<(Map<String, Value>, Map<String, Value>), StoreError> {
        let state = self.state();
        let name = client.to_string();
        let accepted = state.catalog.is_some();
        let projects = self
            .store
            .read(HotDb::Desk, move |conn| {
                let mut statement = conn.prepare(
                    "SELECT name, kind, remote, default_branch FROM projects WHERE client = ?1 AND archived = 0 ORDER BY name",
                )?;
                let rows = statement.query_map(params![name], |row| {
                    Ok(Placement {
                        name: row.get(0)?,
                        kind: row.get(1)?,
                        remote: row.get(2)?,
                        branch: accepted.then_some(row.get(3)?),
                    })
                })?;
                rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
            })
            .await?;
        let mut config = Map::new();
        config.insert("projects".to_string(), json!(projects));
        let capacity = match state.catalog {
            None => Map::new(),
            Some(catalog) => catalog
                .capacities(client)
                .into_iter()
                .map(|(resource, capacity)| (resource, json!(capacity)))
                .collect(),
        };
        Ok((capacity, config))
    }

    pub(crate) fn pty_capacity(&self, client: &str) -> u64 {
        match self.state().catalog {
            Some(catalog) => catalog
                .capacity(TERMINAL_PTY, client)
                .expect("the catalog always knows the terminal capacity"),
            None => u64::from(TERMINAL_PTY_CAPACITY),
        }
    }

    pub(crate) fn resource_rules(&self, client: &str) -> Vec<ResourceRule> {
        let Some(catalog) = self.state().catalog else {
            return Vec::new();
        };
        catalog
            .plugin_resources()
            .map(|resource| {
                let key = resource.key();
                ResourceRule {
                    capacity: catalog
                        .capacity(&key, client)
                        .expect("the catalog knows the capacity of each plugin resource it lists"),
                    key,
                    matches: resource.matches.clone(),
                }
            })
            .collect()
    }

    pub(crate) fn catalog_summary(&self) -> Option<Value> {
        let catalog = self.state().catalog?;
        let roles: Vec<Value> = catalog
            .roles()
            .map(|role| {
                let reference = role.reference();
                let executor = match role.executor {
                    Executor::Llm { .. } => "llm",
                    Executor::Script { .. } => "script",
                    Executor::Http { .. } => "http",
                };
                let mut item = json!({
                    "ref": reference.to_string(),
                    "permissions": role.permissions,
                    "executor": executor,
                    "tier": role.tier(),
                });
                match catalog.resolve_binding(catalog.main_project(), &reference) {
                    Ok(binding) => item["binding"] = json!(binding),
                    Err(err) => {
                        item["binding"] = Value::Null;
                        item["unbound"] = json!(err.code);
                    }
                }
                item
            })
            .collect();
        let goals: Vec<Value> = catalog
            .goals()
            .map(|goal| {
                let nodes: Vec<Value> = goal
                    .nodes
                    .iter()
                    .map(|node| json!({ "id": node.id, "workflow": node.workflow.to_string(), "depends_on": node.depends_on }))
                    .collect();
                json!({ "ref": goal.reference().to_string(), "input_schema": goal.input_schema, "nodes": nodes })
            })
            .collect();
        let workflows: Vec<Value> = catalog
            .workflows()
            .map(|workflow| {
                let chain: Vec<Value> = workflow
                    .chain
                    .iter()
                    .map(|step| {
                        json!({
                            "node": step.node,
                            "role": step.role.to_string(),
                            "rollback_to": step.rollback_to,
                            "max_rounds": step.max_rounds,
                        })
                    })
                    .collect();
                json!({
                    "ref": workflow.reference().to_string(),
                    "role_class": workflow.role_class,
                    "graph": workflow.graph,
                    "closing_mode": workflow.closing_mode,
                    "budget_exempt": workflow.budget_exempt,
                    "chain": chain,
                })
            })
            .collect();
        let harnesses: Vec<Value> = catalog
            .harnesses()
            .map(|harness| json!({ "name": harness.name, "default_mode": harness.default_mode, "capacity": harness.capacity }))
            .collect();
        Some(json!({
            "main_project": catalog.main_project(),
            "main_client": catalog.main_client(),
            "commits": catalog.commits(),
            "roles": roles,
            "workflows": workflows,
            "goals": goals,
            "intents": catalog
                .intents()
                .into_iter()
                .map(|(name, target)| (name.to_string(), json!(target.to_string())))
                .collect::<Map<String, Value>>(),
            "harnesses": harnesses,
            "ui": catalog.ui_plugins().into_iter().map(|ui| ui.plugin.clone()).collect::<Vec<String>>(),
        }))
    }

    pub(crate) fn cfg(&self) -> Arc<CfgRecords> {
        self.state().cfg
    }

    pub(crate) async fn main_repo(&self) -> Result<Value, Refusal> {
        self.store
            .read(HotDb::Desk, |conn| {
                let main = conn
                    .query_row(
                        "SELECT name, client, remote FROM projects WHERE kind = 'main'",
                        [],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?)),
                    )
                    .optional()?;
                let active = conn
                    .query_row(
                        "SELECT id, received_at, content FROM config_snapshots WHERE status = 'active'",
                        [],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
                    )
                    .optional()?;
                let rejected = conn
                    .query_row(
                        "SELECT id, received_at, content, errors FROM config_snapshots WHERE status = 'rejected' \
                         AND received_at >= COALESCE((SELECT received_at FROM config_snapshots WHERE status = 'active'), 0) \
                         ORDER BY received_at DESC, id DESC LIMIT 1",
                        [],
                        |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, i64>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, String>(3)?,
                            ))
                        },
                    )
                    .optional()?;
                Ok::<_, StoreError>((main, active, rejected))
            })
            .await
            .map_err(store_refusal)
            .and_then(|(main, active, rejected)| {
                let snapshot = match active {
                    None => Value::Null,
                    Some((id, received_at, content)) => {
                        let info = describe_snapshot(id, &content).map_err(engine_refusal)?;
                        json!({ "id": id, "received_at": received_at, "commits": info.commits, "files": info.files })
                    }
                };
                let rejected = match rejected {
                    None => Value::Null,
                    Some((id, received_at, content, errors)) => {
                        let info = describe_snapshot(id, &content).map_err(engine_refusal)?;
                        let errors: Value = serde_json::from_str(&errors).map_err(|e| {
                            Refusal::new(500, "IO", format!("config_snapshots row {id} has errors that are not JSON: {e}"))
                        })?;
                        json!({ "id": id, "received_at": received_at, "commits": info.commits, "errors": errors })
                    }
                };
                let (name, client, remote) = match main {
                    Some((name, client, remote)) => (json!(name), json!(client), json!(remote)),
                    None => (Value::Null, Value::Null, Value::Null),
                };
                Ok(json!({
                    "name": name,
                    "client": client,
                    "remote": remote,
                    "snapshot": snapshot,
                    "rejected": rejected,
                }))
            })
    }

    pub(crate) async fn projects(&self) -> Result<Value, Refusal> {
        let rows = self
            .store
            .read(HotDb::Desk, |conn| {
                let mut statement = conn.prepare(
                    "SELECT name, kind, client, remote, default_branch, meta, archived, main_locked FROM projects ORDER BY name",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, i64>(7)?,
                    ))
                })?;
                rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
            })
            .await
            .map_err(store_refusal)?;
        let checkouts = self.checkouts.lock().expect("checkout mutex poisoned").clone();
        let items: Vec<Value> = rows
            .into_iter()
            .map(|(name, kind, client, remote, branch, meta, archived, main_locked)| {
                json!({
                    "name": name,
                    "kind": kind,
                    "client": client,
                    "remote": remote,
                    "branch": branch,
                    "meta": meta,
                    "archived": archived == 1,
                    "main_locked": main_locked == 1,
                    "checkout": checkouts.get(&name),
                })
            })
            .collect();
        Ok(json!({ "items": items }))
    }
}

fn changed_keys(kind: CfgTable, old: &CfgRecords, new: &CfgRecords) -> Vec<String> {
    let before = kind.index(old);
    let after = kind.index(new);
    let keys: BTreeSet<&String> = before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
        .collect();
    keys.into_iter().cloned().collect()
}
