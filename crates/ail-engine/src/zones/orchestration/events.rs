use ail_config::{TemplateRef, UNKNOWN_ROLE};
use ail_store::{LogBatch, ReadConn};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{EPIC, OrchestrationReply, PLAYBOOK, TERMINAL, dispatch, escalation};
use crate::command::{Actor, Effect, Outcome, Reply};
use crate::engine::{Ctx, Ticked};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{
    self, InputBlock, NewSession, Note, Owner, SessionRow, Settings, load_session, occupy, open_session, opening_of,
    rebuild_router, start_batch, summary_of,
};

pub const RESERVED_EVENT_KIND: &str = "RESERVED_EVENT_KIND";
pub const EVENT_TOO_LARGE: &str = "EVENT_TOO_LARGE";
pub const ORCHESTRATOR_CLOSED: &str = "ORCHESTRATOR_CLOSED";
pub const EVENT_MAX_BYTES: usize = 8 * 1024;
const RESERVED_KINDS: [&str; 2] = ["user_request", "handoff"];
const RESERVED_PREFIX: &str = "workflow.";
const USER_REQUEST: &str = "user_request";
const HUMAN: &str = "human";
const EVENT_BATCH: &str = "event_batch";
const DEBOUNCE_MS: i64 = 2_000;
const MAX_WAIT_MS: i64 = 5_000;
const BATCH_EVENTS: usize = 20;
const BATCH_BYTES: i64 = 32 * 1024;
const ECHO_CHARS: usize = 64;
const FENCE: &str = "```";
const ESCAPED_FENCE: &str = "\\`\\`\\`";
const ROUTER_OWNER: &str = "official";
const ROUTER_ROLE: &str = "router";
const DUE_QUEUES: &str = "SELECT s.id AS session_id, \
     CASE WHEN SUM(e.source = 'user') > 0 THEN MIN(e.created_at) \
          ELSE MIN(MAX(e.created_at) + ?1, MIN(e.created_at) + ?2) END AS due \
     FROM events e JOIN sessions s \
       ON (e.target_workflow_id IS NULL AND s.owner = 'server') \
       OR (s.workflow_id = e.target_workflow_id AND s.owner = 'workflow' AND s.task_state = 'active' \
           AND s.permissions LIKE '%\"workflow_dispatch\"%') \
     WHERE e.state = 'pending' AND s.status = 'ready' AND s.schedulable = 1 \
       AND s.close_sent_at IS NULL \
     GROUP BY s.id";

pub(super) struct Incoming<'a> {
    pub(super) target: Option<String>,
    pub(super) source: &'a str,
    pub(super) origin_kind: &'a str,
    pub(super) source_ref: &'a str,
    pub(super) kind: &'a str,
    pub(super) summary: &'a str,
    pub(super) payload: Option<&'a Value>,
    pub(super) dedup_key: Option<&'a str>,
    pub(super) goal_id: Option<&'a str>,
    pub(super) workflow_id: Option<&'a str>,
}

struct Scope {
    target: Option<String>,
    origin_kind: String,
    goal_id: Option<String>,
    workflow_id: Option<String>,
    playbook: bool,
}

struct Pending {
    id: i64,
    source: String,
    origin_kind: String,
    source_ref: String,
    kind: String,
    summary: String,
    payload: Option<String>,
    bytes: i64,
    goal_id: Option<String>,
    workflow_id: Option<String>,
    created_at: i64,
}

pub fn event_bytes(summary: &str, payload: Option<&Value>) -> usize {
    summary.len() + payload.map_or(0, |payload| payload.to_string().len())
}

fn clip(text: &str) -> String {
    text.chars().take(ECHO_CHARS).collect()
}

fn within_limit(summary: &str, payload: Option<&Value>) -> Result<(), EngineError> {
    let bytes = event_bytes(summary, payload);
    if bytes > EVENT_MAX_BYTES {
        return Err(EngineError::new(
            EVENT_TOO_LARGE,
            format!("the summary and payload take {bytes} bytes, over the {EVENT_MAX_BYTES}-byte limit; put the content in a file and send its path"),
        )
        .with_details(json!({ "bytes": bytes, "max_bytes": EVENT_MAX_BYTES })));
    }
    Ok(())
}

fn check(kind: &str, summary: &str, payload: Option<&Value>) -> Result<(), EngineError> {
    if kind.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the event kind is empty"));
    }
    if RESERVED_KINDS.contains(&kind) || kind.starts_with(RESERVED_PREFIX) {
        return Err(EngineError::new(
            RESERVED_EVENT_KIND,
            format!("kind {:?} is reserved for the engine", clip(kind)),
        ));
    }
    if summary.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the event summary is empty"));
    }
    if payload.is_some_and(|payload| !payload.is_object()) {
        return Err(EngineError::new(INVALID_ARGUMENT, "the event payload is not a JSON object"));
    }
    within_limit(summary, payload)
}

fn ingested(event_id: i64, event: &Incoming<'_>, dedup_hit: bool) -> Note {
    Note::EventIngested {
        event_id,
        source: event.source.to_string(),
        origin_kind: event.origin_kind.to_string(),
        kind: event.kind.to_string(),
        dedup_hit,
        target: event.target.clone(),
    }
}

pub(super) fn insert(ctx: &Ctx<'_>, notes: &mut Vec<Note>, event: &Incoming<'_>) -> Result<(i64, bool), EngineError> {
    if let Some(key) = event.dedup_key {
        let found: Option<i64> = ctx
            .tx
            .query_row(
                "SELECT id FROM events WHERE COALESCE(target_workflow_id, '') = COALESCE(?1, '') AND dedup_key = ?2",
                params![event.target, key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = found {
            notes.push(ingested(id, event, true));
            return Ok((id, true));
        }
    }
    let closed = match &event.target {
        Some(workflow_id) => {
            let state: String = ctx.tx.query_row(
                "SELECT state FROM workflows WHERE id = ?1",
                params![workflow_id],
                |row| row.get(0),
            )?;
            TERMINAL.contains(&state.as_str())
        }
        None => false,
    };
    let now = ctx.clock.now_ms();
    let bytes = i64::try_from(event_bytes(event.summary, event.payload)).expect("an event within the limit fits in i64");
    ctx.tx.execute(
        "INSERT INTO events (target_workflow_id, source, origin_kind, source_ref, kind, summary, payload, bytes, dedup_key, \
         goal_id, workflow_id, state, drop_reason, created_at, resolved_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            event.target,
            event.source,
            event.origin_kind,
            event.source_ref,
            event.kind,
            event.summary,
            event.payload.map(Value::to_string),
            bytes,
            event.dedup_key,
            event.goal_id,
            event.workflow_id,
            if closed { "dropped" } else { "pending" },
            closed.then_some(ORCHESTRATOR_CLOSED),
            now,
            closed.then_some(now),
        ],
    )?;
    let id = ctx.tx.last_insert_rowid();
    notes.push(ingested(id, event, false));
    if closed {
        notes.push(Note::EventDropped {
            event_ids: vec![id],
            reason: ORCHESTRATOR_CLOSED.to_string(),
            target: event.target.clone(),
        });
    }
    Ok((id, false))
}

fn scope_of(ctx: &Ctx<'_>, session_id: &str) -> Result<Scope, EngineError> {
    let (owner, workflow_id, parent): (String, Option<String>, Option<String>) = ctx
        .tx
        .query_row(
            "SELECT owner, workflow_id, parent_session_id FROM sessions WHERE id = ?1",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no session {session_id}")))?;
    match (owner.as_str(), workflow_id, parent) {
        ("workflow", Some(workflow_id), _) => {
            let (goal_id, kind, role_class, target): (String, String, String, Option<String>) = ctx.tx.query_row(
                "SELECT w.goal_id, g.kind, w.role_class, w.parent_workflow_id FROM workflows w JOIN goals g ON g.id = w.goal_id \
                 WHERE w.id = ?1",
                params![workflow_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            Ok(Scope {
                target,
                origin_kind: role_class,
                goal_id: Some(goal_id),
                workflow_id: Some(workflow_id),
                playbook: kind == PLAYBOOK,
            })
        }
        ("session", _, Some(parent)) => scope_of(ctx, &parent),
        ("user", _, _) => Ok(Scope {
            target: None,
            origin_kind: "worker".to_string(),
            goal_id: None,
            workflow_id: None,
            playbook: false,
        }),
        (owner, _, _) => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {session_id} belongs to a {owner}, which emits no events"),
        )),
    }
}

fn anchor_goal(ctx: &Ctx<'_>, session_id: &str, scope: &Scope, named: Option<&str>) -> Result<Option<String>, EngineError> {
    match (&scope.goal_id, named) {
        (Some(own), Some(named)) if own != named => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {session_id} works in goal {own}, not {:?}", clip(named)),
        )),
        (Some(own), _) => Ok(Some(own.clone())),
        (None, Some(named)) => {
            let known: Option<i64> = ctx
                .tx
                .query_row("SELECT 1 FROM goals WHERE id = ?1", params![named], |row| row.get(0))
                .optional()?;
            match known {
                Some(_) => Ok(Some(named.to_string())),
                None => Err(EngineError::new(NOT_FOUND, format!("no goal {:?}", clip(named)))),
            }
        }
        (None, None) => Ok(None),
    }
}

pub(super) fn emit(
    ctx: &Ctx<'_>,
    actor: &Actor,
    kind: &str,
    summary: &str,
    payload: Option<&Value>,
    goal_id: Option<&str>,
    dedup_key: Option<&str>,
) -> Result<Outcome, EngineError> {
    check(kind, summary, payload)?;
    let mut notes = Vec::new();
    let (event_id, dedup_hit) = match actor {
        Actor::Plugin(plugin) => {
            if plugin.trim().is_empty() {
                return Err(EngineError::new(INVALID_ARGUMENT, "the plugin name is empty"));
            }
            if goal_id.is_some() {
                return Err(EngineError::new(INVALID_ARGUMENT, "plugin events go to the Router and name no goal"));
            }
            let event = Incoming {
                target: None,
                source: "plugin",
                origin_kind: "plugin",
                source_ref: plugin,
                kind,
                summary,
                payload,
                dedup_key,
                goal_id: None,
                workflow_id: None,
            };
            insert(ctx, &mut notes, &event)?
        }
        Actor::Session(session_id) => {
            let scope = scope_of(ctx, session_id)?;
            if scope.playbook {
                return Err(EngineError::new(
                    INVALID_ARGUMENT,
                    format!("session {session_id} works in a Playbook, which has no orchestrator to take events"),
                ));
            }
            let goal = anchor_goal(ctx, session_id, &scope, goal_id)?;
            let event = Incoming {
                target: scope.target.clone(),
                source: "session",
                origin_kind: &scope.origin_kind,
                source_ref: session_id,
                kind,
                summary,
                payload,
                dedup_key,
                goal_id: goal.as_deref(),
                workflow_id: scope.workflow_id.as_deref(),
            };
            insert(ctx, &mut notes, &event)?
        }
        other => {
            return Err(EngineError::new(
                AUTHZ_DENIED,
                format!("{other:?} cannot emit events; sessions and plugins do"),
            ));
        }
    };
    Ok(Outcome::reply(Reply::Orchestration(OrchestrationReply::EventQueued {
        event_id,
        dedup_hit,
        notes,
    })))
}

fn router_session(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>) -> Result<String, EngineError> {
    let existing: Option<String> = ctx
        .tx
        .query_row("SELECT id FROM sessions WHERE owner = 'server'", [], |row| row.get(0))
        .optional()?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let catalog = dispatch::catalog(ctx)?;
    let role_ref = TemplateRef::new(ROUTER_OWNER, ROUTER_ROLE);
    let role = catalog
        .role(&role_ref)
        .ok_or_else(|| EngineError::new(UNKNOWN_ROLE, format!("no role {role_ref} to run the Router")))?;
    let project = catalog.main_project().to_string();
    let binding = catalog
        .resolve_binding(&project, &role_ref)
        .map_err(|err| EngineError::new(&err.code, err.message))?;
    let client = dispatch::project_session_client(ctx, &project, &role_ref, binding.client_name)?;
    let opening = opening_of(
        ctx,
        NewSession {
            owner: Owner::Server,
            role: role_ref.to_string(),
            permissions: role.permissions.iter().map(|p| p.name().to_string()).collect(),
            harness: binding.harness,
            settings: Settings {
                mode: None,
                model: binding.model,
                thinking: binding.thinking,
            },
            client,
            project: Some(project),
            cwd: None,
            machines: None,
        },
    )?;
    let (id, effect) = open_session(ctx, notes, opening)?;
    effects.push(effect);
    Ok(id)
}

pub(super) fn router_rebuild(ctx: &Ctx<'_>) -> Result<Outcome, EngineError> {
    let catalog = dispatch::catalog(ctx)?;
    let role_ref = TemplateRef::new(ROUTER_OWNER, ROUTER_ROLE);
    let role = catalog
        .role(&role_ref)
        .ok_or_else(|| EngineError::new(UNKNOWN_ROLE, format!("no role {role_ref} to run the Router")))?;
    let project = catalog.main_project().to_string();
    let binding = catalog
        .resolve_binding(&project, &role_ref)
        .map_err(|err| EngineError::new(&err.code, err.message))?;
    let client = dispatch::project_session_client(ctx, &project, &role_ref, binding.client_name)?;
    let settings = Settings {
        mode: None,
        model: binding.model.clone(),
        thinking: binding.thinking.clone(),
    };
    let existing: Option<String> = ctx
        .tx
        .query_row("SELECT id FROM sessions WHERE owner = 'server'", [], |row| row.get(0))
        .optional()?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let mut appends: Vec<LogBatch> = Vec::new();
    let (session_id, context_epoch) = match existing {
        None => {
            let opening = opening_of(
                ctx,
                NewSession {
                    owner: Owner::Server,
                    role: role_ref.to_string(),
                    permissions: role.permissions.iter().map(|p| p.name().to_string()).collect(),
                    harness: binding.harness.clone(),
                    settings,
                    client: client.clone(),
                    project: Some(project),
                    cwd: None,
                    machines: None,
                },
            )?;
            let (id, effect) = open_session(ctx, &mut notes, opening)?;
            effects.push(effect);
            (id, 0)
        }
        Some(id) => {
            let s = load_session(ctx, &id)?;
            let epoch = rebuild_router(ctx, &mut notes, &mut effects, &mut appends, &s, &binding.harness, settings, &client)?;
            (id, epoch)
        }
    };
    Ok(Outcome {
        reply: Reply::Orchestration(OrchestrationReply::RouterRebuilt {
            session_id,
            harness: binding.harness,
            model: binding.model,
            thinking: binding.thinking,
            client,
            context_epoch,
            notes,
        }),
        effects,
        appends,
    })
}

pub(super) fn router_message(ctx: &Ctx<'_>, text: &str) -> Result<Outcome, EngineError> {
    if text.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the message is empty"));
    }
    within_limit(text, None)?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let router = router_session(ctx, &mut notes, &mut effects)?;
    let event = Incoming {
        target: None,
        source: "user",
        origin_kind: HUMAN,
        source_ref: HUMAN,
        kind: USER_REQUEST,
        summary: text,
        payload: None,
        dedup_key: None,
        goal_id: None,
        workflow_id: None,
    };
    let (event_id, _) = insert(ctx, &mut notes, &event)?;
    sessions::deliver(ctx, &mut notes, &mut effects, &router)?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::EventQueued {
            event_id,
            dedup_hit: false,
            notes,
        }),
        effects,
    ))
}

pub(super) fn drop_event(ctx: &Ctx<'_>, event_id: i64, reason: &str) -> Result<Outcome, EngineError> {
    if reason.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "dropping an event needs a reason"));
    }
    let (state, target): (String, Option<String>) = ctx
        .tx
        .query_row(
            "SELECT state, target_workflow_id FROM events WHERE id = ?1",
            params![event_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no event {event_id}")))?;
    if state != "pending" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("event {event_id} is {state}; only pending events can be dropped"),
        ));
    }
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    discard(ctx, &mut notes, event_id, target, reason)?;
    escalation::dropped(ctx, &mut notes, &mut effects, event_id, reason)?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Settled { notes }),
        effects,
    ))
}

pub(super) fn discard(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    event_id: i64,
    target: Option<String>,
    reason: &str,
) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE events SET state = 'dropped', drop_reason = ?2, resolved_at = ?3 WHERE id = ?1",
        params![event_id, reason, ctx.clock.now_ms()],
    )?;
    notes.push(Note::EventDropped {
        event_ids: vec![event_id],
        reason: reason.to_string(),
        target,
    });
    Ok(())
}

fn pending_ids(ctx: &Ctx<'_>, workflow_id: &str) -> Result<Vec<i64>, EngineError> {
    Ok(ctx
        .tx
        .prepare("SELECT id FROM events WHERE target_workflow_id = ?1 AND state = 'pending' ORDER BY id")?
        .query_map(params![workflow_id], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?)
}

pub(super) fn close_queue(ctx: &Ctx<'_>, notes: &mut Vec<Note>, workflow_id: &str) -> Result<(), EngineError> {
    let ids = pending_ids(ctx, workflow_id)?;
    if ids.is_empty() {
        return Ok(());
    }
    ctx.tx.execute(
        "UPDATE events SET state = 'dropped', drop_reason = ?2, resolved_at = ?3 WHERE target_workflow_id = ?1 AND state = 'pending'",
        params![workflow_id, ORCHESTRATOR_CLOSED, ctx.clock.now_ms()],
    )?;
    notes.push(Note::EventDropped {
        event_ids: ids,
        reason: ORCHESTRATOR_CLOSED.to_string(),
        target: Some(workflow_id.to_string()),
    });
    Ok(())
}

pub(super) fn migrate_queue(ctx: &Ctx<'_>, notes: &mut Vec<Note>, from: &str, to: &str) -> Result<(), EngineError> {
    let ids = pending_ids(ctx, from)?;
    if ids.is_empty() {
        return Ok(());
    }
    ctx.tx.execute(
        "UPDATE events SET target_workflow_id = ?2 WHERE target_workflow_id = ?1 AND state = 'pending'",
        params![from, to],
    )?;
    notes.push(Note::EventMigrated {
        from: from.to_string(),
        to: to.to_string(),
        event_ids: ids,
    });
    Ok(())
}

pub(super) fn workflow_ended(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    workflow_id: &str,
    to: &str,
    trigger: &str,
) -> Result<(), EngineError> {
    let (goal_id, kind, role_class, target): (String, String, String, Option<String>) = ctx.tx.query_row(
        "SELECT w.goal_id, g.kind, w.role_class, w.parent_workflow_id FROM workflows w JOIN goals g ON g.id = w.goal_id \
         WHERE w.id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let notify = match (target.is_some(), kind.as_str()) {
        (_, PLAYBOOK) => false,
        (true, _) | (false, EPIC) => true,
        (false, _) => to == "failed",
    };
    if !notify {
        return Ok(());
    }
    let kind = format!("workflow.{to}");
    let summary = format!("workflow {workflow_id} {to}");
    let payload = json!({ "state": to, "trigger": trigger });
    let event = Incoming {
        target,
        source: "engine",
        origin_kind: &role_class,
        source_ref: workflow_id,
        kind: &kind,
        summary: &summary,
        payload: Some(&payload),
        dedup_key: None,
        goal_id: Some(&goal_id),
        workflow_id: Some(workflow_id),
    };
    insert(ctx, notes, &event)?;
    Ok(())
}

fn queue_of(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Option<Option<String>>, EngineError> {
    if !s.schedulable {
        return Ok(None);
    }
    if s.owner == "server" {
        return Ok(Some(None));
    }
    if s.owner != "workflow" || s.task_state.as_deref() != Some("active") {
        return Ok(None);
    }
    let dispatches: bool = ctx.tx.query_row(
        "SELECT permissions LIKE '%\"workflow_dispatch\"%' FROM sessions WHERE id = ?1",
        params![s.id],
        |row| row.get(0),
    )?;
    Ok(dispatches.then(|| s.workflow_id.clone()))
}

fn pending_of(ctx: &Ctx<'_>, target: Option<&str>) -> Result<Vec<Pending>, EngineError> {
    Ok(ctx
        .tx
        .prepare(
            "SELECT id, source, origin_kind, source_ref, kind, summary, payload, bytes, goal_id, workflow_id, created_at \
             FROM events WHERE COALESCE(target_workflow_id, '') = COALESCE(?1, '') AND state = 'pending' ORDER BY id",
        )?
        .query_map(params![target], |row| {
            Ok(Pending {
                id: row.get(0)?,
                source: row.get(1)?,
                origin_kind: row.get(2)?,
                source_ref: row.get(3)?,
                kind: row.get(4)?,
                summary: row.get(5)?,
                payload: row.get(6)?,
                bytes: row.get(7)?,
                goal_id: row.get(8)?,
                workflow_id: row.get(9)?,
                created_at: row.get(10)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?)
}

fn due_at(pending: &[Pending]) -> i64 {
    let first = pending.iter().map(|event| event.created_at).min().expect("a queue with events");
    let last = pending.iter().map(|event| event.created_at).max().expect("a queue with events");
    if pending.iter().any(|event| event.source == "user") {
        first
    } else {
        (last + DEBOUNCE_MS).min(first + MAX_WAIT_MS)
    }
}

fn escape_text(text: &str) -> String {
    text.replace(FENCE, ESCAPED_FENCE)
}

fn escape(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(escape_text(text)),
        Value::Array(items) => Value::Array(items.iter().map(escape).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (escape_text(key), escape(value))).collect()),
        other => other.clone(),
    }
}

fn block(event: &Pending) -> Result<InputBlock, EngineError> {
    if event.source == "user" {
        return Ok(InputBlock {
            kind: "user_message".to_string(),
            origin_kind: event.origin_kind.clone(),
            summary: summary_of(&event.summary),
            content: json!({ "text": event.summary }),
        });
    }
    let payload = event
        .payload
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|e| EngineError::new(INVALID_ARGUMENT, format!("event {} keeps a payload that is not JSON: {e}", event.id)))?;
    let content = json!({
        "envelope": {
            "id": event.id,
            "source": event.source,
            "origin_kind": event.origin_kind,
            "source_id": event.source_ref,
            "kind": event.kind,
            "goal_id": event.goal_id,
            "workflow_id": event.workflow_id,
            "created_at": event.created_at,
        },
        "summary": event.summary,
        "payload": payload,
    });
    let (summary, content) = if matches!(event.source.as_str(), "plugin" | "session") {
        (escape_text(&event.summary), escape(&content))
    } else {
        (event.summary.clone(), content)
    };
    Ok(InputBlock {
        kind: "event_envelope".to_string(),
        origin_kind: event.origin_kind.clone(),
        summary: summary_of(&summary),
        content,
    })
}

pub(crate) fn events_due(ctx: &Ctx<'_>, s: &SessionRow) -> Result<bool, EngineError> {
    let Some(target) = queue_of(ctx, s)? else {
        return Ok(false);
    };
    let pending = pending_of(ctx, target.as_deref())?;
    Ok(!pending.is_empty() && due_at(&pending) <= ctx.clock.now_ms())
}

pub(crate) fn deliver_events(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
) -> Result<Option<String>, EngineError> {
    let Some(target) = queue_of(ctx, s)? else {
        return Ok(None);
    };
    let pending = pending_of(ctx, target.as_deref())?;
    let now = ctx.clock.now_ms();
    if pending.is_empty() || due_at(&pending) > now || !occupy(ctx, notes, s, EVENT_BATCH)? {
        return Ok(None);
    }
    let mut batch = Vec::new();
    let mut bytes = 0;
    for event in pending.iter().take(BATCH_EVENTS) {
        if bytes + event.bytes > BATCH_BYTES {
            break;
        }
        bytes += event.bytes;
        batch.push(event);
    }
    let blocks = batch.iter().map(|event| block(event)).collect::<Result<Vec<_>, _>>()?;
    let turn_id = start_batch(ctx, notes, effects, s, EVENT_BATCH, blocks)?;
    let event_ids: Vec<i64> = batch.iter().map(|event| event.id).collect();
    for event_id in &event_ids {
        ctx.tx.execute(
            "UPDATE events SET state = 'delivered', consumed_session_id = ?2, consumed_turn_id = ?3, resolved_at = ?4 WHERE id = ?1",
            params![event_id, s.id, turn_id, now],
        )?;
    }
    notes.push(Note::EventBatch {
        target,
        session_id: s.id.clone(),
        turn_id: turn_id.clone(),
        event_ids,
        bytes,
    });
    Ok(Some(turn_id))
}

pub(super) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let due = ctx
        .tx
        .prepare(&format!("SELECT session_id FROM ({DUE_QUEUES}) WHERE due <= ?3 ORDER BY due, session_id"))?
        .query_map(params![DEBOUNCE_MS, MAX_WAIT_MS, ctx.clock.now_ms()], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for session_id in due {
        sessions::deliver(ctx, &mut ticked.notes, &mut ticked.effects, &session_id)?;
    }
    Ok(())
}

pub(super) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(conn.query_row(
        &format!("SELECT MIN(due) FROM ({DUE_QUEUES})"),
        params![DEBOUNCE_MS, MAX_WAIT_MS],
        |row| row.get(0),
    )?)
}
