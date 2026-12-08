use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::command::Effect;
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::closing::send_close;
use super::inbox::{CHAT, deliver, enqueue};
use super::row::{SessionRow, record, refs, set_status, settle};
use super::task_state::ACTIVE;
use super::turn::summary_of;
use super::{CLOSE_FAILED, InputBlock, Note, TurnInput};

pub(super) const RESUME: &str = "resume";
const HUMAN: &str = "human";
const ENGINE: &str = "engine";
const RETRY_TEXT: &str = "This turn failed and is sent again above. Check what the failed attempt already did, then carry on \
     without redoing it.";
const RETRY_ON_TEXT: &str = "This session failed and is retried; carry on from where it stopped.";

#[derive(Serialize, Deserialize)]
pub(super) struct Kept {
    pub(super) blocks: Vec<InputBlock>,
    pub(super) script: Option<Value>,
    pub(super) handoff: bool,
}

pub(super) struct KeptTurn {
    pub(super) id: String,
    pub(super) trigger: String,
    pub(super) input: Kept,
}

pub(super) fn keep(input: &TurnInput) -> String {
    json!({
        "blocks": input.blocks,
        "script": input.script,
        "handoff": input.handoff,
    })
    .to_string()
}

pub(super) fn kept_turn(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Option<KeptTurn>, EngineError> {
    let row: Option<(String, String, String)> = ctx
        .tx
        .query_row(
            "SELECT id, trigger, input FROM turns WHERE session_id = ?1 AND input IS NOT NULL AND ended_at IS NOT NULL",
            params![s.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    row.map(|(id, trigger, input)| {
        let input = serde_json::from_str(&input).map_err(|e| {
            EngineError::new(INVALID_ARGUMENT, format!("turn {id} of session {} keeps an input that does not parse: {e}: {input}", s.id))
        })?;
        Ok(KeptTurn { id, trigger, input })
    })
    .transpose()
}

pub(super) fn enqueue_resume(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    s: &SessionRow,
    kept: &KeptTurn,
    text: &str,
    why: Value,
) -> Result<(), EngineError> {
    drop_resume(ctx, s)?;
    let origin = if kept.trigger == CHAT { HUMAN } else { ENGINE };
    let body = json!({
        "text": text,
        "turn_id": kept.id,
        "why": why,
        "input": kept.input.blocks,
    });
    enqueue(ctx, notes, s, RESUME, origin, &body)
}

fn drop_resume(ctx: &Ctx<'_>, s: &SessionRow) -> Result<(), EngineError> {
    ctx.tx.execute(
        "DELETE FROM session_inbox WHERE session_id = ?1 AND kind = 'resume'",
        params![s.id],
    )?;
    Ok(())
}

pub(super) fn start_kind<'a>(kind: &'a str, origin_kind: &str) -> &'a str {
    if kind == RESUME && origin_kind == HUMAN { CHAT } else { kind }
}

pub(super) fn expand(s: &SessionRow, entry_id: i64, mut content: Value) -> Result<(Vec<InputBlock>, InputBlock), EngineError> {
    let bad = |why: &str| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("resume entry {entry_id} of session {} {why}", s.id),
        )
    };
    let fields = content.as_object_mut().ok_or_else(|| bad("is not a JSON object"))?;
    let input: Vec<InputBlock> = match fields.remove("input") {
        Some(input) => serde_json::from_value(input).map_err(|e| bad(&format!("carries input blocks that do not parse: {e}")))?,
        None => Vec::new(),
    };
    let summary = content
        .get("text")
        .and_then(Value::as_str)
        .map_or_else(|| RESUME.to_string(), summary_of);
    let hint = InputBlock {
        kind: "system_info".to_string(),
        origin_kind: ENGINE.to_string(),
        summary,
        content,
    };
    Ok((input, hint))
}

pub(super) fn retry(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    trigger: &str,
) -> Result<Option<String>, EngineError> {
    if s.close_failed {
        return Err(EngineError::new(
            CLOSE_FAILED,
            format!("session {} left processes behind when it closed; only a person clears that on the operations side", s.id),
        ));
    }
    if s.status != "failed" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} is {}; only a failed session is retried", s.id, s.status),
        ));
    }
    let error: Option<String> = ctx
        .tx
        .query_row("SELECT error FROM sessions WHERE id = ?1", params![s.id], |row| row.get(0))?;
    set_status(ctx, notes, s, "ready", None, trigger)?;
    ctx.tx.execute(
        "UPDATE sessions SET restart_count = 0 WHERE id = ?1",
        params![s.id],
    )?;
    let kept = kept_turn(ctx, s)?.filter(|kept| !kept.input.handoff);
    record(
        ctx,
        "session.retry",
        refs(s),
        &format!("session {} is retried ({trigger})", s.id),
        json!({ "trigger": trigger, "error": error, "turn_id": kept.as_ref().map(|kept| &kept.id) }),
    )?;
    let why = json!({ "trigger": trigger, "error": error });
    match &kept {
        Some(kept) => enqueue_resume(ctx, notes, s, kept, RETRY_TEXT, why)?,
        None if s.task_state.as_deref() == Some(ACTIVE) => {
            drop_resume(ctx, s)?;
            enqueue(ctx, notes, s, RESUME, ENGINE, &json!({ "text": RETRY_ON_TEXT, "why": why }))?;
        }
        None => {}
    }
    reopen(ctx, effects, s, trigger)?;
    let turn_id = deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, s, trigger, None)?;
    Ok(turn_id)
}

pub(super) fn reopen(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow, trigger: &str) -> Result<(), EngineError> {
    if s.interactive && s.process_alive && s.close_sent_at.is_none() {
        send_close(ctx, effects, s, trigger)?;
    }
    Ok(())
}
