use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::command::{Effect, EffectAction};
use crate::engine::Ctx;
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT};

use super::idle::arm;
use super::inbox::deliver;
use super::row::{SessionRow, attempt_id, load_session, note_state, record, refs};
use super::{CLOSE_FAILED, CONFIG_PENDING, ConfigEntry, NON_INTERACTIVE_SESSION, Note, SessionsEffect};

const FIELD: &str = "config_change";
const QUEUED: &str = "queued";
const APPLYING: &str = "applying";
const APPLIED: &str = "applied";
const FAILED: &str = "failed";
const NONE: &str = "none";
const OWNERS: [&str; 2] = ["user", "server"];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    id: String,
    config_id: String,
    value: String,
    status: String,
    error: Option<ChangeError>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeError {
    code: String,
    message: String,
}

fn change_of(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Option<Change>, EngineError> {
    let text: Option<String> = ctx.tx.query_row(
        "SELECT config_change FROM sessions WHERE id = ?1",
        params![s.id],
        |row| row.get(0),
    )?;
    text.map(|text| {
        serde_json::from_str(&text).map_err(|e| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("session {} keeps a config_change that does not parse ({e}): {text}", s.id),
            )
        })
    })
    .transpose()
}

fn store(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, change: &Change, from: &str, trigger: &str) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET config_change = ?2 WHERE id = ?1",
        params![s.id, json!(change).to_string()],
    )?;
    note_state(notes, s, FIELD, from, &change.status, trigger);
    Ok(())
}

fn idle(s: &SessionRow) -> bool {
    matches!(s.status.as_str(), "ready" | "queued" | "failed") && s.process_alive && s.close_sent_at.is_none() && !s.close_failed
}

fn effect(s: &SessionRow, change: &Change) -> Effect {
    Effect {
        id: change.id.clone(),
        client: s.client.clone(),
        action: EffectAction::Sessions(SessionsEffect::Configure {
            session_id: s.id.clone(),
            config_id: change.config_id.clone(),
            value: change.value.clone(),
        }),
    }
}

fn send(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow, change: &Change) -> Result<(), EngineError> {
    ctx.tx.execute("UPDATE sessions SET idle_close_at = NULL WHERE id = ?1", params![s.id])?;
    record(
        ctx,
        "session.config_sent",
        refs(s),
        &format!("session {} applies change {} ({} = {})", s.id, change.id, change.config_id, change.value),
        json!({ "effect_id": change.id, "config_id": change.config_id, "value": change.value }),
    )?;
    effects.push(effect(s, change));
    Ok(())
}

pub(super) fn resend(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    let change = change_of(ctx, s)?.filter(|change| change.status == APPLYING).ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("session {} has no config change in flight to send again", s.id))
    })?;
    effects.push(effect(s, &change));
    Ok(())
}

pub(super) fn configure(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    config_id: String,
    value: String,
) -> Result<String, EngineError> {
    if !s.interactive {
        return Err(EngineError::new(
            NON_INTERACTIVE_SESSION,
            format!("session {} runs {} and has no configuration to change", s.id, s.harness),
        ));
    }
    if !OWNERS.contains(&s.owner.as_str()) {
        return Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {} is owned by {}; only user and server sessions change configuration at runtime", s.id, s.owner),
        ));
    }
    if s.close_failed {
        return Err(EngineError::new(
            CLOSE_FAILED,
            format!("session {} left processes behind when it closed", s.id),
        ));
    }
    let previous = change_of(ctx, s)?;
    if let Some(pending) = previous.as_ref().filter(|change| matches!(change.status.as_str(), QUEUED | APPLYING)) {
        return Err(EngineError::new(
            CONFIG_PENDING,
            format!("change {} of session {} is still {}", pending.id, s.id, pending.status),
        ));
    }
    let now = matches!(s.status.as_str(), "ready" | "failed") && idle(s);
    let change = Change {
        id: attempt_id(ctx, s, "config", "session.config_requested")?,
        config_id,
        value,
        status: if now { APPLYING } else { QUEUED }.to_string(),
        error: None,
    };
    record(
        ctx,
        "session.config_requested",
        refs(s),
        &format!("session {} changes {} to {} ({})", s.id, change.config_id, change.value, change.status),
        json!({ "change_id": change.id, "config_id": change.config_id, "value": change.value, "status": change.status }),
    )?;
    let from = previous.as_ref().map_or(NONE, |change| change.status.as_str());
    store(ctx, notes, s, &change, from, "configure")?;
    if now {
        send(ctx, effects, s, &change)?;
    }
    Ok(change.id)
}

pub(super) fn gate(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<bool, EngineError> {
    let Some(mut change) = change_of(ctx, s)? else {
        return Ok(false);
    };
    if change.status == APPLYING {
        return Ok(true);
    }
    if change.status != QUEUED || !idle(s) {
        return Ok(false);
    }
    change.status = APPLYING.to_string();
    store(ctx, notes, s, &change, QUEUED, "deliver")?;
    send(ctx, effects, s, &change)?;
    Ok(true)
}

fn in_flight(ctx: &Ctx<'_>, s: &SessionRow, change_id: &str) -> Result<Change, EngineError> {
    change_of(ctx, s)?
        .filter(|change| change.id == change_id && change.status == APPLYING)
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("session {} is not applying change {change_id}", s.id)))
}

fn resume(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<Option<String>, EngineError> {
    arm(ctx, &s.id)?;
    deliver(ctx, notes, effects, &s.id)
}

pub(super) fn config_applied(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    change_id: &str,
    configs: Vec<ConfigEntry>,
) -> Result<Option<String>, EngineError> {
    let mut change = in_flight(ctx, s, change_id)?;
    change.status = APPLIED.to_string();
    ctx.tx.execute(
        "UPDATE sessions SET configs = ?2 WHERE id = ?1",
        params![s.id, json!(configs).to_string()],
    )?;
    store(ctx, notes, s, &change, APPLYING, "configured")?;
    record(
        ctx,
        "session.configured",
        refs(s),
        &format!("session {} confirmed {} = {}", s.id, change.config_id, change.value),
        json!({ "change_id": change.id, "configs": configs }),
    )?;
    resume(ctx, notes, effects, &load_session(ctx, &s.id)?)
}

pub(super) fn config_failed(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    change_id: &str,
    code: String,
    message: String,
) -> Result<Option<String>, EngineError> {
    let mut change = in_flight(ctx, s, change_id)?;
    change.status = FAILED.to_string();
    change.error = Some(ChangeError { code, message });
    store(ctx, notes, s, &change, APPLYING, "config_failed")?;
    record(
        ctx,
        "session.config_failed",
        refs(s),
        &format!("session {} kept its configuration: change {} failed", s.id, change.id),
        json!({ "change_id": change.id, "error": change.error }),
    )?;
    resume(ctx, notes, effects, &load_session(ctx, &s.id)?)
}

pub(super) fn abandon(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow) -> Result<(), EngineError> {
    let Some(mut change) = change_of(ctx, s)?.filter(|change| change.status == QUEUED) else {
        return Ok(());
    };
    change.status = FAILED.to_string();
    change.error = Some(ChangeError {
        code: CLOSE_FAILED.to_string(),
        message: format!("session {} left processes behind when it closed", s.id),
    });
    store(ctx, notes, s, &change, QUEUED, "close_failed")?;
    record(
        ctx,
        "session.config_failed",
        refs(s),
        &format!("session {} dropped change {}: the close failed", s.id, change.id),
        json!({ "change_id": change.id, "error": change.error }),
    )
}
