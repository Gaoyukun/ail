use ail_config::{SCRIPT_ENGINE, UNKNOWN_HARNESS};
use ail_store::{EpochSnapshotRow, LogBatch, TranscriptBatch, content_hash};
use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::command::{Effect, EffectAction};
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::tools::machines::MachineDir;

use super::idle::arm;
use super::inbox::{deliver, vacate};
use super::lifecycle::{current_settings, harness_json, reopen_location};
use super::row::{SessionRow, load_session, note_state, open_turn, record, refs, set_status, settle};
use super::task_state::TERMINATED;
use super::truth::{orchestrator, truth};
use super::turn::start_turn;
use super::{Block, CLOSE_FAILED, ContextUsage, InjectItem, InputBlock, Note, SessionsEffect, Settings, TurnInput};

const ROTATE_PERCENT: u128 = 80;
const HANDOFF_NOTE_CHARS: usize = 6_000;
const LIVE: [&str; 3] = ["active", "waiting", "blocked"];
const HANDOFF_INSTRUCTION: &str = "Your context window is nearly full. aiL archives this conversation now and continues your \
     work in a fresh context that starts from the board, the reports and the repository. Write the handoff note for that \
     fresh context: only the human preferences, in-flight decisions and to-dos that are not recorded in any of those yet. \
     Reply with the note alone, at most 6000 characters, without an ail-report block. Do not call tools.";

fn over(context: Option<ContextUsage>) -> bool {
    context.is_some_and(|c| c.size > 0 && u128::from(c.used) * 100 >= u128::from(c.size) * ROTATE_PERCENT)
}

pub(super) fn hand_off(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
    context: Option<ContextUsage>,
) -> Result<Option<String>, EngineError> {
    if !over(context) {
        return Ok(None);
    }
    let s = load_session(ctx, session_id)?;
    let live = s.task_state.as_deref().is_none_or(|state| LIVE.contains(&state));
    if s.status != "ready" || !s.process_alive || !s.interactive || !live || orchestrator(ctx, &s)?.is_none() {
        return Ok(None);
    }
    let epoch = s.context_epoch + 1;
    let input = TurnInput {
        blocks: vec![InputBlock {
            kind: "event_envelope".to_string(),
            origin_kind: "engine".to_string(),
            summary: format!("context rotation: write the handoff note for context epoch {epoch}"),
            content: json!({ "text": HANDOFF_INSTRUCTION, "epoch": epoch }),
        }],
        script: None,
        inject: None,
        handoff: true,
    };
    let turn_id = start_turn(ctx, notes, effects, &s, "instruction", input, None)?;
    record(
        ctx,
        "session.epoch_handoff",
        refs(&s),
        &format!("session {} writes its handoff note for context epoch {epoch}", s.id),
        json!({ "turn_id": turn_id, "epoch": epoch, "context": context.map(|c| json!({ "used": c.used, "size": c.size })) }),
    )?;
    Ok(Some(turn_id))
}

fn note_of(stop_reason: &str, blocks: &[Block]) -> Result<String, String> {
    if stop_reason != "end_turn" {
        return Err(format!("the handoff turn stopped with {stop_reason}"));
    }
    let text = blocks
        .iter()
        .filter(|block| block.kind == "assistant_message")
        .filter_map(|block| block.content.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let note = text.trim();
    if note.is_empty() {
        return Err("the handoff turn wrote no note".to_string());
    }
    let chars = note.chars().count();
    if chars > HANDOFF_NOTE_CHARS {
        return Err(format!("the handoff note has {chars} characters, over the bound of {HANDOFF_NOTE_CHARS}"));
    }
    Ok(note.to_string())
}

pub(super) fn handoff_failed(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, reason: &str) -> Result<(), EngineError> {
    let epoch = s.context_epoch + 1;
    notes.push(Note::EpochHandoffFailed {
        session_id: s.id.clone(),
        epoch,
        reason: reason.to_string(),
    });
    record(
        ctx,
        "session.epoch_handoff_failed",
        refs(s),
        &format!("session {} stays in context epoch {}: {reason}", s.id, s.context_epoch),
        json!({ "epoch": epoch, "reason": reason }),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handed_off(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    stop_reason: &str,
    blocks: &[Block],
    process_alive: bool,
) -> Result<(), EngineError> {
    match note_of(stop_reason, blocks) {
        Ok(note) => rotate(ctx, notes, effects, appends, s, &note, process_alive)?,
        Err(reason) => {
            handoff_failed(ctx, notes, s, &reason)?;
            set_status(ctx, notes, s, "ready", None, "epoch_handoff_failed")?;
            vacate(ctx, notes, effects, s)?;
            deliver(ctx, notes, effects, &s.id)?;
            arm(ctx, &s.id)?;
        }
    }
    settle(ctx, notes, effects, s, "epoch_handoff", None)
}

fn rotate(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    note: &str,
    process_alive: bool,
) -> Result<(), EngineError> {
    let role = orchestrator(ctx, s)?.ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("session {} handed off a context but orchestrates nothing", s.id))
    })?;
    let truth = truth(ctx, s, role)?;
    let epoch = s.context_epoch + 1;
    let now = ctx.clock.now_ms();
    ctx.tx.execute(
        "UPDATE sessions SET context_epoch = ?2 WHERE id = ?1",
        params![s.id, epoch],
    )?;
    ctx.tx.execute(
        "INSERT INTO context_epochs (session_id, epoch, started_at, handoff_note) VALUES (?1, ?2, ?3, ?4)",
        params![s.id, epoch, now, note],
    )?;
    let content = json!({
        "session_id": s.id,
        "epoch": epoch,
        "snapshot": truth.snapshot,
        "scope_budget": truth.budget,
    })
    .to_string()
    .into_bytes();
    let snapshot_ref = content_hash(&content);
    appends.push(LogBatch::Transcripts(TranscriptBatch {
        chat_blocks: Vec::new(),
        turn_raw: Vec::new(),
        epoch_snapshots: vec![EpochSnapshotRow {
            session_id: s.id.clone(),
            epoch,
            content,
            at: now,
        }],
    }));
    record(
        ctx,
        "session.epoch_rotated",
        refs(s),
        &format!("session {} moves to context epoch {epoch}", s.id),
        json!({ "epoch": epoch, "snapshot_ref": snapshot_ref }),
    )?;
    notes.push(Note::EpochRotated {
        session_id: s.id.clone(),
        epoch,
        snapshot_ref,
    });
    if process_alive {
        effects.push(close_old(s, epoch));
        return Ok(());
    }
    reopen(ctx, effects, &load_session(ctx, &s.id)?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rebuild_router(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    harness: &str,
    settings: Settings,
    client: &str,
) -> Result<i64, EngineError> {
    if s.owner != "server" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} is owned by {}; only the Router session can be rebuilt", s.id, s.owner),
        ));
    }
    if s.close_failed {
        return Err(EngineError::new(
            CLOSE_FAILED,
            format!("session {} left processes behind when it closed; confirm close failed before rebuilding", s.id),
        ));
    }
    if open_turn(ctx, &s.id)?.is_some() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("Router session {} has a turn in progress; cancel it before rebuilding", s.id),
        ));
    }
    if s.status == "running" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("Router session {} is already starting or rebuilding", s.id),
        ));
    }
    if s.close_sent_at.is_some() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("Router session {} is closing; wait for it to close before rebuilding", s.id),
        ));
    }
    if s.client != client {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "Router session {} is anchored to client {}; cannot rebuild on {client} without recomputing machine_set",
                s.id, s.client
            ),
        ));
    }
    if harness == SCRIPT_ENGINE {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            "the Router cannot use script-engine; bind official/router to an interactive harness",
        ));
    }
    let def = ctx
        .official
        .harness(harness)
        .ok_or_else(|| EngineError::new(UNKNOWN_HARNESS, format!("no harness named {harness:?}")))?;
    harness_json(def)?;

    let role = orchestrator(ctx, s)?.ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("session {} is not an orchestrator; cannot rebuild Router", s.id))
    })?;
    let truth = truth(ctx, s, role)?;
    let epoch = s.context_epoch + 1;
    let now = ctx.clock.now_ms();
    let note = format!("Router rebuilt by operator from {} to {harness} on {}.", s.harness, s.client);
    ctx.tx.execute(
        "UPDATE sessions \
         SET harness = ?2, model = ?3, thinking = ?4, context_epoch = ?5, \
             external_session_id = NULL, configs = '[]', config_change = NULL, \
             status = 'running', queued_at = NULL, error = NULL, idle_close_at = NULL, \
             restart_count = 0, quota_retry_at = NULL, quota_retries = 0 \
         WHERE id = ?1",
        params![s.id, harness, settings.model, settings.thinking, epoch],
    )?;
    ctx.tx.execute(
        "INSERT INTO context_epochs (session_id, epoch, started_at, handoff_note) VALUES (?1, ?2, ?3, ?4)",
        params![s.id, epoch, now, note],
    )?;
    let content = json!({
        "session_id": s.id,
        "epoch": epoch,
        "snapshot": truth.snapshot,
        "scope_budget": truth.budget,
    })
    .to_string()
    .into_bytes();
    let snapshot_ref = content_hash(&content);
    appends.push(LogBatch::Transcripts(TranscriptBatch {
        chat_blocks: Vec::new(),
        turn_raw: Vec::new(),
        epoch_snapshots: vec![EpochSnapshotRow {
            session_id: s.id.clone(),
            epoch,
            content,
            at: now,
        }],
    }));
    note_state(notes, s, "status", &s.status, "running", "router_rebuild");
    if s.harness != harness {
        note_state(notes, s, "harness", &s.harness, harness, "router_rebuild");
    }
    notes.push(Note::EpochRotated {
        session_id: s.id.clone(),
        epoch,
        snapshot_ref: snapshot_ref.clone(),
    });
    record(
        ctx,
        "session.router_rebuilt",
        refs(s),
        &format!("Router {} rebuilt from {} to {harness} (epoch {epoch})", s.id, s.harness),
        json!({
            "old_harness": s.harness,
            "new_harness": harness,
            "model": settings.model,
            "thinking": settings.thinking,
            "old_client": s.client,
            "new_client": client,
            "epoch": epoch,
            "snapshot_ref": snapshot_ref,
        }),
    )?;
    if s.process_alive {
        effects.push(close_old(s, epoch));
    } else {
        reopen(ctx, effects, &load_session(ctx, &s.id)?)?;
    }
    Ok(epoch)
}

pub(super) fn close_old(s: &SessionRow, epoch: i64) -> Effect {
    Effect {
        id: format!("fx_close_{}_epoch{epoch}", s.id),
        client: s.client.clone(),
        action: EffectAction::Sessions(SessionsEffect::Close {
            session_id: s.id.clone(),
        }),
    }
}

pub(super) fn resend(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    if !rotating(ctx, s)? {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} is not between context epochs; there is no rotation to send again", s.id),
        ));
    }
    if s.process_alive {
        effects.push(close_old(s, s.context_epoch));
        return Ok(());
    }
    reopen(ctx, effects, s)
}

fn rotating(ctx: &Ctx<'_>, s: &SessionRow) -> Result<bool, EngineError> {
    if s.status != "running" || s.context_epoch == 0 || open_turn(ctx, &s.id)?.is_some() {
        return Ok(false);
    }
    let turns: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM turns WHERE session_id = ?1 AND context_epoch = ?2",
        params![s.id, s.context_epoch],
        |row| row.get(0),
    )?;
    Ok(turns == 0)
}

pub(super) fn closed(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, session_id: &str) -> Result<(), EngineError> {
    let mut s = load_session(ctx, session_id)?;
    if !rotating(ctx, &s)? {
        return Ok(());
    }
    if s.task_state.as_deref() == Some(TERMINATED) {
        set_status(ctx, notes, &s, "ready", None, "terminated")?;
        return vacate(ctx, notes, effects, &s);
    }
    if let Some((to_client, trigger)) = super::policy::pending_client_hop(ctx, &s)? {
        super::policy::hop_client(ctx, notes, &s, &to_client, &trigger)?;
        s = load_session(ctx, session_id)?;
    }
    reopen(ctx, effects, &s)
}

fn stored<T: DeserializeOwned>(s: &SessionRow, what: &str, text: &str) -> Result<T, EngineError> {
    serde_json::from_str(text)
        .map_err(|e| EngineError::new(INVALID_ARGUMENT, format!("session {} keeps {what} that do not parse ({e}): {text}", s.id)))
}

pub(super) fn reopen(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    let def = ctx
        .official
        .harness(&s.harness)
        .ok_or_else(|| EngineError::new(UNKNOWN_HARNESS, format!("session {} runs an unknown harness {:?}", s.id, s.harness)))?;
    let (permissions, machines, cwd): (String, String, String) = ctx.tx.query_row(
        "SELECT permissions, machine_set, cwd FROM sessions WHERE id = ?1",
        params![s.id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let permissions: Vec<String> = stored(s, "permissions", &permissions)?;
    let machines: Vec<MachineDir> = stored(s, "a machine set", &machines)?;
    let location = reopen_location(ctx, s, cwd)?;
    if let (Some(project), Some(former_cwd)) = (&location.project, &location.former_cwd) {
        record(
            ctx,
            "session.reopen_project_dir",
            refs(s),
            &format!("session {} reopens in project {project} after its worktree closed", s.id),
            json!({ "project": project, "former_cwd": former_cwd }),
        )?;
    }
    effects.push(Effect {
        id: format!("fx_open_{}_epoch{}", s.id, s.context_epoch),
        client: s.client.clone(),
        action: EffectAction::Sessions(SessionsEffect::Open {
            session_id: s.id.clone(),
            harness: harness_json(def)?,
            settings: current_settings(ctx, s)?,
            project: location.project,
            cwd: location.cwd,
            permissions,
            machines,
            plugin: None,
            resume: None,
        }),
    });
    Ok(())
}

pub(super) fn items(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Vec<InjectItem>, EngineError> {
    let Some(role) = orchestrator(ctx, s)? else {
        return Ok(Vec::new());
    };
    let truth = truth(ctx, s, role)?;
    let mut items = vec![InjectItem {
        name: "scope_budget".to_string(),
        value: truth.budget,
    }];
    if s.context_epoch > 0 {
        let note: String = ctx
            .tx
            .query_row(
                "SELECT handoff_note FROM context_epochs WHERE session_id = ?1 AND epoch = ?2",
                params![s.id, s.context_epoch],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .ok_or_else(|| {
                EngineError::new(
                    INVALID_ARGUMENT,
                    format!("session {} is in context epoch {} without a handoff note", s.id, s.context_epoch),
                )
            })?;
        items.push(InjectItem {
            name: "epoch_snapshot".to_string(),
            value: truth.snapshot,
        });
        items.push(InjectItem {
            name: "handoff_note".to_string(),
            value: Value::String(note),
        });
    }
    Ok(items)
}
