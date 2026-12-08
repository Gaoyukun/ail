use ail_config::valid_name;
use ail_store::{ReadConn, StoreError};
use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};
use serde_json::{Value, json};

use crate::command::{Actor, Effect, EffectAction, Outcome, Reply};
use crate::engine::{Ctx, Ticked, journal};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::orchestration;
use crate::zones::sessions::Note;

pub const WORKTREES_DIR: &str = ".worktrees";
pub const BRANCH_PREFIX: &str = "ail/";
pub const SPEC_DIR: &str = ".ail/spec/";
pub const SPEC_WRITE_DENIED: &str = "SPEC_WRITE_DENIED";
pub const WORKTREE_DIRTY: &str = "WORKTREE_DIRTY";
const ADD_REQUESTED: &str = "worktree.add_requested";
const ADDED: &str = "worktree.added";
const LAND_REQUESTED: &str = "worktree.land_requested";
const LAND_FAILED: &str = "worktree.land_failed";
const DROP_REQUESTED: &str = "worktree.drop_requested";
const OPENER: &str = "COALESCE('workflow ' || w.workflow_id, 'session ' || w.session_id)";

pub fn touches_spec(path: &str) -> bool {
    path.get(..SPEC_DIR.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(SPEC_DIR))
}

pub fn inspect_effect_id(turn_id: &str) -> String {
    format!("fx_worktree_inspect_{turn_id}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeCommand {
    Start {
        project: String,
        name: String,
    },
    Finish {
        project: Option<String>,
        name: String,
    },
    Land {
        worktree_id: i64,
        expected_head: String,
        message: String,
    },
    Drop {
        project: Option<String>,
        name: String,
    },
    Settle {
        worktree_id: i64,
        settled: Settled,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    Added { path: String, branch: String, base: String },
    AddFailed { code: String, message: String },
    Inspected { head: String, clean: bool, changed_paths: Vec<String> },
    Landed { commit: String },
    LandFailed { code: String, message: String },
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub worktree_id: i64,
    pub attempt: i64,
    pub project: String,
    pub client: String,
    pub name: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeReply {
    Started(Located),
    Finishing {
        located: Located,
        requested_head: Option<String>,
    },
    Landing(Located),
    Dropping(Located),
    Settled {
        notes: Vec<Note>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeEffect {
    Add {
        worktree_id: i64,
        project: String,
        name: String,
        base: String,
    },
    Inspect {
        worktree_id: i64,
        project: String,
        name: String,
        base: String,
    },
    Land {
        worktree_id: i64,
        project: String,
        name: String,
        target: String,
        expected_head: String,
        message: String,
    },
    Discard {
        worktree_id: i64,
        project: String,
        name: String,
    },
}

pub(crate) fn apply(
    ctx: &mut Ctx<'_>,
    actor: Actor,
    command: WorktreeCommand,
) -> Result<Outcome, EngineError> {
    match (actor, command) {
        (Actor::Client(client), WorktreeCommand::Settle { worktree_id, settled }) => {
            settle(ctx, &client, worktree_id, settled)
        }
        (Actor::Session(session), WorktreeCommand::Start { project, name }) => start(ctx, &session, project, name),
        (Actor::Session(session), WorktreeCommand::Finish { project, name }) => finish(ctx, &session, project, name),
        (
            Actor::Session(session),
            WorktreeCommand::Land {
                worktree_id,
                expected_head,
                message,
            },
        ) => land(ctx, &session, worktree_id, expected_head, message),
        (Actor::Session(session), WorktreeCommand::Drop { project, name }) => discard(ctx, &session, project, name),
        (actor, WorktreeCommand::Settle { .. }) => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("{actor:?} cannot report a worktree result; only its client does"),
        )),
        (actor, _) => Err(EngineError::new(AUTHZ_DENIED, format!("{actor:?} cannot use the worktree tool"))),
    }
}

fn effect(located: &Located, op: &str, action: WorktreeEffect) -> Effect {
    Effect {
        id: format!("fx_worktree_{op}_{}", located.attempt),
        client: located.client.clone(),
        action: EffectAction::Worktree(action),
    }
}

fn session_exists(tx: &Transaction<'_>, session: &str) -> Result<(), EngineError> {
    let known: Option<i64> = tx
        .query_row("SELECT 1 FROM sessions WHERE id = ?1", params![session], |row| row.get(0))
        .optional()?;
    match known {
        Some(_) => Ok(()),
        None => Err(EngineError::new(NOT_FOUND, format!("no session {session:?}"))),
    }
}

fn start(ctx: &mut Ctx<'_>, session: &str, project: String, name: String) -> Result<Outcome, EngineError> {
    if !valid_name(&name) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("worktree name {name:?} must be 1-64 letters, digits, '.', '_' or '-' and must not start with '.'"),
        ));
    }
    session_exists(ctx.tx, session)?;
    let placed: Option<(String, String, bool)> = ctx
        .tx
        .query_row(
            "SELECT client, default_branch, archived FROM projects WHERE name = ?1",
            params![project],
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? == 1)),
        )
        .optional()?;
    let Some((client, target, archived)) = placed else {
        return Err(EngineError::new(NOT_FOUND, format!("no project {project:?}")));
    };
    if archived {
        return Err(EngineError::new(INVALID_ARGUMENT, format!("project {project} is archived")));
    }
    let path = format!("{WORKTREES_DIR}/{name}/{project}");
    let active: Option<i64> = ctx
        .tx
        .query_row(
            "SELECT id FROM worktrees WHERE client = ?1 AND path = ?2 AND state = 'active'",
            params![client, path],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(open) = active {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("worktree {name} of project {project} is already open (worktree {open})"),
        ));
    }
    ctx.tx.execute(
        "INSERT INTO worktrees (client, path, project, branch, workflow_id, session_id, task_id, state, merged_commit, created_at, closed_at) \
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, NULL, 'active', NULL, ?6, NULL)",
        params![client, path, project, format!("{BRANCH_PREFIX}{name}"), session, ctx.clock.now_ms()],
    )?;
    let worktree_id = ctx.tx.last_insert_rowid();
    let attempt = journal(
        ctx,
        "worktree.started",
        Some(&project),
        Some(&client),
        "worktree started",
        json!({ "worktree_id": worktree_id, "name": name, "session_id": session }),
    )?;
    let located = Located {
        worktree_id,
        attempt,
        project: project.clone(),
        client,
        name: name.clone(),
        target: target.clone(),
    };
    let add = effect(
        &located,
        "add",
        WorktreeEffect::Add {
            worktree_id,
            project,
            name,
            base: target,
        },
    );
    Ok(Outcome::with_effects(Reply::Worktree(WorktreeReply::Started(located)), vec![add]))
}

fn owned(located: Located, opener: &str, session: &str) -> Result<Located, EngineError> {
    if opener == format!("session {session}") {
        return Ok(located);
    }
    Err(EngineError::new(
        AUTHZ_DENIED,
        format!(
            "worktree {} of project {} was opened by {opener}; session {session} may finish or drop only the worktrees it started",
            located.name, located.project
        ),
    )
    .with_details(json!({ "project": located.project, "name": located.name })))
}

fn locate(ctx: &Ctx<'_>, session: &str, project: Option<String>, name: &str) -> Result<Located, EngineError> {
    let branch = format!("{BRANCH_PREFIX}{name}");
    let mut statement = ctx.tx.prepare(&format!(
        "SELECT w.id, w.project, w.client, p.default_branch, {OPENER} FROM worktrees w JOIN projects p ON p.name = w.project \
         WHERE w.state = 'active' AND w.branch = ?1 AND (?2 IS NULL OR w.project = ?2) ORDER BY w.project"
    ))?;
    let mut found = statement
        .query_map(params![branch, project], |row| {
            let located = Located {
                worktree_id: row.get(0)?,
                attempt: 0,
                project: row.get(1)?,
                client: row.get(2)?,
                name: name.to_string(),
                target: row.get(3)?,
            };
            Ok((located, row.get::<_, String>(4)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    match found.len() {
        0 => Err(EngineError::new(
            NOT_FOUND,
            match project {
                Some(project) => format!("no open worktree {name} in project {project}"),
                None => format!("no open worktree {name}"),
            },
        )),
        1 => {
            let (located, opener) = found.remove(0);
            owned(located, &opener, session)
        }
        _ => Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "worktree {name} is open in projects {}; name the project",
                found.iter().map(|(w, _)| w.project.as_str()).collect::<Vec<_>>().join(", ")
            ),
        )),
    }
}

struct Logged {
    id: i64,
    kind: String,
    detail: Value,
}

impl Logged {
    fn malformed(&self, message: String) -> EngineError {
        StoreError::Io {
            context: format!("journal row {} ({})", self.id, self.kind),
            message,
        }
        .into()
    }

    fn text(&self, key: &str) -> Result<String, EngineError> {
        self.detail[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| self.malformed(format!("detail {} has no {key}", self.detail)))
    }
}

fn latest(ctx: &Ctx<'_>, located: &Located, kinds: &[&str]) -> Result<Option<Logged>, EngineError> {
    let marks = vec!["?"; kinds.len()].join(", ");
    let mut statement = ctx.tx.prepare(&format!(
        "SELECT id, kind, detail FROM journal WHERE project = ? AND kind IN ({marks}) ORDER BY id DESC"
    ))?;
    let values = std::iter::once(located.project.as_str()).chain(kinds.iter().copied());
    let rows = statement.query_map(params_from_iter(values), |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?))
    })?;
    for row in rows {
        let (id, kind, detail) = row?;
        let mut logged = Logged {
            id,
            kind,
            detail: Value::Null,
        };
        let Some(detail) = detail else {
            return Err(logged.malformed("the row has no detail".to_string()));
        };
        logged.detail = serde_json::from_str(&detail).map_err(|e| logged.malformed(e.to_string()))?;
        if logged.detail["worktree_id"] == json!(located.worktree_id) {
            return Ok(Some(logged));
        }
    }
    Ok(None)
}

fn requested_head(ctx: &Ctx<'_>, located: &Located) -> Result<Option<String>, EngineError> {
    latest(ctx, located, &[LAND_REQUESTED])?
        .map(|logged| logged.text("expected_head"))
        .transpose()
}

fn located_row(worktree_id: i64, project: String, client: String, branch: &str, target: String) -> Result<Located, EngineError> {
    let Some(name) = branch.strip_prefix(BRANCH_PREFIX) else {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("worktree {worktree_id} is on branch {branch}, outside {BRANCH_PREFIX}"),
        ));
    };
    Ok(Located {
        worktree_id,
        attempt: 0,
        name: name.to_string(),
        project,
        client,
        target,
    })
}

pub(crate) fn managed(ctx: &Ctx<'_>, workflow_id: &str) -> Result<Option<Located>, EngineError> {
    let row: Option<(i64, String, String, String, String)> = ctx
        .tx
        .query_row(
            "SELECT w.id, w.project, w.client, w.branch, p.default_branch FROM worktrees w \
             JOIN projects p ON p.name = w.project WHERE w.workflow_id = ?1 AND w.state = 'active'",
            params![workflow_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()?;
    row.map(|(worktree_id, project, client, branch, target)| located_row(worktree_id, project, client, &branch, target))
        .transpose()
}

pub(crate) fn holder(ctx: &Ctx<'_>, project: &str, name: &str) -> Result<Option<(i64, String)>, EngineError> {
    Ok(ctx
        .tx
        .query_row(
            &format!("SELECT w.id, {OPENER} FROM worktrees w WHERE w.project = ?1 AND w.branch = ?2 AND w.state = 'active'"),
            params![project, format!("{BRANCH_PREFIX}{name}")],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(crate) fn request_add(
    ctx: &Ctx<'_>,
    workflow_id: &str,
    project: &str,
    name: &str,
    task_id: Option<&str>,
) -> Result<Effect, EngineError> {
    if let Some((open, opener)) = holder(ctx, project, name)? {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("worktree {name} of project {project} is already open (worktree {open}, held by {opener}); a workflow owns exactly one worktree"),
        ));
    }
    let (client, target): (String, String) = ctx.tx.query_row(
        "SELECT client, default_branch FROM projects WHERE name = ?1",
        params![project],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    ctx.tx.execute(
        "INSERT INTO worktrees (client, path, project, branch, workflow_id, session_id, task_id, state, merged_commit, created_at, closed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, 'active', NULL, ?7, NULL)",
        params![
            client,
            format!("{WORKTREES_DIR}/{name}/{project}"),
            project,
            format!("{BRANCH_PREFIX}{name}"),
            workflow_id,
            task_id,
            ctx.clock.now_ms()
        ],
    )?;
    let worktree_id = ctx.tx.last_insert_rowid();
    let attempt = journal(
        ctx,
        ADD_REQUESTED,
        Some(project),
        Some(&client),
        "worktree requested for a workflow",
        json!({ "worktree_id": worktree_id, "name": name, "workflow_id": workflow_id }),
    )?;
    let located = Located {
        worktree_id,
        attempt,
        project: project.to_string(),
        client,
        name: name.to_string(),
        target: target.clone(),
    };
    Ok(add_effect(&located, target))
}

fn add_effect(located: &Located, base: String) -> Effect {
    effect(
        located,
        "add",
        WorktreeEffect::Add {
            worktree_id: located.worktree_id,
            project: located.project.clone(),
            name: located.name.clone(),
            base,
        },
    )
}

fn land_effect(located: &Located, expected_head: String, message: String) -> Effect {
    effect(
        located,
        "land",
        WorktreeEffect::Land {
            worktree_id: located.worktree_id,
            project: located.project.clone(),
            name: located.name.clone(),
            target: located.target.clone(),
            expected_head,
            message,
        },
    )
}

fn discard_effect(located: &Located) -> Effect {
    effect(
        located,
        "discard",
        WorktreeEffect::Discard {
            worktree_id: located.worktree_id,
            project: located.project.clone(),
            name: located.name.clone(),
        },
    )
}

pub(crate) fn request_land(
    ctx: &Ctx<'_>,
    located: &Located,
    workflow_id: &str,
    expected_head: &str,
    message: &str,
) -> Result<Effect, EngineError> {
    let mut located = located.clone();
    located.attempt = journal(
        ctx,
        LAND_REQUESTED,
        Some(&located.project),
        Some(&located.client),
        "worktree landing requested by the closing",
        json!({
            "worktree_id": located.worktree_id,
            "name": located.name,
            "workflow_id": workflow_id,
            "expected_head": expected_head,
            "message": message,
        }),
    )?;
    Ok(land_effect(&located, expected_head.to_string(), message.to_string()))
}

pub(crate) fn request_discard(ctx: &Ctx<'_>, located: &Located, workflow_id: &str) -> Result<Effect, EngineError> {
    let mut located = located.clone();
    located.attempt = journal(
        ctx,
        DROP_REQUESTED,
        Some(&located.project),
        Some(&located.client),
        "worktree drop requested for an ended workflow",
        json!({ "worktree_id": located.worktree_id, "name": located.name, "workflow_id": workflow_id }),
    )?;
    Ok(discard_effect(&located))
}

pub(crate) fn land_abandoned(ctx: &Ctx<'_>, located: &Located, reason: &str) -> Result<(), EngineError> {
    journal(
        ctx,
        LAND_FAILED,
        Some(&located.project),
        Some(&located.client),
        "worktree landing abandoned",
        json!({ "worktree_id": located.worktree_id, "name": located.name, "reason": reason }),
    )
    .map(drop)
}

pub(crate) fn added_path(ctx: &Ctx<'_>, located: &Located) -> Result<Option<String>, EngineError> {
    latest(ctx, located, &[ADDED])?.map(|logged| logged.text("path")).transpose()
}

pub(crate) fn in_flight(ctx: &Ctx<'_>, located: &Located) -> Result<Option<Effect>, EngineError> {
    let Some(logged) = latest(ctx, located, &[ADD_REQUESTED, ADDED, LAND_REQUESTED, LAND_FAILED, DROP_REQUESTED])? else {
        return Ok(None);
    };
    let mut located = located.clone();
    located.attempt = logged.id;
    Ok(match logged.kind.as_str() {
        ADD_REQUESTED => Some(add_effect(&located, located.target.clone())),
        LAND_REQUESTED => Some(land_effect(&located, logged.text("expected_head")?, logged.text("message")?)),
        DROP_REQUESTED => Some(discard_effect(&located)),
        _ => None,
    })
}

fn finish(ctx: &mut Ctx<'_>, session: &str, project: Option<String>, name: String) -> Result<Outcome, EngineError> {
    let mut located = locate(ctx, session, project, &name)?;
    let requested_head = requested_head(ctx, &located)?;
    located.attempt = journal(
        ctx,
        "worktree.finish_requested",
        Some(&located.project),
        Some(&located.client),
        "worktree finish requested",
        json!({ "worktree_id": located.worktree_id, "name": name, "session_id": session }),
    )?;
    let inspect = effect(
        &located,
        "inspect",
        WorktreeEffect::Inspect {
            worktree_id: located.worktree_id,
            project: located.project.clone(),
            name,
            base: located.target.clone(),
        },
    );
    let reply = WorktreeReply::Finishing {
        located,
        requested_head,
    };
    Ok(Outcome::with_effects(Reply::Worktree(reply), vec![inspect]))
}

fn active(ctx: &Ctx<'_>, worktree_id: i64) -> Result<(Located, String), EngineError> {
    let row: Option<(String, String, String, String, String)> = ctx
        .tx
        .query_row(
            &format!(
                "SELECT w.project, w.client, w.branch, p.default_branch, {OPENER} FROM worktrees w \
                 JOIN projects p ON p.name = w.project WHERE w.id = ?1 AND w.state = 'active'"
            ),
            params![worktree_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()?;
    let Some((project, client, branch, target, opener)) = row else {
        return Err(EngineError::new(NOT_FOUND, format!("worktree {worktree_id} is not open")));
    };
    Ok((located_row(worktree_id, project, client, &branch, target)?, opener))
}

fn land(
    ctx: &mut Ctx<'_>,
    session: &str,
    worktree_id: i64,
    expected_head: String,
    message: String,
) -> Result<Outcome, EngineError> {
    let (located, opener) = active(ctx, worktree_id)?;
    let mut located = owned(located, &opener, session)?;
    located.attempt = journal(
        ctx,
        LAND_REQUESTED,
        Some(&located.project),
        Some(&located.client),
        "worktree landing requested",
        json!({
            "worktree_id": worktree_id,
            "name": located.name,
            "session_id": session,
            "expected_head": expected_head,
        }),
    )?;
    let land = effect(
        &located,
        "land",
        WorktreeEffect::Land {
            worktree_id,
            project: located.project.clone(),
            name: located.name.clone(),
            target: located.target.clone(),
            expected_head,
            message,
        },
    );
    Ok(Outcome::with_effects(Reply::Worktree(WorktreeReply::Landing(located)), vec![land]))
}

fn discard(ctx: &mut Ctx<'_>, session: &str, project: Option<String>, name: String) -> Result<Outcome, EngineError> {
    let mut located = locate(ctx, session, project, &name)?;
    located.attempt = journal(
        ctx,
        "worktree.drop_requested",
        Some(&located.project),
        Some(&located.client),
        "worktree drop requested",
        json!({ "worktree_id": located.worktree_id, "name": name, "session_id": session }),
    )?;
    let discard = effect(
        &located,
        "discard",
        WorktreeEffect::Discard {
            worktree_id: located.worktree_id,
            project: located.project.clone(),
            name,
        },
    );
    Ok(Outcome::with_effects(Reply::Worktree(WorktreeReply::Dropping(located)), vec![discard]))
}

fn settle(ctx: &mut Ctx<'_>, client: &str, worktree_id: i64, settled: Settled) -> Result<Outcome, EngineError> {
    let (located, _) = active(ctx, worktree_id)?;
    if located.client != client {
        return Err(EngineError::new(
            AUTHZ_DENIED,
            format!("worktree {worktree_id} lives on {}, not on {client}", located.client),
        ));
    }
    let owner: Option<String> = ctx.tx.query_row(
        "SELECT workflow_id FROM worktrees WHERE id = ?1",
        params![worktree_id],
        |row| row.get(0),
    )?;
    let reported = |what: &str| {
        Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("worktree {worktree_id}: {what} answers the call that asked for it and is not settled for a session's worktree"),
        ))
    };
    match (&settled, &owner) {
        (Settled::Inspected { .. }, _) => return reported("an inspection"),
        (Settled::Added { .. }, None) => return reported("a created worktree"),
        (Settled::LandFailed { .. }, None) => return reported("a failed landing"),
        _ => {}
    }
    let now = ctx.clock.now_ms();
    let (kind, summary, detail) = match &settled {
        Settled::Inspected { .. } => unreachable!("inspections are refused above"),
        Settled::Added { path, branch, base } => (
            ADDED,
            "worktree created for a workflow",
            json!({ "path": path, "branch": branch, "base": base }),
        ),
        Settled::LandFailed { code, message } => (
            LAND_FAILED,
            "worktree landing failed",
            json!({ "code": code, "message": message }),
        ),
        Settled::AddFailed { code, message } => {
            ctx.tx.execute(
                "UPDATE worktrees SET state = 'dropped', closed_at = ?2 WHERE id = ?1",
                params![worktree_id, now],
            )?;
            ("worktree.add_failed", "worktree could not be created", json!({ "code": code, "message": message }))
        }
        Settled::Landed { commit } => {
            ctx.tx.execute(
                "UPDATE worktrees SET state = 'merged', merged_commit = ?2, closed_at = ?3 WHERE id = ?1",
                params![worktree_id, commit, now],
            )?;
            ("worktree.landed", "worktree landed as one squash commit", json!({ "commit": commit }))
        }
        Settled::Dropped => {
            ctx.tx.execute(
                "UPDATE worktrees SET state = 'dropped', closed_at = ?2 WHERE id = ?1",
                params![worktree_id, now],
            )?;
            ("worktree.dropped", "worktree dropped", json!({}))
        }
    };
    let mut detail = detail;
    detail["worktree_id"] = json!(worktree_id);
    detail["name"] = json!(located.name);
    journal(ctx, kind, Some(&located.project), Some(client), summary, detail)?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    if let Some(workflow_id) = owner {
        orchestration::closing_settled(ctx, &mut notes, &mut effects, &located, &workflow_id, &settled)?;
    }
    Ok(Outcome::with_effects(Reply::Worktree(WorktreeReply::Settled { notes }), effects))
}

pub(crate) fn tick(_ctx: &mut Ctx<'_>, _ticked: &mut Ticked) -> Result<(), EngineError> {
    Ok(())
}

pub(crate) fn next_deadline(_conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(None)
}