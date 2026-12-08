use ail_store::ReadConn;
use rusqlite::{OptionalExtension, params};

use crate::command::{Actor, Effect, Outcome, Reply};
use crate::engine::{Ctx, Ticked, require};
use crate::error::EngineError;
use crate::zones::sessions::{self, Note};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchEnding {
    Done,
    RolledBack(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientsCommand {
    SwitchEnded {
        client: String,
        switch_id: i64,
        ending: SwitchEnding,
        online: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientsReply {
    Released {
        client: String,
        switch_id: i64,
        phase: String,
        error: Option<String>,
        resumed: Vec<String>,
        notes: Vec<Note>,
    },
    AlreadyEnded {
        client: String,
        switch_id: i64,
    },
    Unknown {
        client: String,
        switch_id: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientsEffect {}

pub(crate) fn apply(
    ctx: &mut Ctx<'_>,
    actor: Actor,
    command: ClientsCommand,
) -> Result<Outcome, EngineError> {
    match command {
        ClientsCommand::SwitchEnded {
            client,
            switch_id,
            ending,
            online,
        } => {
            require(&actor, &Actor::Engine, "end a version switch and release the inputs it held")?;
            let open: Option<(String, bool)> = ctx
                .tx
                .query_row(
                    "SELECT phase, ended_at IS NULL FROM version_switches WHERE id = ?1 AND client = ?2",
                    params![switch_id, client],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let phase = match open {
                None => return Ok(Outcome::reply(Reply::Clients(ClientsReply::Unknown { client, switch_id }))),
                Some((_, false)) => {
                    return Ok(Outcome::reply(Reply::Clients(ClientsReply::AlreadyEnded { client, switch_id })));
                }
                Some((phase, true)) => phase,
            };
            let (to, error) = match ending {
                SwitchEnding::Done => ("done", None),
                SwitchEnding::RolledBack(reason) if phase == "preflight" => ("failed", Some(reason)),
                SwitchEnding::RolledBack(reason) => ("rolled_back", Some(reason)),
                SwitchEnding::Failed(error) => ("failed", Some(error)),
            };
            ctx.tx.execute(
                "UPDATE version_switches SET phase = ?2, error = ?3, ended_at = ?4 WHERE id = ?1",
                params![switch_id, to, error, ctx.clock.now_ms()],
            )?;
            ctx.tx.execute(
                "UPDATE clients SET state = ?2 WHERE name = ?1 AND state = 'switching'",
                params![client, if online { "online" } else { "offline" }],
            )?;
            let mut notes = Vec::new();
            let mut effects = Vec::new();
            let resumed = release(ctx, &mut notes, &mut effects, &client)?;
            Ok(Outcome::with_effects(
                Reply::Clients(ClientsReply::Released {
                    client,
                    switch_id,
                    phase: to.to_string(),
                    error,
                    resumed,
                    notes,
                }),
                effects,
            ))
        }
    }
}

pub(crate) fn holding(ctx: &Ctx<'_>, client: &str) -> Result<bool, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM version_switches WHERE client = ?1 AND ended_at IS NULL)",
        params![client],
        |row| row.get(0),
    )?)
}

fn release(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    client: &str,
) -> Result<Vec<String>, EngineError> {
    if holding(ctx, client)? {
        return Ok(Vec::new());
    }
    let waiting = ctx
        .tx
        .prepare(
            "SELECT s.id, EXISTS (SELECT 1 FROM session_inbox i WHERE i.session_id = s.id AND i.kind = 'resume') AS resume \
             FROM sessions s WHERE s.client = ?1 AND s.status IN ('ready', 'queued') ORDER BY resume DESC, s.id",
        )?
        .query_map(params![client], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (session_id, _) in &waiting {
        sessions::deliver(ctx, notes, effects, session_id)?;
    }
    for (session_id, _) in &waiting {
        sessions::settle(ctx, notes, effects, &sessions::load_session(ctx, session_id)?, "switch_ended", None)?;
    }
    Ok(waiting.into_iter().filter(|(_, resume)| *resume).map(|(session_id, _)| session_id).collect())
}

pub(crate) fn tick(_ctx: &mut Ctx<'_>, _ticked: &mut Ticked) -> Result<(), EngineError> {
    Ok(())
}

pub(crate) fn next_deadline(_conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(None)
}
