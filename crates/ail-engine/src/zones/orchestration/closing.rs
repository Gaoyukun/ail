use ail_config::{Permission, valid_name};
use ail_store::ReadConn;
use rusqlite::{OptionalExtension, Statement, params};
use serde_json::{Value, json};

use super::chain::At;
use super::materialize::{self, fault_noted};
use super::{OrchestrationReply, dispatch};
use crate::command::{Actor, Effect, Outcome, Reply};
use crate::engine::{Ctx, Ticked, require};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{InspectFailure, Inspection, Note, Refs, TurnInspect, record};
use crate::zones::worktree::{self, Located, SPEC_DIR, SPEC_WRITE_DENIED, Settled, WORKTREE_DIRTY, touches_spec};

pub const CLOSING_TIMEOUT_MS: i64 = 600_000;
const GIT_ARCHIVE: &str = "git_archive";
const CLOSING_FAILED: &str = "closing_failed";
const CLOSING: &str = "workflow.closing";
const VERIFIED: &str = "workflow.verified_commit";
const TASK_TRAILER: &str = "Ail-Task";

pub(crate) struct Verified {
    commit: String,
    changed_paths: Vec<String>,
}

struct Facts {
    goal_id: String,
    project: String,
    title: String,
    task_id: Option<String>,
    git_archive: bool,
    state: String,
    closing_state: String,
    verified_commit: Option<String>,
    fault: Option<(String, String)>,
}

impl Facts {
    fn refs<'a>(&'a self, workflow_id: &'a str) -> Refs<'a> {
        Refs {
            goal: Some(&self.goal_id),
            project: Some(&self.project),
            workflow: Some(workflow_id),
            ..Refs::default()
        }
    }

    fn name(&self, workflow_id: &str) -> Result<&str, EngineError> {
        self.task_id.as_deref().ok_or_else(|| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("git_archive workflow {workflow_id} has no task to land its worktree under"),
            )
        })
    }
}

fn facts(ctx: &Ctx<'_>, workflow_id: &str) -> Result<Facts, EngineError> {
    ctx.tx
        .query_row(
            "SELECT goal_id, project, title, task_id, closing_mode, state, closing_state, verified_commit, fault_kind, fault_reason \
             FROM workflows WHERE id = ?1",
            params![workflow_id],
            |row| {
                let kind: Option<String> = row.get(8)?;
                let reason: Option<String> = row.get(9)?;
                Ok(Facts {
                    goal_id: row.get(0)?,
                    project: row.get(1)?,
                    title: row.get(2)?,
                    task_id: row.get(3)?,
                    git_archive: row.get::<_, String>(4)? == GIT_ARCHIVE,
                    state: row.get(5)?,
                    closing_state: row.get(6)?,
                    verified_commit: row.get(7)?,
                    fault: kind.zip(reason),
                })
            },
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no workflow {workflow_id}")))
}

pub(super) fn admit(
    ctx: &Ctx<'_>,
    git_archive: bool,
    project: &str,
    task_id: Option<&str>,
    replaces: Option<&str>,
) -> Result<(), EngineError> {
    let Some(task_id) = task_id.filter(|_| git_archive) else {
        return Ok(());
    };
    if !valid_name(task_id) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("task_id {task_id:?} names the worktree, so it must be 1-64 letters, digits, '.', '_' or '-' and must not start with '.'"),
        ));
    }
    match worktree::holder(ctx, project, task_id)? {
        Some((_, opener)) if replaces.is_some_and(|old| opener == format!("workflow {old}")) => Ok(()),
        Some((open, opener)) => Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("worktree {task_id} of project {project} is already open (worktree {open}, held by {opener}); a workflow owns exactly one worktree"),
        )),
        None => Ok(()),
    }
}

pub(super) fn ready(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, workflow_id: &str) -> Result<bool, EngineError> {
    let facts = facts(ctx, workflow_id)?;
    if !facts.git_archive {
        return Ok(true);
    }
    match worktree::managed(ctx, workflow_id)? {
        Some(located) => Ok(worktree::added_path(ctx, &located)?.is_some()),
        None => {
            let name = facts.task_id.as_deref().unwrap_or(workflow_id);
            effects.push(worktree::request_add(ctx, workflow_id, &facts.project, name, facts.task_id.as_deref())?);
            Ok(false)
        }
    }
}

pub(super) fn node_dir(ctx: &Ctx<'_>, workflow_id: &str) -> Result<Option<String>, EngineError> {
    if !facts(ctx, workflow_id)?.git_archive {
        return Ok(None);
    }
    let located = worktree::managed(ctx, workflow_id)?.ok_or_else(|| {
        EngineError::new(
            NOT_FOUND,
            format!("git_archive workflow {workflow_id} has no open worktree to run its nodes in"),
        )
    })?;
    let path = worktree::added_path(ctx, &located)?.ok_or_else(|| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("worktree {} of workflow {workflow_id} is still being created", located.name),
        )
    })?;
    Ok(Some(path))
}

pub(crate) fn turn_inspect(ctx: &Ctx<'_>, workflow_id: Option<&str>) -> Result<Option<TurnInspect>, EngineError> {
    let Some(workflow_id) = workflow_id else {
        return Ok(None);
    };
    if !facts(ctx, workflow_id)?.git_archive {
        return Ok(None);
    }
    Ok(worktree::managed(ctx, workflow_id)?.map(|located| TurnInspect {
        client: located.client,
        worktree_id: located.worktree_id,
        project: located.project,
        name: located.name,
        base: located.target,
    }))
}

fn holds_spec_write(ctx: &Ctx<'_>, sql: &str, id: &str) -> Result<bool, EngineError> {
    let mut statement = ctx.tx.prepare(sql)?;
    let rows = statement.query_map(params![id], |row| row.get::<_, String>(0))?;
    for row in rows {
        let text = row?;
        let permissions: Vec<String> = serde_json::from_str(&text).map_err(|e| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("permissions {text:?} kept for {id} are not a JSON list: {e}"),
            )
        })?;
        if permissions.iter().any(|name| name == Permission::SpecWrite.name()) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn delivery_gate(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    at: &At<'_>,
    report: Option<&Value>,
    inspected: Option<&Result<Inspection, InspectFailure>>,
) -> Result<Option<Verified>, EngineError> {
    let Some(due) = turn_inspect(ctx, Some(at.workflow_id))? else {
        return Ok(None);
    };
    let inspection = match inspected {
        None => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!(
                    "the turn of session {} ended without the inspection of worktree {} it was due; a done report needs it",
                    at.session_id, due.name
                ),
            ));
        }
        Some(Err(failure)) => {
            return Err(EngineError::new(
                &failure.code,
                format!("inspecting worktree {} at the end of the turn failed: {}", due.name, failure.message),
            ));
        }
        Some(Ok(inspection)) => inspection,
    };
    if let Some(path) = inspection.changed_paths.iter().find(|path| touches_spec(path))
        && !holds_spec_write(ctx, "SELECT permissions FROM sessions WHERE id = ?1", at.session_id)?
    {
        return Err(EngineError::new(
            SPEC_WRITE_DENIED,
            format!(
                "worktree {} changes {path} under {SPEC_DIR}; node {} delivers it only with the spec_write permission",
                due.name, at.node_id
            ),
        ));
    }
    if report.and_then(|report| report.get("verdict")).and_then(Value::as_str) != Some("pass") {
        return Ok(None);
    }
    if !inspection.clean {
        notes.push(Note::VerifiedCommit {
            workflow_id: at.workflow_id.to_string(),
            node_id: at.node_id.to_string(),
            commit: inspection.head.clone(),
            ok: false,
        });
        return Err(EngineError::new(
            WORKTREE_DIRTY,
            format!(
                "node {} passes worktree {} with uncommitted changes at {}; commit or drop them before passing",
                at.node_id, due.name, inspection.head
            ),
        ));
    }
    Ok(Some(Verified {
        commit: inspection.head.clone(),
        changed_paths: inspection.changed_paths.clone(),
    }))
}

pub(crate) fn verified(ctx: &Ctx<'_>, notes: &mut Vec<Note>, at: &At<'_>, verified: Verified) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE workflows SET verified_commit = ?2 WHERE id = ?1",
        params![at.workflow_id, verified.commit],
    )?;
    notes.push(Note::VerifiedCommit {
        workflow_id: at.workflow_id.to_string(),
        node_id: at.node_id.to_string(),
        commit: verified.commit.clone(),
        ok: true,
    });
    let facts = facts(ctx, at.workflow_id)?;
    record(
        ctx,
        VERIFIED,
        facts.refs(at.workflow_id),
        &format!("node {} passed commit {}", at.node_id, verified.commit),
        json!({ "node_id": at.node_id, "commit": verified.commit, "changed_paths": verified.changed_paths }),
    )
}

fn closing_noted(ctx: &Ctx<'_>, notes: &mut Vec<Note>, workflow_id: &str, closing_state: &str, detail: Value) -> Result<(), EngineError> {
    let facts = facts(ctx, workflow_id)?;
    notes.push(Note::WorkflowClosing {
        workflow_id: workflow_id.to_string(),
        closing_state: closing_state.to_string(),
    });
    let mut detail = detail;
    detail["closing_state"] = json!(closing_state);
    record(
        ctx,
        CLOSING,
        facts.refs(workflow_id),
        &format!("workflow {workflow_id} closing {closing_state}"),
        detail,
    )
}

fn fail(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, workflow_id: &str, reason: &str) -> Result<(), EngineError> {
    materialize::settle(ctx, notes, effects, workflow_id, CLOSING_FAILED, Some((CLOSING_FAILED, reason)))
}

fn rejected(notes: &mut Vec<Note>, project: &str, name: &str, code: &str, message: &str) {
    notes.push(Note::WorktreeRejected {
        project: project.to_string(),
        name: name.to_string(),
        code: code.to_string(),
        message: message.to_string(),
    });
}

fn spec_change(ctx: &Ctx<'_>, workflow_id: &str, commit: &str) -> Result<Option<String>, EngineError> {
    let detail: Option<String> = ctx
        .tx
        .query_row(
            "SELECT detail FROM journal WHERE kind = ?1 AND workflow_id = ?2 ORDER BY id DESC LIMIT 1",
            params![VERIFIED, workflow_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let detail: Value = match detail {
        Some(text) => serde_json::from_str(&text).map_err(|e| {
            EngineError::new(INVALID_ARGUMENT, format!("the {VERIFIED} record of workflow {workflow_id} is not JSON: {e}"))
        })?,
        None => {
            return Err(EngineError::new(
                NOT_FOUND,
                format!("workflow {workflow_id} keeps verified commit {commit} without a {VERIFIED} record"),
            ));
        }
    };
    if detail["commit"] != json!(commit) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("workflow {workflow_id} keeps verified commit {commit}, and its last {VERIFIED} record is {detail}"),
        ));
    }
    let paths: Vec<String> = serde_json::from_value(detail["changed_paths"].clone()).map_err(|e| {
        EngineError::new(INVALID_ARGUMENT, format!("the {VERIFIED} record of workflow {workflow_id} has no path list: {e}"))
    })?;
    Ok(paths.into_iter().find(|path| touches_spec(path)))
}

pub(crate) fn begin(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, workflow_id: &str, trigger: &str) -> Result<(), EngineError> {
    closing_noted(ctx, notes, workflow_id, "running", json!({ "trigger": trigger }))?;
    let facts = facts(ctx, workflow_id)?;
    let name = facts.name(workflow_id)?;
    let Some(located) = worktree::managed(ctx, workflow_id)? else {
        let reason = match worktree::holder(ctx, &facts.project, name)? {
            Some((open, opener)) => {
                let message = format!(
                    "worktree {name} of project {} is worktree {open}, held by {opener}; the closing of workflow {workflow_id} lands only its own worktree",
                    facts.project
                );
                rejected(notes, &facts.project, name, AUTHZ_DENIED, &message);
                message
            }
            None => format!("workflow {workflow_id} has no open worktree to land"),
        };
        return fail(ctx, notes, effects, workflow_id, &reason);
    };
    let Some(expected) = facts.verified_commit.as_deref() else {
        let reason = format!("no gate node of workflow {workflow_id} passed a verified commit to land");
        return fail(ctx, notes, effects, workflow_id, &reason);
    };
    if let Some(path) = spec_change(ctx, workflow_id, expected)?
        && !holds_spec_write(ctx, "SELECT permissions FROM sessions WHERE workflow_id = ?1", workflow_id)?
    {
        let message = format!(
            "worktree {name} changes {path} under {SPEC_DIR}, and no session of workflow {workflow_id} holds spec_write"
        );
        rejected(notes, &facts.project, name, SPEC_WRITE_DENIED, &message);
        return fail(ctx, notes, effects, workflow_id, &format!("{SPEC_WRITE_DENIED}: {message}"));
    }
    let message = format!("{}\n\n{TASK_TRAILER}: {name}", facts.title);
    effects.push(worktree::request_land(ctx, &located, workflow_id, expected, &message)?);
    Ok(())
}

pub(crate) fn halted(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    workflow_id: &str,
    closing_state: &str,
    replaced: bool,
) -> Result<(), EngineError> {
    if closing_state == "running" {
        ctx.tx.execute(
            "UPDATE workflows SET closing_state = 'none' WHERE id = ?1",
            params![workflow_id],
        )?;
        closing_noted(ctx, notes, workflow_id, "none", json!({ "trigger": "terminated" }))?;
    }
    if replaced {
        return Ok(());
    }
    if let Some(located) = worktree::managed(ctx, workflow_id)? {
        effects.push(worktree::request_discard(ctx, &located, workflow_id)?);
    }
    Ok(())
}

pub(crate) fn closing_settled(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    located: &Located,
    workflow_id: &str,
    settled: &Settled,
) -> Result<(), EngineError> {
    let facts = facts(ctx, workflow_id)?;
    if facts.state == "terminated" {
        return Ok(());
    }
    match settled {
        Settled::Added { .. } => {
            let opened: bool = ctx.tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM sessions WHERE workflow_id = ?1)",
                params![workflow_id],
                |row| row.get(0),
            )?;
            if opened {
                return Ok(());
            }
            dispatch::start(ctx, notes, effects, workflow_id, "worktree_ready").map(drop)
        }
        Settled::AddFailed { code, message } => {
            let reason = format!("creating worktree {} failed: {code}: {message}", located.name);
            fail(ctx, notes, effects, workflow_id, &reason)
        }
        Settled::Landed { commit } => {
            if facts.closing_state != "running" {
                return Ok(());
            }
            if let Some((kind, reason)) = &facts.fault {
                ctx.tx.execute(
                    "UPDATE workflows SET fault_kind = NULL, fault_reason = NULL, fault_at = NULL WHERE id = ?1",
                    params![workflow_id],
                )?;
                fault_noted(ctx, notes, workflow_id, kind, reason, "cleared")?;
            }
            ctx.tx.execute(
                "UPDATE workflows SET closing_state = 'done' WHERE id = ?1",
                params![workflow_id],
            )?;
            closing_noted(ctx, notes, workflow_id, "done", json!({ "commit": commit, "worktree_id": located.worktree_id }))?;
            materialize::settle(ctx, notes, effects, workflow_id, "closing_done", None)
        }
        Settled::LandFailed { code, message } => {
            rejected(notes, &located.project, &located.name, code, message);
            if facts.closing_state != "running" || facts.fault.is_some() {
                return Ok(());
            }
            let reason = format!("landing worktree {} failed: {code}: {message}", located.name);
            fail(ctx, notes, effects, workflow_id, &reason)
        }
        Settled::Dropped | Settled::Inspected { .. } => Ok(()),
    }
}

pub(super) fn retry(ctx: &Ctx<'_>, actor: &Actor, workflow_id: &str) -> Result<Outcome, EngineError> {
    require(actor, &Actor::Human, "retry a closing")?;
    let facts = facts(ctx, workflow_id)?;
    let Some((CLOSING_FAILED, reason)) = facts.fault.as_ref().map(|(kind, reason)| (kind.as_str(), reason.as_str())) else {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "workflow {workflow_id} is {} with fault {:?}; only a closing_failed workflow retries its closing",
                facts.state, facts.fault
            ),
        ));
    };
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    ctx.tx.execute(
        "UPDATE workflows SET fault_kind = NULL, fault_reason = NULL, fault_at = NULL WHERE id = ?1",
        params![workflow_id],
    )?;
    fault_noted(ctx, &mut notes, workflow_id, CLOSING_FAILED, reason, "cleared")?;
    if facts.closing_state == "running" {
        begin(ctx, &mut notes, &mut effects, workflow_id, "retry_closing")?;
    } else {
        dispatch::start(ctx, &mut notes, &mut effects, workflow_id, "retry_closing")?;
    }
    materialize::settle(ctx, &mut notes, &mut effects, workflow_id, "retry_closing", None)?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Settled { notes }),
        effects,
    ))
}

const CLOSINGS: &str = "SELECT w.id, MAX(j.at) FROM workflows w JOIN journal j ON j.workflow_id = w.id AND j.kind = ?1 \
     WHERE w.closing_state = 'running' AND w.fault_kind IS NULL AND w.state <> 'terminated' GROUP BY w.id ORDER BY w.id";

fn closings(mut statement: Statement<'_>) -> Result<Vec<(String, i64)>, EngineError> {
    Ok(statement
        .query_map(params![CLOSING], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?)
}

pub(crate) fn tick(ctx: &Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let now = ctx.clock.now_ms();
    for (workflow_id, started) in closings(ctx.tx.prepare(CLOSINGS)?)? {
        if started + CLOSING_TIMEOUT_MS > now {
            continue;
        }
        let reason = format!("closing timed out after {} s", CLOSING_TIMEOUT_MS / 1000);
        if let Some(located) = worktree::managed(ctx, &workflow_id)? {
            worktree::land_abandoned(ctx, &located, &reason)?;
        }
        fail(ctx, &mut ticked.notes, &mut ticked.effects, &workflow_id, &reason)?;
    }
    Ok(())
}

pub(crate) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(closings(conn.prepare(CLOSINGS)?)?.into_iter().map(|(_, started)| started + CLOSING_TIMEOUT_MS).min())
}

pub(crate) fn recover(ctx: &Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let owners = ctx
        .tx
        .prepare("SELECT workflow_id FROM worktrees WHERE state = 'active' AND workflow_id IS NOT NULL ORDER BY id")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for workflow_id in owners {
        if let Some(located) = worktree::managed(ctx, &workflow_id)?
            && let Some(effect) = worktree::in_flight(ctx, &located)?
        {
            ticked.effects.push(effect);
        }
    }
    Ok(())
}
