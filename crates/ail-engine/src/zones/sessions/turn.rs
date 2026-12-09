use ail_config::SCRIPT_ENGINE;
use ail_store::{ChatBlockRow, LogBatch, SpanRow, TelemetryBatch, TranscriptBatch, TurnRawRow};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::command::{Effect, EffectAction};
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::orchestration::{self, Raise};

use super::config::gate;
use super::epoch::{hand_off, handed_off, handoff_failed};
use super::idle::arm;
use super::inbox::{CHAT, deliver, enqueue, interrupted, unread_instructions, vacate};
use super::inject::first_turn;
use super::policy;
use super::quota::{fail_over_or_back_off, failure_hit, reply_hit};
use super::resume::{Kept, keep};
use super::report::{Counted, Verdict, at, check_report, stall_guard, task_binding};
use super::schedule::postmortem;
use super::subcall;
use super::row::{
    SessionRow, TurnRow, int, load_session, open_turn, record, refs, running_turn, set_alive, set_status, settle,
};
use super::task_state::{ACTIVE, turn_end};
use super::wake::set_wake;
use super::{
    Block, DAEMON_RESTARTED, InputBlock, InspectFailure, Inspection, Note, QUOTA_EXHAUSTED, SessionsEffect, ToolTiming,
    TurnEnd, TurnFailure, TurnInput, Usage,
};

const SUMMARY_CHARS: usize = 120;
const CONTEXT_INJECTION: &str = "context_injection";
const ENGINE: &str = "engine";
const INTERRUPTED: &str = "interrupted_restart";
const WAKE: &str = "wake";
const BLOCK_KINDS: [&str; 5] = [
    "user_message",
    "assistant_message",
    CONTEXT_INJECTION,
    "event_envelope",
    "system_info",
];

struct Appended {
    blocks: Vec<ChatBlockRow>,
    raw: Option<TurnRawRow>,
    spans: Vec<SpanRow>,
}

struct Rows<'a> {
    s: &'a SessionRow,
    turn_id: &'a str,
    at: i64,
    rows: Vec<ChatBlockRow>,
}

impl Rows<'_> {
    fn push(&mut self, kind: &str, origin_kind: Option<&str>, summary: &str, content: &Value) {
        let seq = self.s.block_seq_hwm + 1 + i64::try_from(self.rows.len()).expect("block count fits in i64");
        self.rows.push(ChatBlockRow {
            session_id: self.s.id.clone(),
            seq,
            turn_id: self.turn_id.to_string(),
            context_epoch: self.s.context_epoch,
            kind: kind.to_string(),
            origin_kind: origin_kind.map(str::to_string),
            summary: summary.to_string(),
            content: content.to_string().into_bytes(),
            at: self.at,
        });
    }
}

pub(super) fn start_turn(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    trigger: &str,
    mut input: TurnInput,
    replays: Option<&str>,
) -> Result<String, EngineError> {
    input.inject = first_turn(ctx, s)?;
    let seq: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) + 1 FROM turns WHERE session_id = ?1",
        params![s.id],
        |row| row.get(0),
    )?;
    let turn_id = format!("t_{}-{seq}", s.id);
    let interrupted: Option<String> = ctx
        .tx
        .query_row(
            "SELECT id FROM turns WHERE session_id = ?1 AND input IS NOT NULL AND outcome = ?2",
            params![s.id, INTERRUPTED],
            |row| row.get(0),
        )
        .optional()?;
    ctx.tx.execute(
        "UPDATE turns SET input = NULL WHERE session_id = ?1 AND input IS NOT NULL",
        params![s.id],
    )?;
    ctx.tx.execute(
        "INSERT INTO turns (id, session_id, seq, context_epoch, goal_id, workflow_id, trigger, is_postmortem, started_at, input) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            turn_id,
            s.id,
            seq,
            s.context_epoch,
            s.goal_id,
            s.workflow_id,
            trigger,
            postmortem(ctx, s)?,
            ctx.clock.now_ms(),
            keep(&input),
        ],
    )?;
    set_status(ctx, notes, s, "running", None, trigger)?;
    record(
        ctx,
        "session.turn_started",
        refs(s),
        &format!("turn {turn_id} started ({trigger})"),
        json!({ "turn_id": turn_id, "trigger": trigger }),
    )?;
    match interrupted {
        Some(old) if replays == Some(old.as_str()) => orchestration::turn_resumed(ctx, &old, &turn_id)?,
        Some(old) => orchestration::turn_lost(
            ctx,
            notes,
            effects,
            &old,
            &format!("{INTERRUPTED}: turn {turn_id} started without sending it again"),
        )?,
        None => {}
    }
    let inspect = orchestration::turn_inspect(ctx, s.workflow_id.as_deref())?;
    effects.push(Effect {
        id: format!("fx_turn_{turn_id}"),
        client: s.client.clone(),
        action: EffectAction::Sessions(SessionsEffect::Turn {
            session_id: s.id.clone(),
            turn_id: turn_id.clone(),
            input,
            inspect,
        }),
    });
    Ok(turn_id)
}

pub(crate) fn start_batch(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    trigger: &str,
    blocks: Vec<InputBlock>,
) -> Result<String, EngineError> {
    let script = if s.harness == SCRIPT_ENGINE {
        Some(script_input(ctx, s, &blocks)?)
    } else {
        None
    };
    start_turn(
        ctx,
        notes,
        effects,
        s,
        trigger,
        TurnInput {
            blocks,
            script,
            inject: None,
            handoff: false,
        },
        None,
    )
}

pub(super) fn cancel_turn(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<Option<String>, EngineError> {
    Ok(open_turn(ctx, &s.id)?.map(|turn| {
        effects.push(Effect {
            id: format!("fx_cancel_{}", turn.id),
            client: s.client.clone(),
            action: EffectAction::Sessions(SessionsEffect::Cancel {
                session_id: s.id.clone(),
                turn_id: turn.id.clone(),
            }),
        });
        turn.id
    }))
}

pub(crate) fn summary_of(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().chars().take(SUMMARY_CHARS).collect())
        .unwrap_or_else(|| "(empty)".to_string())
}

pub(super) fn script_input(ctx: &Ctx<'_>, s: &SessionRow, blocks: &[InputBlock]) -> Result<Value, EngineError> {
    let (inputs, cwd): (Option<String>, String) = ctx.tx.query_row(
        "SELECT g.playbook_inputs, s.cwd FROM sessions s LEFT JOIN goals g ON g.id = s.goal_id WHERE s.id = ?1",
        params![s.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let inputs: Value = match inputs {
        Some(inputs) => serde_json::from_str(&inputs)
            .map_err(|e| EngineError::new(INVALID_ARGUMENT, format!("goal {:?} keeps inputs that are not JSON: {e}", s.goal_id)))?,
        None => Value::Null,
    };
    let (seq, prev_report): (i64, Option<String>) = ctx.tx.query_row(
        "SELECT COUNT(*) + 1, (SELECT report FROM turns WHERE session_id = ?1 AND ended_at IS NOT NULL ORDER BY seq DESC LIMIT 1) \
         FROM turns WHERE session_id = ?1",
        params![s.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let prev_report = prev_report
        .map(|text| serde_json::from_str::<Value>(&text))
        .transpose()
        .map_err(|e| EngineError::new(INVALID_ARGUMENT, format!("the last report of session {} is not JSON: {e}", s.id)))?;
    let trigger_message = if blocks.is_empty() {
        Value::Null
    } else {
        blocks
            .iter()
            .map(|block| {
                json!({
                    "kind": block.kind,
                    "origin_kind": block.origin_kind,
                    "summary": block.summary,
                    "content": block.content,
                })
            })
            .collect()
    };
    Ok(json!({
        "goal_id": s.goal_id,
        "workflow_id": s.workflow_id,
        "node_id": s.node_id,
        "turn_seq": seq,
        "round": s.rounds,
        "workdir": cwd,
        "inputs": inputs,
        "prev_report": prev_report,
        "trigger_message": trigger_message,
    }))
}

fn input_rows<'a>(
    s: &'a SessionRow,
    turn_id: &'a str,
    input: &TurnInput,
    injection: Option<&Block>,
    at: i64,
) -> Result<Rows<'a>, EngineError> {
    let mut rows = Rows {
        s,
        turn_id,
        at,
        rows: Vec::new(),
    };
    match (input.inject.is_some(), injection) {
        (_, None) => {}
        (true, Some(block)) if block.kind == CONTEXT_INJECTION => {
            rows.push(CONTEXT_INJECTION, Some(ENGINE), &block.summary, &block.content);
        }
        (true, Some(block)) => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("turn {turn_id} came back with a {} block as its context injection", block.kind),
            ));
        }
        (false, Some(_)) => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("turn {turn_id} came back with a context injection it was not asked for"),
            ));
        }
    }
    for block in &input.blocks {
        rows.push(&block.kind, Some(&block.origin_kind), &block.summary, &block.content);
    }
    if let Some(script) = &input.script {
        rows.push(CONTEXT_INJECTION, Some(ENGINE), "script input", script);
    }
    Ok(rows)
}

fn origin_of(kind: &str) -> Option<&'static str> {
    match kind {
        "user_message" => Some("human"),
        "event_envelope" => Some(ENGINE),
        _ => None,
    }
}

fn active_shard(ctx: &Ctx<'_>) -> Result<i64, EngineError> {
    ctx.tx
        .query_row(
            "SELECT id FROM shards WHERE log = 'transcripts' AND state = 'active'",
            [],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, "the transcripts log has no active shard"))
}

fn turn_span(s: &SessionRow, turn: &TurnRow, duration_ms: i64, outcome: &str) -> SpanRow {
    let script = s.harness == SCRIPT_ENGINE;
    SpanRow {
        session_id: s.id.clone(),
        goal_id: s.goal_id.clone(),
        workflow_id: s.workflow_id.clone(),
        turn_id: Some(turn.id.clone()),
        turn_seq: Some(turn.seq),
        kind: if script { "script_exec" } else { "llm_call" }.to_string(),
        name: Some(s.harness.clone()),
        precision: "exact".to_string(),
        started_at_ms: turn.started_at,
        duration_ms,
        ended_at_ms: turn.started_at + duration_ms,
        outcome: outcome.to_string(),
        is_postmortem: turn.is_postmortem,
        ..SpanRow::default()
    }
}

fn tool_spans(s: &SessionRow, turn: &TurnRow, tools: &[ToolTiming]) -> Result<(Vec<SpanRow>, Vec<(i64, i64)>), EngineError> {
    let mut rows = Vec::with_capacity(tools.len());
    for tool in tools {
        let started_at_ms = turn.started_at + int(tool.start_ms, "tool start_ms")?;
        let duration_ms = int(tool.duration_ms, "tool duration_ms")?;
        rows.push(SpanRow {
            session_id: s.id.clone(),
            goal_id: s.goal_id.clone(),
            workflow_id: s.workflow_id.clone(),
            turn_id: Some(turn.id.clone()),
            turn_seq: Some(turn.seq),
            call_id: Some(tool.call_id.clone()),
            kind: "tool_call".to_string(),
            name: Some(tool.name.clone()),
            precision: "acp_event".to_string(),
            started_at_ms,
            duration_ms,
            ended_at_ms: started_at_ms + duration_ms,
            outcome: tool.outcome.clone(),
            is_postmortem: turn.is_postmortem,
            ..SpanRow::default()
        });
    }
    rows.sort_by_key(|row| (row.started_at_ms, row.ended_at_ms));
    let mut busy: Vec<(i64, i64)> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        match (busy.last_mut(), groups.last_mut()) {
            (Some((_, end)), Some(group)) if row.started_at_ms < *end => {
                *end = (*end).max(row.ended_at_ms);
                group.push(index);
            }
            _ => {
                busy.push((row.started_at_ms, row.ended_at_ms));
                groups.push(vec![index]);
            }
        }
    }
    for (number, group) in groups.iter().enumerate().filter(|(_, group)| group.len() > 1) {
        for &index in group {
            rows[index].batch_id = Some(format!("{}:b{}", turn.id, number + 1));
        }
    }
    Ok((rows, busy))
}

fn llm_segments(main: SpanRow, busy: &[(i64, i64)]) -> Vec<SpanRow> {
    if busy.is_empty() {
        return vec![main];
    }
    let mut bounds = Vec::with_capacity(busy.len() + 1);
    let mut cursor = main.started_at_ms;
    for &(start, end) in busy {
        bounds.push((cursor, start));
        cursor = end;
    }
    bounds.push((cursor, main.ended_at_ms));
    let last = bounds.len() - 1;
    bounds
        .into_iter()
        .enumerate()
        .map(|(index, (start, end))| {
            let segment = SpanRow {
                precision: "acp_event".to_string(),
                started_at_ms: start,
                duration_ms: end - start,
                ended_at_ms: end,
                outcome: if index == last { main.outcome.clone() } else { "ok".to_string() },
                ..main.clone()
            };
            if index == 0 {
                return segment;
            }
            SpanRow {
                input_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                output_tokens: None,
                reasoning_tokens: None,
                ttft_ms: None,
                cost_microusd: None,
                ..segment
            }
        })
        .collect()
}

fn append_turn(
    ctx: &Ctx<'_>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    turn: &TurnRow,
    appended: Appended,
) -> Result<(), EngineError> {
    let block_hwm = appended.blocks.last().map_or(s.block_seq_hwm, |row| row.seq);
    ctx.tx.execute(
        "UPDATE sessions SET block_seq_hwm = ?2 WHERE id = ?1",
        params![s.id, block_hwm],
    )?;
    appends.push(LogBatch::Transcripts(TranscriptBatch {
        chat_blocks: appended.blocks,
        turn_raw: appended.raw.into_iter().collect(),
        epoch_snapshots: Vec::new(),
    }));
    appends.push(LogBatch::Telemetry(TelemetryBatch {
        spans: appended.spans,
        points: Vec::new(),
    }));
    record(
        ctx,
        "session.turn_ended",
        refs(s),
        &format!("turn {} ended", turn.id),
        json!({ "turn_id": turn.id, "block_seq_hwm": block_hwm }),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn turn_ended(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    turn_id: &str,
    input: &TurnInput,
    end: TurnEnd,
    inspected: Option<Result<Inspection, InspectFailure>>,
) -> Result<(), EngineError> {
    let turn = running_turn(ctx, s, turn_id)?;
    if let Some(block) = end.blocks.iter().find(|block| !BLOCK_KINDS.contains(&block.kind.as_str())) {
        return Err(EngineError::new(INVALID_ARGUMENT, format!("chat block kind {:?} is unknown", block.kind)));
    }
    let now = ctx.clock.now_ms();
    let shard = active_shard(ctx)?;
    let cancelled = end.stop_reason == "cancelled" || (turn.trigger != CHAT && interrupted(ctx, &s.id)?);
    let quota = if s.schedulable && !cancelled && turn.trigger != CHAT && end.report.is_none() && !input.handoff {
        reply_hit(ctx, &end.blocks)?
    } else {
        None
    };
    let policy = if quota.is_none() && !cancelled && turn.trigger != CHAT && !input.handoff {
        policy::reply_hit(ctx, s, &end.stop_reason, &end.blocks, end.report.as_ref())?
    } else {
        None
    };
    let outcome = match (quota.is_some() || policy.is_some(), cancelled) {
        (true, _) => "failed",
        (false, true) => "cancelled",
        (false, false) => "completed",
    };
    let usage = end.usage.as_ref();
    let token = |pick: fn(&Usage) -> Option<u64>, what: &str| -> Result<Option<i64>, EngineError> {
        usage.and_then(pick).map(|value| int(value, what)).transpose()
    };
    let input_tokens = token(|u| u.input_tokens, "input_tokens")?;
    let cache_read_tokens = token(|u| u.cache_read_tokens, "cache_read_tokens")?;
    let cache_write_tokens = token(|u| u.cache_write_tokens, "cache_write_tokens")?;
    let output_tokens = token(|u| u.output_tokens, "output_tokens")?;
    let reasoning_tokens = token(|u| u.reasoning_tokens, "reasoning_tokens")?;
    let cost_microusd = token(|u| u.cost_microusd, "cost_microusd")?;
    ctx.tx.execute(
        "UPDATE turns SET ended_at = ?2, outcome = ?3, report = ?4, input_tokens = ?5, cache_read_tokens = ?6, \
         cache_write_tokens = ?7, output_tokens = ?8, reasoning_tokens = ?9, cost_microusd = ?10, transcript_shard = ?11, \
         input = CASE WHEN ?3 = 'failed' THEN input END \
         WHERE id = ?1",
        params![
            turn.id,
            now,
            outcome,
            end.report.as_ref().map(Value::to_string),
            input_tokens,
            cache_read_tokens,
            cache_write_tokens,
            output_tokens,
            reasoning_tokens,
            cost_microusd,
            shard,
        ],
    )?;
    let mut rows = input_rows(s, &turn.id, input, end.injection.as_ref(), now)?;
    for block in &end.blocks {
        rows.push(&block.kind, origin_of(&block.kind), &block.summary, &block.content);
    }
    let blocks = rows.rows;
    let duration_ms = int(end.duration_ms, "duration_ms")?;
    let span_outcome = match outcome {
        "failed" => "error",
        "cancelled" => "cancelled",
        _ => "ok",
    };
    let mut main = turn_span(s, &turn, duration_ms, span_outcome);
    if main.kind == "llm_call" {
        main.input_tokens = input_tokens;
        main.cache_read_tokens = cache_read_tokens;
        main.cache_write_tokens = cache_write_tokens;
        main.output_tokens = output_tokens;
        main.reasoning_tokens = reasoning_tokens;
        main.cost_microusd = cost_microusd;
        main.ttft_ms = end.ttft_ms.map(|ttft| int(ttft, "ttft_ms")).transpose()?;
    }
    let (mut tools, busy) = tool_spans(s, &turn, &end.tool_spans)?;
    let mut spans = if main.kind == "llm_call" { llm_segments(main, &busy) } else { vec![main] };
    spans.append(&mut tools);
    spans.sort_by_key(|span| (span.started_at_ms, span.ended_at_ms));
    append_turn(
        ctx,
        appends,
        s,
        &turn,
        Appended {
            blocks,
            raw: Some(TurnRawRow {
                session_id: s.id.clone(),
                turn_id: turn.id.clone(),
                raw: end.raw.into_bytes(),
                at: now,
            }),
            spans,
        },
    )?;
    set_alive(ctx, notes, s, end.process_alive, "turn_ended")?;
    notes.push(Note::TurnEnded {
        session_id: s.id.clone(),
        turn_id: turn.id.clone(),
        stop: end.stop_reason.clone(),
        duration_ms: end.duration_ms,
        ttft_ms: end.ttft_ms,
    });
    if let Some(line) = &quota {
        if fail_over_or_back_off(ctx, notes, effects, appends, s, &turn.id, line)? {
            return settle(ctx, notes, effects, &load_session(ctx, &s.id)?, "quota_failover", None);
        }
        vacate(ctx, notes, effects, s)?;
        gate(ctx, notes, effects, &load_session(ctx, &s.id)?)?;
        arm(ctx, &s.id)?;
        orchestration::turn_lost(ctx, notes, effects, &turn.id, &format!("{QUOTA_EXHAUSTED}: {line}"))?;
        return settle(ctx, notes, effects, s, "quota_exhausted", None);
    }
    if let Some(plan) = policy {
        policy::fail_over(ctx, notes, effects, appends, s, &turn.id, plan)?;
        return settle(ctx, notes, effects, &load_session(ctx, &s.id)?, "policy_failover", None);
    }
    let idle_wake = turn.trigger == WAKE && end.tool_spans.is_empty();
    ctx.tx.execute(
        "UPDATE sessions SET restart_count = 0, quota_retries = CASE WHEN ?2 THEN 0 ELSE quota_retries END, \
         idle_wake_turns = CASE WHEN ?3 THEN idle_wake_turns + 1 ELSE 0 END WHERE id = ?1",
        params![s.id, !cancelled, idle_wake],
    )?;
    if input.handoff {
        return handed_off(ctx, notes, effects, appends, s, &end.stop_reason, &end.blocks, end.process_alive);
    }
    let scheduled = s.owner == "workflow" && s.schedulable && !cancelled && turn.trigger != CHAT;
    let (trigger, raised) = if scheduled {
        judge(ctx, notes, effects, s, end.report.as_ref(), inspected.as_ref())?
    } else {
        match subcall::turn_ended(ctx, s, turn.trigger == CHAT, cancelled, &end.blocks, end.report.as_ref())? {
            Some(error) => set_status(ctx, notes, s, "failed", Some(&error), "report_rejected")?,
            None => set_status(ctx, notes, s, "ready", None, "turn_ended")?,
        }
        ("turn_ended", None)
    };
    orchestration::turn_over(ctx, notes, effects, &s.id, &turn.id)?;
    let fault = match (raised, s.workflow_id.as_deref()) {
        (Some(raised), Some(workflow_id)) => orchestration::raise(ctx, notes, &s.id, workflow_id, raised)?,
        _ => None,
    };
    if hand_off(ctx, notes, effects, &s.id, end.context)?.is_none() {
        vacate(ctx, notes, effects, s)?;
        deliver(ctx, notes, effects, &s.id)?;
    }
    arm(ctx, &s.id)?;
    orchestration::stalled(ctx, notes, &s.id, &turn.id)?;
    match &fault {
        Some(fault) => settle(ctx, notes, effects, s, fault.trigger, Some((fault.kind, fault.reason.as_str()))),
        None => settle(ctx, notes, effects, s, trigger, None),
    }
}

pub(super) fn end_interrupted(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    turn: &TurnRow,
    reason: &str,
) -> Result<(), EngineError> {
    let now = ctx.clock.now_ms();
    let shard = active_shard(ctx)?;
    let kept: String = ctx
        .tx
        .query_row("SELECT input FROM turns WHERE id = ?1", params![turn.id], |row| row.get(0))?;
    let kept: Kept = serde_json::from_str(&kept).map_err(|e| {
        EngineError::new(INVALID_ARGUMENT, format!("turn {} keeps an input that does not parse: {e}: {kept}", turn.id))
    })?;
    ctx.tx.execute(
        "UPDATE turns SET ended_at = ?2, outcome = 'interrupted_restart', transcript_shard = ?3 WHERE id = ?1",
        params![turn.id, now, shard],
    )?;
    let input = TurnInput {
        blocks: kept.blocks,
        script: kept.script,
        inject: None,
        handoff: kept.handoff,
    };
    let mut rows = input_rows(s, &turn.id, &input, None, now)?;
    let message = format!("turn {} was interrupted before it ended", turn.id);
    rows.push(
        "system_info",
        None,
        &format!("{reason}: {message}"),
        &json!({ "code": reason, "message": message }),
    );
    let duration_ms = now - turn.started_at;
    append_turn(
        ctx,
        appends,
        s,
        turn,
        Appended {
            blocks: rows.rows,
            raw: None,
            spans: vec![turn_span(s, turn, duration_ms, INTERRUPTED)],
        },
    )?;
    notes.push(Note::TurnEnded {
        session_id: s.id.clone(),
        turn_id: turn.id.clone(),
        stop: INTERRUPTED.to_string(),
        duration_ms: u64::try_from(duration_ms).expect("a turn duration is not negative"),
        ttft_ms: None,
    });
    Ok(())
}

fn judge(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    report: Option<&Value>,
    inspected: Option<&Result<Inspection, InspectFailure>>,
) -> Result<(&'static str, Option<Raise>), EngineError> {
    let workflow_id = s.workflow_id.clone().expect("a workflow session has a workflow");
    let settled = check_report(ctx, s, report).and_then(|verdict| {
        let task = task_binding(ctx, notes, s, report, &verdict)?;
        let counted = stall_guard(ctx, s, verdict)?;
        let unread = match &counted.verdict {
            Verdict::Done(step, _) if !step.holds_the_node() => unread_instructions(ctx, &s.id)?,
            _ => 0,
        };
        if unread > 0 {
            return Ok((counted, None, task, unread));
        }
        let delivered = match &counted.verdict {
            Verdict::Done(..) => orchestration::delivery_gate(ctx, notes, &at(s), report, inspected)?,
            _ => None,
        };
        turn_end(ctx, notes, s, counted.verdict.state()).map(|()| (counted, delivered, task, unread))
    });
    match settled {
        Ok((counted, delivered, task, unread)) => {
            set_status(ctx, notes, s, "ready", None, "report")?;
            accepted(ctx, notes, s, &counted, task.as_deref())?;
            if unread > 0 {
                record(
                    ctx,
                    "workflow.handoff_deferred",
                    refs(s),
                    &format!(
                        "session {} reported done with {unread} unread instruction(s); it stays active and reads them before the chain moves on",
                        s.id
                    ),
                    json!({ "unread_instructions": unread }),
                )?;
                return Ok(("report", None));
            }
            match counted.verdict {
                Verdict::Done(step, next) => {
                    if let Some(verified) = delivered {
                        orchestration::verified(ctx, notes, &at(s), verified)?;
                    }
                    orchestration::advance(ctx, notes, effects, &at(s), step)?;
                    Ok(("report", next.map(Raise::Handoff)))
                }
                Verdict::Blocked(reason) => Ok(("report", Some(Raise::Blocked(reason)))),
                Verdict::Progress { wake_at } => {
                    if let Some(wake_at) = wake_at {
                        set_wake(ctx, s, wake_at)?;
                    }
                    Ok(("report", None))
                }
                Verdict::Waiting => Ok(("report", None)),
            }
        }
        Err(err) => {
            let error = format!("{}: {}", err.code, err.message);
            if s.task_state.as_deref() == Some(ACTIVE) {
                let rejections: i64 = ctx.tx.query_row(
                    "UPDATE sessions SET report_rejections = report_rejections + 1 WHERE id = ?1 RETURNING report_rejections",
                    params![s.id],
                    |row| row.get(0),
                )?;
                if rejections == 1 {
                    set_status(ctx, notes, s, "ready", None, "report_rejected")?;
                    bounce(ctx, notes, s, &err)?;
                } else {
                    set_status(ctx, notes, s, "failed", Some(&error), "report_rejected")?;
                }
            } else {
                set_status(ctx, notes, s, "ready", None, "report_rejected")?;
            }
            notes.push(Note::ReportRejected {
                workflow_id,
                session_id: s.id.clone(),
                code: err.code.clone(),
                message: err.message.clone(),
            });
            record(
                ctx,
                "workflow.report_rejected",
                refs(s),
                &format!("the report of session {} was rejected", s.id),
                json!({ "code": err.code, "message": err.message }),
            )?;
            Ok(("report_rejected", None))
        }
    }
}

fn accepted(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    s: &SessionRow,
    counted: &Counted,
    task: Option<&str>,
) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET report_rejections = 0, wake_reports = wake_reports + ?2, \
         idle_wake_turns = CASE WHEN ?3 THEN 0 ELSE idle_wake_turns END WHERE id = ?1",
        params![s.id, i64::from(counted.wake), counted.guard.is_some()],
    )?;
    let workflow_id = s.workflow_id.as_deref().expect("a workflow session has a workflow");
    if let Some(guard) = &counted.guard {
        notes.push(Note::StallGuard {
            session_id: s.id.clone(),
            workflow_id: workflow_id.to_string(),
            rule: guard.rule.to_string(),
            count: guard.count,
        });
        record(
            ctx,
            "session.stall_guard",
            refs(s),
            &format!("the progress report of session {} turned blocked by the stall guard", s.id),
            json!({ "rule": guard.rule, "count": guard.count }),
        )?;
    }
    if let Some(task_id) = task {
        ctx.tx.execute(
            "UPDATE workflows SET task_id = ?2 WHERE id = ?1 AND task_id IS NULL",
            params![workflow_id, task_id],
        )?;
        ctx.tx.execute(
            "UPDATE worktrees SET task_id = ?2 WHERE workflow_id = ?1 AND state = 'active'",
            params![workflow_id, task_id],
        )?;
        record(
            ctx,
            "workflow.task_bound",
            refs(s),
            &format!("workflow {workflow_id} bound task {task_id}"),
            json!({ "task_id": task_id }),
        )?;
    }
    Ok(())
}

fn bounce(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, err: &EngineError) -> Result<(), EngineError> {
    let text = format!(
        "The engine rejected your ail-report with {}: {}. Fix it and end this turn with a corrected ail-report; \
         another rejection fails this node.",
        err.code, err.message
    );
    enqueue(
        ctx,
        notes,
        s,
        "instruction",
        ENGINE,
        &json!({ "text": text, "code": err.code, "reason": err.message }),
    )
}

pub(super) fn turn_failed(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    turn_id: &str,
    input: &TurnInput,
    failure: TurnFailure,
) -> Result<(), EngineError> {
    let turn = running_turn(ctx, s, turn_id)?;
    if failure.code == DAEMON_RESTARTED {
        set_alive(ctx, notes, s, false, "daemon_restarted")?;
        return super::recover::interrupt(ctx, notes, effects, appends, &s.id, DAEMON_RESTARTED);
    }
    let now = ctx.clock.now_ms();
    let shard = active_shard(ctx)?;
    ctx.tx.execute(
        "UPDATE turns SET ended_at = ?2, outcome = 'failed', transcript_shard = ?3 WHERE id = ?1",
        params![turn.id, now, shard],
    )?;
    let detail = json!({
        "code": failure.code,
        "message": failure.message,
        "reason": failure.reason,
        "exit_code": failure.exit_code,
        "signal": failure.signal,
        "output_tail": failure.output_tail,
    });
    let mut rows = input_rows(s, &turn.id, input, failure.injection.as_ref(), now)?;
    rows.push(
        "system_info",
        None,
        &format!("{}: {}", failure.code, summary_of(&failure.message)),
        &detail,
    );
    let blocks = rows.rows;
    let duration_ms = match failure.duration_ms {
        Some(duration) => int(duration, "duration_ms")?,
        None => now - turn.started_at,
    };
    let outcome = if failure.reason.as_deref() == Some("timeout") { "timeout" } else { "error" };
    append_turn(
        ctx,
        appends,
        s,
        &turn,
        Appended {
            blocks,
            raw: Some(TurnRawRow {
                session_id: s.id.clone(),
                turn_id: turn.id.clone(),
                raw: failure.output_tail.clone().into_bytes(),
                at: now,
            }),
            spans: vec![turn_span(s, &turn, duration_ms, outcome)],
        },
    )?;
    notes.push(Note::TurnEnded {
        session_id: s.id.clone(),
        turn_id: turn.id.clone(),
        stop: failure.code.clone(),
        duration_ms: u64::try_from(duration_ms).expect("a turn duration is not negative"),
        ttft_ms: None,
    });
    if let Some(alive) = failure.process_alive {
        set_alive(ctx, notes, s, alive, "turn_failed")?;
    }
    let quota = if s.schedulable && turn.trigger != CHAT && !input.handoff {
        failure_hit(ctx, &failure)?
    } else {
        None
    };
    if quota.is_none()
        && turn.trigger != CHAT
        && !input.handoff
        && let Some(plan) = policy::failure_hit(ctx, s, &failure)?
    {
        policy::fail_over(ctx, notes, effects, appends, s, &turn.id, plan)?;
        return settle(ctx, notes, effects, &load_session(ctx, &s.id)?, "policy_failover", None);
    }
    let error = format!("{}: {}", failure.code, failure.message);
    if input.handoff {
        handoff_failed(ctx, notes, s, &error)?;
    }
    if let Some(line) = &quota
        && fail_over_or_back_off(ctx, notes, effects, appends, s, &turn.id, line)?
    {
        return settle(ctx, notes, effects, &load_session(ctx, &s.id)?, "quota_failover", None);
    }
    if quota.is_none() {
        set_status(ctx, notes, s, "failed", Some(&error), "turn_failed")?;
        ctx.tx.execute(
            "UPDATE sessions SET restart_count = 0 WHERE id = ?1",
            params![s.id],
        )?;
    }
    vacate(ctx, notes, effects, s)?;
    gate(ctx, notes, effects, &load_session(ctx, &s.id)?)?;
    arm(ctx, &s.id)?;
    orchestration::turn_lost(ctx, notes, effects, &turn.id, &error)?;
    settle(ctx, notes, effects, s, "turn_failed", None)
}
