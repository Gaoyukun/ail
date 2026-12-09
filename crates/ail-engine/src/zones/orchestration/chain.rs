use ail_config::{Catalog, ClosingMode, WorkflowTemplate};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::{closing, dispatch, materialize};
use crate::command::Effect;
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::reports;
use crate::zones::sessions::{INVALID_REPORT, Note, Refs, StartBy, post, record};

pub const PENDING_ASYNC_ON_DONE: &str = "PENDING_ASYNC_ON_DONE";

pub(crate) struct At<'a> {
    pub(crate) workflow_id: &'a str,
    pub(crate) node_id: &'a str,
    pub(crate) session_id: &'a str,
    pub(crate) rounds: i64,
}

pub(crate) enum Move {
    Next {
        to: String,
        max_rounds: Option<u64>,
        summary: String,
    },
    Exit {
        closing: ClosingMode,
    },
    Return {
        to: String,
        max_rounds: Option<u64>,
        summary: String,
    },
    Rollback {
        to: String,
        max_rounds: u64,
        reason: String,
    },
    Escalate {
        max_rounds: u64,
        reason: String,
    },
}

impl Move {
    pub(crate) fn holds_the_node(&self) -> bool {
        matches!(self, Move::Escalate { .. })
    }
}

fn place<'c>(ctx: &Ctx<'_>, catalog: &'c Catalog, workflow_id: &str, node_id: &str) -> Result<(&'c WorkflowTemplate, usize), EngineError> {
    let template: String = ctx
        .tx
        .query_row("SELECT template FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?;
    let template = dispatch::frozen(catalog, workflow_id, &template)?;
    let index = template.chain.iter().position(|node| node.node == node_id).ok_or_else(|| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("workflow {workflow_id} runs {}, which has no node {node_id:?}", template.reference()),
        )
    })?;
    Ok((template, index))
}

fn rounds_limit(max_rounds: u64) -> Result<i64, EngineError> {
    i64::try_from(max_rounds)
        .map_err(|_| EngineError::new(INVALID_ARGUMENT, format!("max_rounds {max_rounds} does not fit in 64 signed bits")))
}

pub(crate) fn check_done(
    ctx: &Ctx<'_>,
    at: &At<'_>,
    verdict: Option<&str>,
    reason: Option<&str>,
    summary: &str,
) -> Result<Move, EngineError> {
    let invalid = |message: String| EngineError::new(INVALID_REPORT, message);
    let catalog = dispatch::catalog(ctx)?;
    let (template, index) = place(ctx, &catalog, at.workflow_id, at.node_id)?;
    let node = &template.chain[index];
    let revise_to = match (&node.rollback_to, verdict) {
        (None, None) | (Some(_), Some("pass")) => None,
        (Some(to), Some("revise")) => Some(to.clone()),
        (None, Some(_)) => {
            return Err(invalid(format!(
                "node {:?} has no rollback_to, so its report takes no verdict",
                at.node_id
            )));
        }
        (Some(to), None) => {
            return Err(invalid(format!(
                "node {:?} rolls back to {to:?}, so a done report needs verdict pass or revise",
                at.node_id
            )));
        }
        (Some(_), Some(other)) => return Err(invalid(format!("verdict {other:?} is not pass or revise"))),
    };
    if let Some(wait) = materialize::session_async(ctx.tx, at.session_id)? {
        return Err(EngineError::new(
            PENDING_ASYNC_ON_DONE,
            format!(
                "session {} still waits on a {wait}; it reports done once that ends or is killed",
                at.session_id
            ),
        ));
    }
    let orchestrates = role_class(ctx, at.workflow_id)? != "worker";
    let Some(to) = revise_to else {
        if let (true, Some("pass"), Some(back)) = (orchestrates, verdict, &node.rollback_to)
            && approved_children_open(ctx, at.workflow_id)?
        {
            return Ok(Move::Return {
                to: back.clone(),
                max_rounds: node.max_rounds,
                summary: summary.to_string(),
            });
        }
        return Ok(match template.chain.get(index + 1) {
            Some(next) => Move::Next {
                to: next.node.clone(),
                max_rounds: node.max_rounds,
                summary: summary.to_string(),
            },
            None => {
                if orchestrates {
                    unfinished_children(ctx, at.workflow_id)?;
                }
                Move::Exit {
                    closing: template.closing_mode,
                }
            }
        });
    };
    let reason = reason
        .ok_or_else(|| invalid("a revise verdict needs a reason".to_string()))?
        .to_string();
    let max_rounds = node.max_rounds.ok_or_else(|| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("node {:?} of {} has rollback_to without max_rounds", at.node_id, template.reference()),
        )
    })?;
    Ok(if at.rounds < rounds_limit(max_rounds)? {
        Move::Rollback { to, max_rounds, reason }
    } else {
        Move::Escalate { max_rounds, reason }
    })
}

fn role_class(ctx: &Ctx<'_>, workflow_id: &str) -> Result<String, EngineError> {
    Ok(ctx
        .tx
        .query_row("SELECT role_class FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?)
}

fn open_children(ctx: &Ctx<'_>, workflow_id: &str, verified: bool) -> Result<Vec<String>, EngineError> {
    Ok(ctx
        .tx
        .prepare(
            "SELECT id, state FROM workflows WHERE parent_workflow_id = ?1 AND state NOT IN ('done', 'terminated') \
             AND verified = ?2 ORDER BY created_at, id",
        )?
        .query_map(params![workflow_id, verified], |row| {
            Ok(format!("{} ({})", row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?)
}

fn approved_children_open(ctx: &Ctx<'_>, workflow_id: &str) -> Result<bool, EngineError> {
    let unverified = open_children(ctx, workflow_id, false)?;
    if !unverified.is_empty() {
        return Err(EngineError::new(
            INVALID_REPORT,
            format!(
                "workflow {workflow_id} still has child workflows waiting for workflow_verify: {}; verify each of them, or report revise so the orchestrator reworks them, before reporting pass",
                unverified.join(", ")
            ),
        ));
    }
    Ok(!open_children(ctx, workflow_id, true)?.is_empty())
}

fn unfinished_children(ctx: &Ctx<'_>, workflow_id: &str) -> Result<(), EngineError> {
    let open: Vec<String> = [false, true]
        .into_iter()
        .map(|verified| open_children(ctx, workflow_id, verified))
        .collect::<Result<Vec<_>, _>>()?
        .concat();
    if open.is_empty() {
        return Ok(());
    }
    Err(EngineError::new(
        INVALID_REPORT,
        format!(
            "workflow {workflow_id} still has unfinished child workflows {}; its chain ends only after they are done or terminated",
            open.join(", ")
        ),
    ))
}

pub(crate) fn advance(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, at: &At<'_>, step: Move) -> Result<(), EngineError> {
    match step {
        Move::Next { to, max_rounds, summary } => {
            let handoff = json!({
                "text": format!("node {} handed over: {summary}", at.node_id),
                "from_node": at.node_id,
                "summary": summary,
            });
            match node_session(ctx, at.workflow_id, &to)? {
                Some(target) => {
                    post(ctx, notes, effects, &target, StartBy::Revise, "engine", &handoff)?;
                    took_token(ctx, at.workflow_id, &to, &target)?;
                }
                None => {
                    dispatch::open_node(ctx, notes, effects, at.workflow_id, Some(&to), Some(&handoff))?;
                }
            }
            moved(ctx, notes, at, &to, at.rounds, max_rounds)
        }
        Move::Exit { closing } => {
            let closing_state = match closing {
                ClosingMode::None => "done",
                ClosingMode::GitArchive => "running",
            };
            ctx.tx.execute(
                "UPDATE workflows SET closing_state = ?2 WHERE id = ?1",
                params![at.workflow_id, closing_state],
            )?;
            match closing {
                ClosingMode::None => Ok(()),
                ClosingMode::GitArchive => closing::begin(ctx, notes, effects, at.workflow_id, "exit"),
            }
        }
        Move::Return { to, max_rounds, summary } => {
            ctx.tx
                .execute("UPDATE sessions SET rounds = 0 WHERE id = ?1", params![at.session_id])?;
            let target = node_session(ctx, at.workflow_id, &to)?.ok_or_else(|| {
                EngineError::new(
                    INVALID_ARGUMENT,
                    format!("node {to:?} of workflow {} never ran, so node {:?} cannot hand back to it", at.workflow_id, at.node_id),
                )
            })?;
            post(
                ctx,
                notes,
                effects,
                &target,
                StartBy::Revise,
                "engine",
                &json!({
                    "text": format!(
                        "node {} passed every child workflow it verified; they are still running, so carry on orchestrating until they end: {summary}",
                        at.node_id
                    ),
                    "verdict": "pass",
                    "from_node": at.node_id,
                    "summary": summary,
                }),
            )?;
            took_token(ctx, at.workflow_id, &to, &target)?;
            moved(ctx, notes, at, &to, 0, max_rounds)
        }
        Move::Rollback { to, max_rounds, reason } => {
            let rounds = at.rounds + 1;
            ctx.tx.execute(
                "UPDATE sessions SET rounds = ?2 WHERE id = ?1",
                params![at.session_id, rounds],
            )?;
            let target = node_session(ctx, at.workflow_id, &to)?.ok_or_else(|| {
                EngineError::new(
                    INVALID_ARGUMENT,
                    format!("node {to:?} of workflow {} never ran, so node {:?} cannot roll back to it", at.workflow_id, at.node_id),
                )
            })?;
            post(
                ctx,
                notes,
                effects,
                &target,
                StartBy::Revise,
                "engine",
                &json!({
                    "text": reason,
                    "verdict": "revise",
                    "from_node": at.node_id,
                    "rounds": rounds,
                    "max_rounds": max_rounds,
                }),
            )?;
            took_token(ctx, at.workflow_id, &to, &target)?;
            moved(ctx, notes, at, &to, rounds, Some(max_rounds))
        }
        Move::Escalate { max_rounds, reason } => {
            let title = format!("{} reached max_rounds {max_rounds}", at.node_id);
            let mut question = json!({
                "title": title,
                "ask": format!(
                    "node {} asked for revise {} times, the most its template allows; answer or skip to let it roll back once more, or tell it to pass",
                    at.node_id, at.rounds
                ),
                "question": format!("How should node {} go on?", at.node_id),
            });
            if !reason.trim().is_empty() {
                question["evidence"] = json!([reason]);
            }
            reports::push_review(ctx, notes, at.session_id, &title, &question)
        }
    }
}

fn node_session(ctx: &Ctx<'_>, workflow_id: &str, node_id: &str) -> Result<Option<String>, EngineError> {
    Ok(ctx
        .tx
        .query_row(
            "SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = ?2 AND owner = 'workflow'",
            params![workflow_id, node_id],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn took_token(ctx: &Ctx<'_>, workflow_id: &str, node_id: &str, session_id: &str) -> Result<(), EngineError> {
    let (task_state, status): (Option<String>, String) = ctx.tx.query_row(
        "SELECT task_state, status FROM sessions WHERE id = ?1",
        params![session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if task_state.as_deref() == Some("active") {
        return Ok(());
    }
    Err(EngineError::new(
        INVALID_ARGUMENT,
        format!(
            "node {node_id:?} of workflow {workflow_id} did not take the token: session {session_id} stays {task_state:?} with status {status}, so no turn started"
        ),
    ))
}

fn moved(ctx: &Ctx<'_>, notes: &mut Vec<Note>, at: &At<'_>, to: &str, rounds: i64, max_rounds: Option<u64>) -> Result<(), EngineError> {
    let (goal_id, project): (String, String) = ctx.tx.query_row(
        "SELECT goal_id, project FROM workflows WHERE id = ?1",
        params![at.workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    notes.push(Note::ChainMoved {
        workflow_id: at.workflow_id.to_string(),
        from_node: at.node_id.to_string(),
        to_node: to.to_string(),
        rounds,
        max_rounds,
    });
    record(
        ctx,
        "workflow.chain_moved",
        Refs {
            goal: Some(&goal_id),
            project: Some(&project),
            workflow: Some(at.workflow_id),
            session: Some(at.session_id),
            ..Refs::default()
        },
        &format!("workflow {} moved from {} to {to}", at.workflow_id, at.node_id),
        json!({ "from_node": at.node_id, "to_node": to, "rounds": rounds, "max_rounds": max_rounds }),
    )
}

pub(crate) fn review_answered(ctx: &Ctx<'_>, session_id: &str) -> Result<(), EngineError> {
    let (workflow_id, node_id, rounds): (Option<String>, Option<String>, i64) = ctx.tx.query_row(
        "SELECT workflow_id, node_id, rounds FROM sessions WHERE id = ?1",
        params![session_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let (Some(workflow_id), Some(node_id)) = (workflow_id, node_id) else {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {session_id} pushed a workflow review report but runs no workflow node"),
        ));
    };
    let catalog = dispatch::catalog(ctx)?;
    let (template, index) = place(ctx, &catalog, &workflow_id, &node_id)?;
    let Some(max_rounds) = template.chain[index].max_rounds else {
        return Ok(());
    };
    let limit = rounds_limit(max_rounds)?;
    if rounds >= limit {
        ctx.tx.execute(
            "UPDATE sessions SET rounds = ?2 WHERE id = ?1",
            params![session_id, limit - 1],
        )?;
    }
    Ok(())
}

pub(crate) fn review_author_node(ctx: &Ctx<'_>, workflow_id: &str, node_id: &str) -> Result<Option<String>, EngineError> {
    let Ok(catalog) = dispatch::catalog(ctx) else {
        return Ok(None);
    };
    let Ok((template, index)) = place(ctx, &catalog, workflow_id, node_id) else {
        return Ok(None);
    };
    Ok(template.chain[index].rollback_to.clone())
}

pub(crate) fn orchestrator_fast_hold(ctx: &Ctx<'_>, at: &At<'_>) -> Result<bool, EngineError> {
    if role_class(ctx, at.workflow_id)? == "worker" {
        return Ok(false);
    }
    let catalog = dispatch::catalog(ctx)?;
    let (template, index) = place(ctx, &catalog, at.workflow_id, at.node_id)?;
    let node = &template.chain[index];
    if node.rollback_to.is_some() {
        return Ok(false);
    }
    let Some(review_node) = template.chain.get(index + 1) else {
        return Ok(false);
    };
    if node_session(ctx, at.workflow_id, &review_node.node)?.is_none() {
        return Ok(false);
    }
    Ok(open_children(ctx, at.workflow_id, false)?.is_empty()
        && !open_children(ctx, at.workflow_id, true)?.is_empty())
}
