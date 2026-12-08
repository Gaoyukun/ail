use rusqlite::params;
use serde_json::Value;

use crate::command::Effect;
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::inbox::{CHAT, deliver, enqueue};
use super::row::{load_session, settle};
use super::schedule::{postmortem, restore};
use super::task_state::{StartBy, post};
use super::{CLOSE_FAILED, Note};

const REPORT_REPLY: &str = "report_reply";
const HUMAN: &str = "human";

pub(crate) struct Replied {
    pub(crate) turn_id: Option<String>,
    pub(crate) schedulable_restored: bool,
    pub(crate) postmortem: bool,
}

pub(crate) fn report_reply(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
    body: &Value,
) -> Result<Replied, EngineError> {
    let s = load_session(ctx, session_id)?;
    if s.close_failed {
        return Err(EngineError::new(
            CLOSE_FAILED,
            format!("session {} left processes behind when it closed; it takes no report reply", s.id),
        ));
    }
    if s.status == "failed" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} failed; it takes no report reply until it is recovered", s.id),
        ));
    }
    if postmortem(ctx, &s)? {
        enqueue(ctx, notes, &s, CHAT, HUMAN, body)?;
        let turn_id = deliver(ctx, notes, effects, &s.id)?;
        return Ok(Replied {
            turn_id,
            schedulable_restored: false,
            postmortem: true,
        });
    }
    let turn_id = if s.owner == "workflow" {
        post(ctx, notes, effects, &s.id, StartBy::ReportReply, HUMAN, body)?
    } else {
        restore(ctx, notes, &s)?;
        enqueue(ctx, notes, &s, REPORT_REPLY, HUMAN, body)?;
        let turn_id = deliver(ctx, notes, effects, &s.id)?;
        settle(ctx, notes, effects, &s, REPORT_REPLY, None)?;
        turn_id
    };
    let schedulable: bool = ctx.tx.query_row(
        "SELECT schedulable FROM sessions WHERE id = ?1",
        params![s.id],
        |row| row.get(0),
    )?;
    Ok(Replied {
        turn_id,
        schedulable_restored: schedulable && !s.schedulable,
        postmortem: false,
    })
}
