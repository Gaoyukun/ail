use ail_config::{HARNESS_RESOURCE_PREFIX, builtin_capacity};
use rusqlite::{OptionalExtension, params};

use crate::command::{Actor, Outcome, Reply};
use crate::engine::{Ctx, require};
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::sessions::{self, Note};

use super::{ToolsReply, resources};

pub const TURN_SOURCE: &str = "turn";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatsCommand {
    Admit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatsReply {
    Admitted { notes: Vec<Note> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatsEffect {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatNote {
    Hit {
        session_id: String,
        client: String,
        key: String,
        source: String,
        trigger: String,
    },
    Queued {
        key: String,
        client: String,
        session_id: String,
        position: i64,
    },
    Granted {
        key: String,
        client: String,
        session_id: String,
    },
    Released {
        key: String,
        client: String,
        session_id: String,
        next: i64,
    },
    Cancelled {
        key: String,
        client: String,
        session_id: String,
        reason: String,
    },
}

pub(crate) struct Seat<'a> {
    pub(crate) session_id: &'a str,
    pub(crate) client: &'a str,
    pub(crate) harness: &'a str,
}

fn key(harness: &str) -> String {
    format!("{HARNESS_RESOURCE_PREFIX}{harness}")
}

pub(super) fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: SeatsCommand) -> Result<Outcome, EngineError> {
    match command {
        SeatsCommand::Admit => {
            require(&actor, &Actor::Engine, "admit queued sessions and jobs")?;
            let queues = ctx
                .tx
                .prepare("SELECT DISTINCT client, harness FROM sessions WHERE status = 'queued' ORDER BY client, harness")?
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            let jobs = ctx
                .tx
                .prepare(
                    "SELECT DISTINCT client, resource FROM background_jobs WHERE state = 'queued' AND resource IS NOT NULL \
                     ORDER BY client, resource",
                )?
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            let mut notes = Vec::new();
            let mut effects = Vec::new();
            for (client, harness) in queues {
                sessions::admit(ctx, &mut notes, &mut effects, &client, &harness)?;
            }
            for (client, resource) in jobs {
                resources::admit(ctx, &mut notes, &mut effects, &resource, &client)?;
            }
            Ok(Outcome::with_effects(
                Reply::Tools(ToolsReply::Seats(SeatsReply::Admitted { notes })),
                effects,
            ))
        }
    }
}

fn capacity(ctx: &Ctx<'_>, client: &str, harness: &str) -> Result<i64, EngineError> {
    let key = key(harness);
    let capacity = builtin_capacity(ctx.official, ctx.cfg, &key, client).ok_or_else(|| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("{key} has no capacity on {client}: harness {harness} is not in the official set"),
        )
    })?;
    i64::try_from(capacity)
        .map_err(|_| EngineError::new(INVALID_ARGUMENT, format!("the capacity {capacity} of {key} on {client} does not fit in 64 signed bits")))
}

fn running(ctx: &Ctx<'_>, client: &str, harness: &str) -> Result<i64, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT COUNT(*) FROM sessions WHERE client = ?1 AND harness = ?2 AND status = 'running'",
        params![client, harness],
        |row| row.get(0),
    )?)
}

fn free(ctx: &Ctx<'_>, client: &str, harness: &str) -> Result<bool, EngineError> {
    Ok(running(ctx, client, harness)? < capacity(ctx, client, harness)?)
}

pub(crate) fn take(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    seat: &Seat<'_>,
    queued: bool,
    trigger: &str,
) -> Result<bool, EngineError> {
    let key = key(seat.harness);
    if !queued {
        notes.push(Note::Seat(SeatNote::Hit {
            session_id: seat.session_id.to_string(),
            client: seat.client.to_string(),
            key: key.clone(),
            source: TURN_SOURCE.to_string(),
            trigger: trigger.to_string(),
        }));
    }
    let ahead: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM sessions q \
         WHERE q.client = ?1 AND q.harness = ?2 AND q.status = 'queued' AND q.id <> ?3 \
         AND NOT EXISTS (SELECT 1 FROM sessions me WHERE me.id = ?3 AND me.status = 'queued' \
                         AND (me.queued_at < q.queued_at OR (me.queued_at = q.queued_at AND me.id < q.id)))",
        params![seat.client, seat.harness, seat.session_id],
        |row| row.get(0),
    )?;
    if ahead == 0 && free(ctx, seat.client, seat.harness)? {
        notes.push(Note::Seat(SeatNote::Granted {
            key,
            client: seat.client.to_string(),
            session_id: seat.session_id.to_string(),
        }));
        return Ok(true);
    }
    if !queued {
        notes.push(Note::Seat(SeatNote::Queued {
            key,
            client: seat.client.to_string(),
            session_id: seat.session_id.to_string(),
            position: ahead + 1,
        }));
    }
    Ok(false)
}

pub(crate) fn release(ctx: &Ctx<'_>, notes: &mut Vec<Note>, seat: &Seat<'_>) -> Result<(), EngineError> {
    let next: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM sessions WHERE client = ?1 AND harness = ?2 AND status = 'queued'",
        params![seat.client, seat.harness],
        |row| row.get(0),
    )?;
    notes.push(Note::Seat(SeatNote::Released {
        key: key(seat.harness),
        client: seat.client.to_string(),
        session_id: seat.session_id.to_string(),
        next,
    }));
    Ok(())
}

pub(crate) fn head(ctx: &Ctx<'_>, client: &str, harness: &str) -> Result<Option<String>, EngineError> {
    if !free(ctx, client, harness)? {
        return Ok(None);
    }
    Ok(ctx
        .tx
        .query_row(
            "SELECT id FROM sessions WHERE client = ?1 AND harness = ?2 AND status = 'queued' ORDER BY queued_at, id LIMIT 1",
            params![client, harness],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn cancel(notes: &mut Vec<Note>, seat: &Seat<'_>, reason: &str) {
    notes.push(Note::Seat(SeatNote::Cancelled {
        key: key(seat.harness),
        client: seat.client.to_string(),
        session_id: seat.session_id.to_string(),
        reason: reason.to_string(),
    }));
}
