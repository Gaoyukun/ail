use ail_config::{CONFIG_INVALID, Column, OFFICIAL, PERMISSION_FORBIDDEN, Permission, TemplateRef, UNKNOWN_ROLE};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::command::{Actor, Effect};
use crate::engine::Ctx;
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT};
use crate::zones::orchestration;

use super::inbox::{clear, deliver, enqueue};
use super::lifecycle::{Opening, acp_launch, open_session};
use super::report::wake_after;
use super::row::{self, SessionRow, load_session, new_id, record, refs};
use super::turn::{cancel_turn, summary_of};
use super::wake::set_wake;
use super::{Block, INVALID_REPORT, Note, Owner, Settings};

pub(super) const SESSION: &str = "session";
const PENDING: &str = "pending";
const RETURNED: &str = "returned";
const FAILED: &str = "failed";
const CANCELLED: &str = "cancelled";
const ENGINE: &str = "engine";
const WORKER: &str = "worker";
const REPLY: &str = "assistant_message";

pub(super) struct Called {
    pub(super) session_id: String,
    pub(super) call_id: String,
}

struct PendingCall {
    id: String,
    parent_session_id: String,
    child_session_id: String,
    preset: String,
    result: Option<String>,
}

pub(super) fn call(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    actor: &Actor,
    preset: &str,
    request: &str,
    paths: Vec<String>,
) -> Result<Called, EngineError> {
    let Actor::Session(parent_id) = actor else {
        return Err(EngineError::new(AUTHZ_DENIED, format!("{actor:?} cannot call an assistant; sessions do")));
    };
    let parent = load_session(ctx, parent_id)?;
    let held = permissions_of(ctx, &parent.id)?;
    if !held.contains(&Permission::AssistantCall) {
        return Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {} does not hold assistant_call", parent.id),
        ));
    }
    if request.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the request is empty"));
    }
    let catalog = ctx
        .catalog
        .clone()
        .ok_or_else(|| EngineError::new(CONFIG_INVALID, "no configuration has been accepted yet"))?;
    let reference = preset_ref(preset)?;
    let role = catalog
        .role(&reference)
        .ok_or_else(|| EngineError::new(UNKNOWN_ROLE, format!("no role {reference}")))?;
    if !role.is_llm() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("role {reference} does not run on a model; assistant_call starts model roles only"),
        ));
    }
    if let Some(permission) = role.permissions.iter().find(|p| !held.contains(p)) {
        return Err(EngineError::new(
            PERMISSION_FORBIDDEN,
            format!("preset {reference} needs {permission}, which the calling session {} does not hold", parent.id),
        )
        .with_details(json!({
            "owner": SESSION,
            "role_class": Value::Null,
            "column": Column::Session.name(),
            "permission": permission.name(),
        })));
    }
    let binding = catalog
        .resolve_binding(parent.project.as_deref().unwrap_or(catalog.main_project()), &reference)
        .map_err(|err| EngineError::new(&err.code, err.message))?;
    let settings = Settings {
        mode: None,
        model: binding.model,
        thinking: binding.thinking,
    };
    let launch = acp_launch(ctx, &binding.harness, settings)?;
    let client = match &parent.project {
        Some(project) => orchestration::project_session_client(ctx, project, &reference, binding.client_name)?,
        None => binding.client_name.unwrap_or_else(|| parent.client.clone()),
    };
    let (child_id, effect) = open_session(
        ctx,
        notes,
        Opening {
            owner: Owner::Session {
                parent_session_id: parent.id.clone(),
            },
            role: reference.to_string(),
            permissions: role.permissions.clone(),
            launch,
            client,
            project: parent.project.clone(),
            goal_id: parent.goal_id.clone(),
        },
    )?;
    effects.push(effect);
    let call_id = new_id(ctx, "sub_session_calls", "call")?;
    ctx.tx.execute(
        "INSERT INTO sub_session_calls (id, parent_session_id, child_session_id, preset, state, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![call_id, parent.id, child_id, reference.to_string(), PENDING, ctx.clock.now_ms()],
    )?;
    let child = load_session(ctx, &child_id)?;
    enqueue(
        ctx,
        notes,
        &child,
        "instruction",
        &origin_kind(ctx, &parent)?,
        &json!({ "text": request, "paths": paths }),
    )?;
    record(
        ctx,
        "session.subcall",
        refs(&parent),
        &format!("session {} called {reference} as session {child_id}", parent.id),
        json!({ "call_id": call_id, "child_session_id": child_id, "preset": reference.to_string() }),
    )?;
    Ok(Called {
        session_id: child_id,
        call_id,
    })
}

fn preset_ref(preset: &str) -> Result<TemplateRef, EngineError> {
    let reference = if preset.contains('/') {
        TemplateRef::parse(preset)
    } else {
        (!preset.trim().is_empty()).then(|| TemplateRef::new(OFFICIAL, preset))
    };
    reference.ok_or_else(|| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("preset {preset:?} is neither <plugin>/<role> nor an official role name"),
        )
    })
}

fn permissions_of(ctx: &Ctx<'_>, session_id: &str) -> Result<Vec<Permission>, EngineError> {
    let text: String = ctx.tx.query_row(
        "SELECT permissions FROM sessions WHERE id = ?1",
        params![session_id],
        |row| row.get(0),
    )?;
    let names: Vec<String> = serde_json::from_str(&text).map_err(|e| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("session {session_id} keeps permissions that are not a JSON list of names ({e}): {text}"),
        )
    })?;
    names
        .iter()
        .map(|name| {
            Permission::parse(name).ok_or_else(|| {
                EngineError::new(INVALID_ARGUMENT, format!("session {session_id} keeps an unknown permission {name:?}"))
            })
        })
        .collect()
}

fn origin_kind(ctx: &Ctx<'_>, parent: &SessionRow) -> Result<String, EngineError> {
    match &parent.workflow_id {
        Some(workflow_id) => Ok(ctx.tx.query_row(
            "SELECT role_class FROM workflows WHERE id = ?1",
            params![workflow_id],
            |row| row.get(0),
        )?),
        None => Ok(WORKER.to_string()),
    }
}

fn pending_call(ctx: &Ctx<'_>, child_id: &str) -> Result<Option<PendingCall>, EngineError> {
    Ok(ctx
        .tx
        .query_row(
            "SELECT id, parent_session_id, child_session_id, preset, result FROM sub_session_calls \
             WHERE child_session_id = ?1 AND state = ?2",
            params![child_id, PENDING],
            |row| {
                Ok(PendingCall {
                    id: row.get(0)?,
                    parent_session_id: row.get(1)?,
                    child_session_id: row.get(2)?,
                    preset: row.get(3)?,
                    result: row.get(4)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn turn_ended(
    ctx: &Ctx<'_>,
    s: &SessionRow,
    chat: bool,
    cancelled: bool,
    blocks: &[Block],
    report: Option<&Value>,
) -> Result<Option<String>, EngineError> {
    if s.owner != SESSION || cancelled {
        return Ok(None);
    }
    let Some(call) = pending_call(ctx, &s.id)? else {
        return Ok(None);
    };
    let reply = blocks
        .iter()
        .filter(|block| block.kind == REPLY)
        .map(|block| {
            block.content.get("text").and_then(Value::as_str).ok_or_else(|| {
                EngineError::new(
                    INVALID_ARGUMENT,
                    format!("an assistant_message of session {} has no text: {}", s.id, block.content),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n");
    ctx.tx.execute(
        "UPDATE sub_session_calls SET result = ?2 WHERE id = ?1",
        params![call.id, reply],
    )?;
    if chat || !s.schedulable {
        return Ok(None);
    }
    let Some(Value::Object(report)) = report else {
        return Ok(None);
    };
    let Some(wake) = report.get("wake_after_s") else {
        return Ok(None);
    };
    let Some(state) = report.get("state").and_then(Value::as_str) else {
        return Ok(Some(format!(
            "{INVALID_REPORT}: wake_after_s goes only with state progress, and the ail-report has no state"
        )));
    };
    match wake_after(ctx.clock.now_ms(), state, Some(wake)) {
        Ok(Some(wake_at)) => {
            set_wake(ctx, s, wake_at)?;
            Ok(None)
        }
        Ok(None) => Ok(None),
        Err(err) => Ok(Some(format!("{}: {}", err.code, err.message))),
    }
}

pub(super) fn settle(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    child_id: &str,
) -> Result<(), EngineError> {
    let Some(call) = pending_call(ctx, child_id)? else {
        return Ok(());
    };
    let child = load_session(ctx, child_id)?;
    if child.status == FAILED {
        let (error, backing_off): (Option<String>, bool) = ctx.tx.query_row(
            "SELECT error, quota_retry_at IS NOT NULL FROM sessions WHERE id = ?1",
            params![child_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if backing_off {
            return Ok(());
        }
        let error = error.ok_or_else(|| {
            EngineError::new(INVALID_ARGUMENT, format!("session {child_id} failed without an error"))
        })?;
        return finish(ctx, notes, effects, &call, FAILED, &error);
    }
    if child.status != "ready" || !child.schedulable {
        return Ok(());
    }
    let Some(reply) = &call.result else {
        return Ok(());
    };
    let waiting: bool = ctx.tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND wake_at IS NOT NULL) \
         OR EXISTS (SELECT 1 FROM background_jobs WHERE session_id = ?1 AND state IN ('queued', 'running')) \
         OR EXISTS (SELECT 1 FROM session_inbox WHERE session_id = ?1)",
        params![child_id],
        |row| row.get(0),
    )?;
    if waiting {
        return Ok(());
    }
    finish(ctx, notes, effects, &call, RETURNED, reply)
}

fn finish(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    call: &PendingCall,
    to: &str,
    text: &str,
) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sub_session_calls SET state = ?2, result = ?3, ended_at = ?4 WHERE id = ?1",
        params![call.id, to, text, ctx.clock.now_ms()],
    )?;
    notes.push(Note::SubCall {
        call_id: call.id.clone(),
        parent_session_id: call.parent_session_id.clone(),
        from: PENDING.to_string(),
        to: to.to_string(),
    });
    let parent = load_session(ctx, &call.parent_session_id)?;
    enqueue(
        ctx,
        notes,
        &parent,
        "call_return",
        ENGINE,
        &json!({
            "call_id": call.id,
            "session_id": call.child_session_id,
            "preset": call.preset,
            "state": to,
            "summary": summary_of(text),
            "text": text,
        }),
    )?;
    deliver(ctx, notes, effects, &parent.id)?;
    row::settle(ctx, notes, effects, &parent, "call_return", None)
}

pub(super) fn cancel(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    parent: &SessionRow,
) -> Result<(), EngineError> {
    let calls = ctx
        .tx
        .prepare(
            "SELECT id, child_session_id FROM sub_session_calls WHERE parent_session_id = ?1 AND state = ?2 ORDER BY id",
        )?
        .query_map(params![parent.id, PENDING], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (call_id, child_id) in calls {
        ctx.tx.execute(
            "UPDATE sub_session_calls SET state = ?2, ended_at = ?3 WHERE id = ?1",
            params![call_id, CANCELLED, ctx.clock.now_ms()],
        )?;
        notes.push(Note::SubCall {
            call_id,
            parent_session_id: parent.id.clone(),
            from: PENDING.to_string(),
            to: CANCELLED.to_string(),
        });
        let child = load_session(ctx, &child_id)?;
        cancel_turn(ctx, effects, &child)?;
        clear(ctx, notes, &child)?;
    }
    Ok(())
}
