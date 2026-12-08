use std::sync::Arc;

use ail_config::{Catalog, CfgRecords, Official};
use ail_store::ReadConn;
use rusqlite::{Transaction, params};
use serde_json::Value;

use crate::clock::Clock;
use crate::command::{Actor, Command, Effect, Outcome, Query, Reply, View};
use crate::error::{AUTHZ_DENIED, EngineError};
use crate::zones::sessions::Note;
use crate::zones::telemetry::TtlCleanup;
use crate::zones::tools::machines::MachineDir;
use crate::zones::{
    clients, config, harness, link, orchestration, reports, sessions, telemetry, tools, web,
    worktree,
};

pub struct Ctx<'a> {
    pub tx: &'a Transaction<'a>,
    pub clock: &'a dyn Clock,
    pub official: &'a Official,
    pub cfg: &'a CfgRecords,
    pub catalog: Option<Arc<Catalog>>,
    pub online: &'a [MachineDir],
}

pub struct Engine;

#[derive(Default)]
pub(crate) struct Ticked {
    pub(crate) notes: Vec<Note>,
    pub(crate) effects: Vec<Effect>,
    pub(crate) cleaned: Vec<TtlCleanup>,
}

impl Engine {
    pub fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: Command) -> Result<Outcome, EngineError> {
        match command {
            Command::Link(command) => link::apply(ctx, actor, command),
            Command::Config(command) => config::apply(ctx, actor, command),
            Command::Web(command) => web::apply(ctx, actor, command),
            Command::Sessions(command) => sessions::apply(ctx, actor, command),
            Command::Orchestration(command) => orchestration::apply(ctx, actor, command),
            Command::Harness(command) => harness::apply(ctx, actor, command),
            Command::Tools(command) => tools::apply(ctx, actor, command),
            Command::Worktree(command) => worktree::apply(ctx, actor, command),
            Command::Reports(command) => reports::apply(ctx, actor, command),
            Command::Clients(command) => clients::apply(ctx, actor, command),
            Command::Telemetry(command) => telemetry::apply(ctx, actor, command),
        }
    }

    pub fn tick(ctx: &mut Ctx<'_>) -> Result<Outcome, EngineError> {
        let mut ticked = Ticked::default();
        link::tick(ctx, &mut ticked)?;
        config::tick(ctx, &mut ticked)?;
        web::tick(ctx, &mut ticked)?;
        sessions::tick(ctx, &mut ticked)?;
        orchestration::tick(ctx, &mut ticked)?;
        harness::tick(ctx, &mut ticked)?;
        tools::tick(ctx, &mut ticked)?;
        worktree::tick(ctx, &mut ticked)?;
        reports::tick(ctx, &mut ticked)?;
        clients::tick(ctx, &mut ticked)?;
        telemetry::tick(ctx, &mut ticked)?;
        Ok(Outcome::with_effects(
            Reply::Tick {
                notes: ticked.notes,
                cleaned: ticked.cleaned,
            },
            ticked.effects,
        ))
    }

    pub fn recover(ctx: &mut Ctx<'_>) -> Result<Outcome, EngineError> {
        let mut ticked = Ticked::default();
        orchestration::recover(ctx, &mut ticked)?;
        sessions::recover(ctx, ticked)
    }

    pub fn query(conn: &ReadConn<'_>, _actor: Actor, query: Query) -> Result<View, EngineError> {
        match query {
            Query::Orchestration(query) => orchestration::query(conn, query),
        }
    }

    pub fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
        let deadlines = [
            link::next_deadline(conn)?,
            config::next_deadline(conn)?,
            web::next_deadline(conn)?,
            sessions::next_deadline(conn)?,
            orchestration::next_deadline(conn)?,
            harness::next_deadline(conn)?,
            tools::next_deadline(conn)?,
            worktree::next_deadline(conn)?,
            reports::next_deadline(conn)?,
            clients::next_deadline(conn)?,
            telemetry::next_deadline(conn)?,
        ];
        Ok(deadlines.into_iter().flatten().min())
    }
}

pub(crate) fn require(actor: &Actor, want: &Actor, what: &str) -> Result<(), EngineError> {
    if actor == want {
        Ok(())
    } else {
        Err(EngineError::new(AUTHZ_DENIED, format!("{actor:?} cannot {what}")))
    }
}

pub(crate) fn journal(
    ctx: &Ctx<'_>,
    kind: &str,
    project: Option<&str>,
    client: Option<&str>,
    summary: &str,
    detail: Value,
) -> Result<i64, EngineError> {
    ctx.tx.execute(
        "INSERT INTO journal (at, kind, project, client, summary, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![ctx.clock.now_ms(), kind, project, client, summary, detail.to_string()],
    )?;
    Ok(ctx.tx.last_insert_rowid())
}
