use ail_config::SCRIPT_ENGINE;
use rusqlite::params;
use serde_json::{Value, json};

use crate::command::Effect;
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::tools::seats::{self, Seat};
use crate::zones::{clients, orchestration};

use super::config::gate;
use super::idle::arm;
use super::lifecycle::cold_start;
use super::resume::{RESUME, expand, keep, reopen, start_kind};
use super::row::{SessionRow, load_session, set_status, settle};
use super::schedule::{held, seize};
use super::task_state::{TERMINATED, turn_start};
use super::turn::{script_input, start_turn, summary_of};
use super::wake::clear_wake;
use super::{CLOSE_FAILED, InputBlock, NON_INTERACTIVE_SESSION, Note, TurnInput};

pub(super) const CHAT: &str = "user_message";
const FIRST_TURN: &str = "instruction";
const NOTHING_TO_RUN: &str = "nothing_to_run";

struct Entry {
    id: i64,
    kind: String,
    origin_kind: String,
    body: String,
}

pub(super) fn message(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    text: String,
) -> Result<Option<String>, EngineError> {
    if !s.interactive {
        return Err(EngineError::new(
            NON_INTERACTIVE_SESSION,
            format!("session {} runs {} and takes no human messages", s.id, s.harness),
        ));
    }
    if s.close_failed {
        return Err(EngineError::new(
            CLOSE_FAILED,
            format!("session {} left processes behind when it closed", s.id),
        ));
    }
    if text.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the message is empty"));
    }
    let recovered;
    let s = if s.status == "failed" {
        set_status(ctx, notes, s, "ready", None, "human_message")?;
        recovered = load_session(ctx, &s.id)?;
        reopen(ctx, effects, &recovered, "human_message")?;
        &recovered
    } else {
        s
    };
    seize(ctx, notes, effects, s, "human_message")?;
    enqueue(ctx, notes, s, CHAT, "human", &json!({ "text": text }))?;
    let turn_id = deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, s, "human_message", None)?;
    Ok(turn_id)
}

pub(super) fn backlog(ctx: &Ctx<'_>, session_id: &str) -> Result<i64, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1 AND origin_kind <> 'human'",
        params![session_id],
        |row| row.get(0),
    )?)
}

pub(super) fn unread_instructions(ctx: &Ctx<'_>, session_id: &str) -> Result<i64, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1 AND kind = 'instruction'",
        params![session_id],
        |row| row.get(0),
    )?)
}

pub(super) fn enqueue(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    s: &SessionRow,
    kind: &str,
    origin_kind: &str,
    body: &Value,
) -> Result<(), EngineError> {
    ctx.tx.execute(
        "INSERT INTO session_inbox (session_id, kind, origin_kind, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![s.id, kind, origin_kind, body.to_string(), ctx.clock.now_ms()],
    )?;
    notes.push(inbox_note(&s.id, "enqueue", 1));
    Ok(())
}

pub(super) fn mark_interrupt(ctx: &Ctx<'_>, session_id: &str) -> Result<(), EngineError> {
    let marked = ctx.tx.execute(
        "UPDATE session_inbox SET interrupt = 1 WHERE id = (SELECT MAX(id) FROM session_inbox WHERE session_id = ?1)",
        params![session_id],
    )?;
    if marked != 1 {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {session_id} has no queued entry to deliver once its turn is interrupted"),
        ));
    }
    Ok(())
}

pub(super) fn interrupted(ctx: &Ctx<'_>, session_id: &str) -> Result<bool, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM session_inbox WHERE session_id = ?1 AND interrupt = 1)",
        params![session_id],
        |row| row.get(0),
    )?)
}

fn seat(s: &SessionRow) -> Seat<'_> {
    Seat {
        session_id: &s.id,
        client: &s.client,
        harness: &s.harness,
    }
}

fn first_script_turn(ctx: &Ctx<'_>, s: &SessionRow, held: bool) -> Result<bool, EngineError> {
    if s.harness != SCRIPT_ENGINE || held || s.task_state.as_deref() == Some(TERMINATED) {
        return Ok(false);
    }
    let turns: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM turns WHERE session_id = ?1",
        params![s.id],
        |row| row.get(0),
    )?;
    Ok(turns == 0)
}

pub(super) fn vacate(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
) -> Result<(), EngineError> {
    if s.status != "running" {
        return Ok(());
    }
    seats::release(ctx, notes, &seat(s))?;
    admit(ctx, notes, effects, &s.client, &s.harness)
}

pub(crate) fn admit(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    client: &str,
    harness: &str,
) -> Result<(), EngineError> {
    while let Some(head) = seats::head(ctx, client, harness)? {
        if deliver(ctx, notes, effects, &head)?.is_none() {
            let s = load_session(ctx, &head)?;
            dequeue(ctx, notes, &s, NOTHING_TO_RUN)?;
        }
        settle(ctx, notes, effects, &load_session(ctx, &head)?, "admit", None)?;
    }
    Ok(())
}

pub(crate) fn occupy(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, trigger: &str) -> Result<bool, EngineError> {
    if seats::take(ctx, notes, &seat(s), s.status == "queued", trigger)? {
        return Ok(true);
    }
    if s.status != "queued" {
        set_status(ctx, notes, s, "queued", None, trigger)?;
    }
    Ok(false)
}

pub(super) fn dequeue(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, reason: &str) -> Result<bool, EngineError> {
    if s.status != "queued" {
        return Ok(false);
    }
    seats::cancel(notes, &seat(s), reason);
    set_status(ctx, notes, s, "ready", None, reason)?;
    arm(ctx, &s.id)?;
    Ok(true)
}

pub(crate) fn deliver(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
) -> Result<Option<String>, EngineError> {
    let s = load_session(ctx, session_id)?;
    let held = held(&s);
    let entries = ctx
        .tx
        .prepare(
            "SELECT id, kind, origin_kind, body FROM session_inbox \
             WHERE session_id = ?1 AND (NOT ?2 OR origin_kind = 'human') ORDER BY kind <> 'resume', id",
        )?
        .query_map(params![s.id, held], |row| {
            Ok(Entry {
                id: row.get(0)?,
                kind: row.get(1)?,
                origin_kind: row.get(2)?,
                body: row.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let kinds: Vec<&str> = entries
        .iter()
        .map(|entry| start_kind(&entry.kind, &entry.origin_kind))
        .collect();
    let start = turn_start(&s, &kinds)?;
    if let Some(start) = &start {
        start.land(ctx, notes, &s)?;
    }
    if clients::holding(ctx, &s.client)?
        || gate(ctx, notes, effects, &s)?
        || !matches!(s.status.as_str(), "ready" | "queued")
        || s.close_sent_at.is_some()
    {
        return Ok(None);
    }
    let s = load_session(ctx, session_id)?;
    let cold = s.interactive && !s.process_alive;
    let trigger = if entries.is_empty() && first_script_turn(ctx, &s, held)? {
        FIRST_TURN
    } else {
        match start.map(|start| start.index).or_else(|| kinds.iter().position(|kind| *kind == CHAT)) {
            Some(index) => kinds[index],
            None if cold => {
                if orchestration::events_due(ctx, &s)? {
                    cold_start(ctx, notes, effects, &s)?;
                }
                return Ok(None);
            }
            None => return orchestration::deliver_events(ctx, notes, effects, &s),
        }
    }
    .to_string();
    if cold {
        cold_start(ctx, notes, effects, &s)?;
        return Ok(None);
    }
    if !occupy(ctx, notes, &s, &trigger)? {
        return Ok(None);
    }
    let mut blocks = Vec::new();
    let mut kept = Vec::new();
    let mut replays = None;
    for entry in &entries {
        if entry.kind == RESUME {
            let body = body_of(&s, entry)?;
            replays = body.get("turn_id").and_then(Value::as_str).map(str::to_string);
            let (input, hint) = expand(&s, entry.id, body)?;
            kept.extend(input.iter().cloned());
            blocks.extend(input);
            blocks.push(hint);
        } else {
            let block = input_block(&s, entry)?;
            kept.push(block.clone());
            blocks.push(block);
        }
    }
    let hinted = kept.len() != blocks.len();
    if !entries.is_empty() {
        ctx.tx.execute(
            "DELETE FROM session_inbox WHERE session_id = ?1 AND (NOT ?2 OR origin_kind = 'human')",
            params![s.id, held],
        )?;
        notes.push(inbox_note(&s.id, "deliver", entries.len()));
    }
    let script = if s.harness == SCRIPT_ENGINE {
        Some(script_input(ctx, &s, &blocks)?)
    } else {
        None
    };
    let kept = TurnInput {
        blocks: kept,
        script: script.clone(),
        inject: None,
        handoff: false,
    };
    let input = TurnInput {
        blocks,
        script,
        inject: None,
        handoff: false,
    };
    let turn_id = start_turn(ctx, notes, effects, &s, &trigger, input, replays.as_deref())?;
    if hinted {
        ctx.tx.execute(
            "UPDATE turns SET input = ?2 WHERE id = ?1",
            params![turn_id, keep(&kept)],
        )?;
    }
    Ok(Some(turn_id))
}

pub(super) fn clear(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow) -> Result<(), EngineError> {
    clear_wake(ctx, s)?;
    let count = ctx.tx.execute(
        "DELETE FROM session_inbox WHERE session_id = ?1",
        params![s.id],
    )?;
    if count > 0 {
        notes.push(inbox_note(&s.id, "clear", count));
    }
    Ok(())
}

fn inbox_note(session_id: &str, op: &str, count: usize) -> Note {
    Note::Inbox {
        session_id: session_id.to_string(),
        op: op.to_string(),
        count,
    }
}

fn body_of(s: &SessionRow, entry: &Entry) -> Result<Value, EngineError> {
    let bad = |why: String| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("inbox entry {} of session {} has a body that {why}: {}", entry.id, s.id, entry.body),
        )
    };
    let content: Value = serde_json::from_str(&entry.body).map_err(|e| bad(format!("is not JSON ({e})")))?;
    if !content.is_object() {
        return Err(bad("is not a JSON object".to_string()));
    }
    Ok(content)
}

fn input_block(s: &SessionRow, entry: &Entry) -> Result<InputBlock, EngineError> {
    let content = body_of(s, entry)?;
    let kind = match (entry.kind.as_str(), entry.origin_kind.as_str()) {
        ("user_message", _) | (_, "human") => "user_message",
        ("instruction" | "report_reply", _) => "event_envelope",
        ("call_return" | "wake" | "resume", _) => "system_info",
        (kind, origin) => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("inbox entry {} of session {} is a {kind} from {origin}, which no chat block shows", entry.id, s.id),
            ));
        }
    };
    let summary = content
        .get("text")
        .and_then(Value::as_str)
        .map_or_else(|| entry.kind.clone(), summary_of);
    Ok(InputBlock {
        kind: kind.to_string(),
        origin_kind: entry.origin_kind.clone(),
        summary,
        content,
    })
}
