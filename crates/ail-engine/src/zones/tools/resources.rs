use ail_config::builtin_capacity;
use rusqlite::{OptionalExtension, params};

use crate::command::{Actor, Effect, EffectAction, Outcome, Reply};
use crate::engine::Ctx;
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::Note;
use crate::zones::tools::seats::SeatNote;
use crate::zones::tools::jobs::JOB_ENDED;
use crate::zones::tools::{ToolsEffect, ToolsReply};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourcesCommand {
    Acquire {
        job_id: String,
        session_id: String,
        resource: String,
    },
    Release {
        job_id: String,
        session_id: String,
        resource: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourcesReply {
    Acquired { granted: bool, notes: Vec<Note> },
    Released { notes: Vec<Note> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourcesEffect {
    Grant { job_id: String },
}

struct Held {
    client: String,
    session_id: Option<String>,
    resource: Option<String>,
    state: String,
}

pub(super) fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: ResourcesCommand) -> Result<Outcome, EngineError> {
    let Actor::Client(client) = actor else {
        return Err(EngineError::new(
            AUTHZ_DENIED,
            format!("{actor:?} cannot take or give back a resource slot; only the client running the job does"),
        ));
    };
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let reply = match command {
        ResourcesCommand::Acquire {
            job_id,
            session_id,
            resource,
        } => {
            let held = held(ctx, &client, &job_id, &session_id, &resource)?;
            let granted = match held.state.as_str() {
                "running" => true,
                "queued" => {
                    admit(ctx, &mut notes, &mut effects, &resource, &client)?;
                    effects.retain(|effect| !granting(effect, &job_id));
                    if state(ctx, &job_id)? == "running" {
                        true
                    } else {
                        notes.push(Note::Seat(SeatNote::Queued {
                            key: resource.clone(),
                            client: client.clone(),
                            session_id: session_id.clone(),
                            position: position(ctx, &resource, &client, &job_id)?,
                        }));
                        false
                    }
                }
                other => {
                    return Err(EngineError::new(
                        JOB_ENDED,
                        format!("job {job_id} already ended as {other}; it no longer waits for {resource}"),
                    ));
                }
            };
            ResourcesReply::Acquired { granted, notes }
        }
        ResourcesCommand::Release {
            job_id,
            session_id,
            resource,
        } => {
            held(ctx, &client, &job_id, &session_id, &resource)?;
            notes.push(Note::Seat(SeatNote::Released {
                key: resource.clone(),
                client: client.clone(),
                session_id,
                next: queued(ctx, &resource, &client)?,
            }));
            admit(ctx, &mut notes, &mut effects, &resource, &client)?;
            ResourcesReply::Released { notes }
        }
    };
    Ok(Outcome::with_effects(Reply::Tools(ToolsReply::Resources(reply)), effects))
}

fn granting(effect: &Effect, job_id: &str) -> bool {
    matches!(
        &effect.action,
        EffectAction::Tools(ToolsEffect::Resources(ResourcesEffect::Grant { job_id: granted })) if granted == job_id
    )
}

fn held(ctx: &Ctx<'_>, client: &str, job_id: &str, session_id: &str, resource: &str) -> Result<Held, EngineError> {
    let held = ctx
        .tx
        .query_row(
            "SELECT client, session_id, resource, state FROM background_jobs WHERE id = ?1",
            params![job_id],
            |row| {
                Ok(Held {
                    client: row.get(0)?,
                    session_id: row.get(1)?,
                    resource: row.get(2)?,
                    state: row.get(3)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no background job {job_id}")))?;
    if held.client != client {
        return Err(EngineError::new(
            AUTHZ_DENIED,
            format!("job {job_id} runs on {}, not {client}", held.client),
        ));
    }
    if held.session_id.as_deref() != Some(session_id) || held.resource.as_deref() != Some(resource) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "job {job_id} was started by session {:?} for resource {:?}, not by {session_id} for {resource}",
                held.session_id, held.resource
            ),
        ));
    }
    Ok(held)
}

fn state(ctx: &Ctx<'_>, job_id: &str) -> Result<String, EngineError> {
    Ok(ctx
        .tx
        .query_row("SELECT state FROM background_jobs WHERE id = ?1", params![job_id], |row| row.get(0))?)
}

fn queued(ctx: &Ctx<'_>, resource: &str, client: &str) -> Result<i64, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT COUNT(*) FROM background_jobs WHERE resource = ?1 AND client = ?2 AND state = 'queued'",
        params![resource, client],
        |row| row.get(0),
    )?)
}

fn position(ctx: &Ctx<'_>, resource: &str, client: &str, job_id: &str) -> Result<i64, EngineError> {
    let ahead: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM background_jobs WHERE resource = ?1 AND client = ?2 AND state = 'queued' AND id < ?3",
        params![resource, client, job_id],
        |row| row.get(0),
    )?;
    Ok(ahead + 1)
}

fn capacity(ctx: &Ctx<'_>, resource: &str, client: &str) -> Option<i64> {
    builtin_capacity(ctx.official, ctx.cfg, resource, client)
        .or_else(|| {
            ctx.catalog.as_ref().and_then(|catalog| {
                catalog
                    .plugin_resources()
                    .find(|declared| declared.key() == resource)
                    .map(|declared| declared.capacity)
            })
        })
        .map(|capacity| i64::try_from(capacity).unwrap_or(i64::MAX))
}

pub(crate) fn admit(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    resource: &str,
    client: &str,
) -> Result<(), EngineError> {
    let capacity = capacity(ctx, resource, client);
    loop {
        let running: i64 = ctx.tx.query_row(
            "SELECT COUNT(*) FROM background_jobs WHERE resource = ?1 AND client = ?2 AND state = 'running'",
            params![resource, client],
            |row| row.get(0),
        )?;
        if capacity.is_some_and(|capacity| running >= capacity) {
            return Ok(());
        }
        let head: Option<(String, Option<String>)> = ctx
            .tx
            .query_row(
                "SELECT id, session_id FROM background_jobs WHERE resource = ?1 AND client = ?2 AND state = 'queued' \
                 ORDER BY id LIMIT 1",
                params![resource, client],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((job_id, session_id)) = head else {
            return Ok(());
        };
        ctx.tx.execute(
            "UPDATE background_jobs SET state = 'running', started_at = MAX(?2, created_at) WHERE id = ?1",
            params![job_id, ctx.clock.now_ms()],
        )?;
        notes.push(Note::Seat(SeatNote::Granted {
            key: resource.to_string(),
            client: client.to_string(),
            session_id: session_id.unwrap_or_default(),
        }));
        effects.push(Effect {
            id: format!("fx_grant_{job_id}"),
            client: client.to_string(),
            action: EffectAction::Tools(ToolsEffect::Resources(ResourcesEffect::Grant { job_id })),
        });
    }
}

pub(crate) fn cancelled(notes: &mut Vec<Note>, resource: &str, client: &str, session_id: Option<&str>, reason: &str) {
    notes.push(Note::Seat(SeatNote::Cancelled {
        key: resource.to_string(),
        client: client.to_string(),
        session_id: session_id.unwrap_or_default().to_string(),
        reason: reason.to_string(),
    }));
}
