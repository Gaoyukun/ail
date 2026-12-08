use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::dispatch_rules::GOAL_TERMINATED;
use super::send::{self, Workflow};
use super::{OrchestrationReply, dispatch};
use crate::command::{Actor, Outcome, Reply};
use crate::engine::Ctx;
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{Refs, record};

fn verifier(ctx: &Ctx<'_>, actor: &Actor, w: &Workflow) -> Result<Option<String>, EngineError> {
    let session_id = match actor {
        Actor::Human => return Ok(None),
        Actor::Session(session_id) => session_id,
        other => {
            return Err(EngineError::new(
                AUTHZ_DENIED,
                format!("{other:?} cannot verify workflows; people and the review nodes of orchestrators do"),
            ));
        }
    };
    let (owner, own, holds): (String, Option<String>, bool) = ctx
        .tx
        .query_row(
            "SELECT owner, workflow_id, permissions LIKE '%\"workflow_verify\"%' FROM sessions WHERE id = ?1",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no session {session_id}")))?;
    if !holds {
        return Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {session_id} lacks the workflow_verify permission; the node that dispatched a workflow cannot also approve it"),
        ));
    }
    match (owner.as_str(), own) {
        ("user", _) => Ok(Some(session_id.clone())),
        ("workflow", Some(own)) if w.parent.as_deref() == Some(own.as_str()) => Ok(Some(session_id.clone())),
        ("workflow", Some(own)) => Err(EngineError::new(
            AUTHZ_DENIED,
            format!(
                "workflow {} is not a direct child of workflow {own}; session {session_id} verifies only the direct children of its own workflow",
                w.id
            ),
        )),
        _ => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {session_id} is owned by {owner}; only people, their own sessions and the review nodes of an orchestrating workflow verify workflows"),
        )),
    }
}

pub(super) fn verify_workflow(ctx: &Ctx<'_>, actor: &Actor, workflow_id: &str) -> Result<Outcome, EngineError> {
    let w = send::load(ctx, workflow_id)?;
    let by = verifier(ctx, actor, &w)?;
    if w.goal_terminated {
        return Err(EngineError::new(
            GOAL_TERMINATED,
            format!("goal {} was terminated; its workflows are not verified any more", w.goal_id),
        ));
    }
    if w.state == "terminated" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("workflow {} is terminated, which is final; there is nothing left to verify", w.id),
        ));
    }
    let verified: bool = ctx
        .tx
        .query_row("SELECT verified FROM workflows WHERE id = ?1", params![w.id], |row| row.get(0))?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let mut session_id = None;
    if !verified {
        ctx.tx
            .execute("UPDATE workflows SET verified = 1 WHERE id = ?1", params![w.id])?;
        record(
            ctx,
            "workflow.verified",
            Refs {
                goal: Some(&w.goal_id),
                project: Some(&w.project),
                workflow: Some(&w.id),
                session: by.as_deref(),
                ..Refs::default()
            },
            &format!("workflow {} verified by {}", w.id, by.as_deref().unwrap_or("a person")),
            json!({ "by": by }),
        )?;
        if dispatch::startable(ctx, &w.id)? {
            session_id = dispatch::start(ctx, &mut notes, &mut effects, &w.id, "verified")?;
        }
    }
    let state: String = ctx
        .tx
        .query_row("SELECT state FROM workflows WHERE id = ?1", params![w.id], |row| row.get(0))?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Verified {
            workflow_id: w.id,
            state,
            session_id,
            notes,
        }),
        effects,
    ))
}
