use std::sync::LazyLock;

use ail_config::Official;
use ail_store::{LogBatch, ReadConn};
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::command::Effect;
use crate::engine::{Ctx, Ticked};
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::lifecycle::current_settings;
use super::policy::{
    FailoverPlan, QUOTA_FAILOVER_JOURNAL_KIND, RotateKind, already_rotated,
    resolve_vendor_fallback, rotate_in_place,
};
use super::resume::retry;
use super::row::{SessionRow, load_session, record, refs, set_status};
use super::truth::orchestrator;
use super::{Block, Note, QUOTA_EXHAUSTED, TurnFailure};

const FIRST_WAIT_MS: i64 = 10 * 60_000;
const IMMINENT_RESET_MAX_MS: i64 = 20 * 60_000;
const RESET_BUFFER_MS: i64 = 5_000;
const MAX_DOUBLINGS: i64 = 16;
const DUE: &str = "quota_retry_at IS NOT NULL AND close_sent_at IS NULL";
const POOL_ROTATE_JOURNAL_KIND: &str = "session.quota_pool_rotate";
const POOL_ROTATE_NOTE: &str = "The previous provider account hit a rate/quota limit. This session has rotated \
     to another account in the quota pool within the same worktree. Inspect existing files or commits and continue.";
const VENDOR_FAILOVER_NOTE: &str = "The previous provider's account pool is exhausted. This session has switched \
     in-place to a heterogeneous fallback harness in the same worktree. Inspect existing files or commits and continue.";

static REL_RESET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:resets?|try\s+again|retry(?:\s+after)?)\s+in\s+(?:(\d+)\s*h(?:ours?|rs?)?\b\s*)?(?:(\d+)\s*m(?:in(?:ute)?s?)?\b\s*)?(?:(\d+)\s*s(?:ec(?:ond)?s?)?\b)?",
    )
    .expect("valid relative reset regex")
});

static ISO_RESET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{4}-\d{2}-\d{2}[Tt]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:[Zz]|[+-]\d{2}:?\d{2})")
        .expect("valid rfc3339 regex")
});

fn rules(ctx: &Ctx<'_>) -> Result<Vec<Regex>, EngineError> {
    ctx.official
        .quota_rules()
        .iter()
        .map(|rule| {
            Regex::new(rule).map_err(|e| {
                EngineError::new(INVALID_ARGUMENT, format!("quota rule {rule:?} is not a regular expression: {e}"))
            })
        })
        .collect()
}

fn first_hit<'a>(rules: &[Regex], lines: impl Iterator<Item = &'a str>) -> Option<String> {
    lines
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .find(|line| rules.iter().any(|rule| rule.is_match(line)))
        .map(str::to_string)
}

pub(super) fn reply_hit(ctx: &Ctx<'_>, blocks: &[Block]) -> Result<Option<String>, EngineError> {
    let reply = blocks
        .iter()
        .filter(|block| block.kind == "assistant_message")
        .filter_map(|block| block.content.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let last = reply.lines().map(str::trim).rfind(|line| !line.is_empty());
    Ok(first_hit(&rules(ctx)?, last.into_iter()))
}

pub(super) fn failure_hit(ctx: &Ctx<'_>, failure: &TurnFailure) -> Result<Option<String>, EngineError> {
    Ok(first_hit(&rules(ctx)?, failure.message.lines().chain(failure.output_tail.lines())))
}

fn has_quota_pool(official: &Official, harness: &str) -> bool {
    let Some(def) = official.harness(harness) else {
        return false;
    };
    def.prep.iter().any(|step| {
        step.step == "select_quota_home"
            && step
                .params
                .get("candidates")
                .and_then(Value::as_array)
                .is_some_and(|c| c.len() >= 2)
    })
}

fn state_recoverable_across_epoch(ctx: &Ctx<'_>, s: &SessionRow) -> Result<bool, EngineError> {
    if orchestrator(ctx, s)?.is_some() {
        return Ok(true);
    }
    let Some(workflow_id) = s.workflow_id.as_deref() else {
        return Ok(false);
    };
    let closing_mode: Option<String> = ctx
        .tx
        .query_row(
            "SELECT closing_mode FROM workflows WHERE id = ?1",
            params![workflow_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(closing_mode.as_deref() == Some("git_archive"))
}

fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let (date, rest) = raw.trim().split_once(['T', 't'])?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (time_part, offset_s) = if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t, 0_i64)
    } else if let Some(idx) = rest.rfind(['+', '-']) {
        let (t, tz) = rest.split_at(idx);
        let sign = if tz.starts_with('-') { -1_i64 } else { 1_i64 };
        let tz = &tz[1..];
        let (th, tm) = if let Some((h, m)) = tz.split_once(':') {
            (h, m)
        } else if tz.len() == 4 {
            (&tz[..2], &tz[2..])
        } else {
            return None;
        };
        let (th, tm): (i64, i64) = (th.parse().ok()?, tm.parse().ok()?);
        if !(0..=23).contains(&th) || !(0..=59).contains(&tm) {
            return None;
        }
        (t, sign * (th * 3600 + tm * 60))
    } else {
        return None;
    };
    let mut t = time_part.split('.').next()?.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days * 86_400 + hour * 3_600 + minute * 60 + second - offset_s).checked_mul(1000)
}

pub(super) fn parse_reset_wait_ms(now_ms: i64, line: &str) -> Option<i64> {
    if let Some(caps) = REL_RESET_RE.captures(line) {
        let h = caps.get(1).and_then(|m| m.as_str().parse::<i64>().ok()).unwrap_or(0);
        let m = caps.get(2).and_then(|m| m.as_str().parse::<i64>().ok()).unwrap_or(0);
        let s = caps.get(3).and_then(|m| m.as_str().parse::<i64>().ok()).unwrap_or(0);
        let ms = (h * 3600 + m * 60 + s) * 1000;
        if ms > 0 {
            return Some(ms + RESET_BUFFER_MS);
        }
    }
    for m in ISO_RESET_RE.find_iter(line) {
        if let Some(ts_ms) = parse_rfc3339_ms(m.as_str())
            && ts_ms > now_ms
        {
            return Some((ts_ms - now_ms) + RESET_BUFFER_MS);
        }
    }
    None
}

fn back_off_with_wait(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    s: &SessionRow,
    line: &str,
    wait_ms: i64,
) -> Result<(), EngineError> {
    let retry_at = ctx.clock.now_ms() + wait_ms;
    let retries = s.quota_retries + 1;
    set_status(ctx, notes, s, "failed", Some(&format!("{QUOTA_EXHAUSTED}: {line}")), "quota_exhausted")?;
    ctx.tx.execute(
        "UPDATE sessions SET quota_retry_at = ?2, quota_retries = ?3 WHERE id = ?1",
        params![s.id, retry_at, retries],
    )?;
    record(
        ctx,
        "session.quota_backoff",
        refs(s),
        &format!("session {} ran out of provider quota; retry {retries} at {retry_at}", s.id),
        json!({ "line": line, "retry_at": retry_at, "retries": retries }),
    )
}

pub(super) fn back_off(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, line: &str) -> Result<(), EngineError> {
    let max_wait = FIRST_WAIT_MS << MAX_DOUBLINGS;
    let wait_ms = parse_reset_wait_ms(ctx.clock.now_ms(), line)
        .map(|ms| ms.min(max_wait))
        .unwrap_or_else(|| FIRST_WAIT_MS << s.quota_retries.min(MAX_DOUBLINGS));
    back_off_with_wait(ctx, notes, s, line, wait_ms)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn fail_over_or_back_off(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    turn_id: &str,
    line: &str,
) -> Result<bool, EngineError> {
    let now_ms = ctx.clock.now_ms();
    let parsed_wait = parse_reset_wait_ms(now_ms, line);
    if let Some(wait_ms) = parsed_wait
        && wait_ms <= IMMINENT_RESET_MAX_MS + RESET_BUFFER_MS
    {
        back_off_with_wait(ctx, notes, s, line, wait_ms)?;
        return Ok(false);
    }

    if s.owner == "workflow"
        && s.schedulable
        && s.close_sent_at.is_none()
        && !s.close_failed
        && !already_rotated(ctx, &s.id, QUOTA_FAILOVER_JOURNAL_KIND)?
    {
        if s.quota_retries == 0
            && has_quota_pool(ctx.official, &s.harness)
            && state_recoverable_across_epoch(ctx, s)?
        {
            rotate_in_place(
                ctx,
                notes,
                effects,
                appends,
                s,
                turn_id,
                FailoverPlan {
                    client: s.client.clone(),
                    harness: s.harness.clone(),
                    settings: current_settings(ctx, s)?,
                    line: line.to_string(),
                },
                RotateKind {
                    journal_kind: POOL_ROTATE_JOURNAL_KIND,
                    trigger: "quota_pool_rotate",
                    lost_prefix: QUOTA_EXHAUSTED,
                    resume_note: POOL_ROTATE_NOTE,
                    quota_retries: 1,
                },
            )?;
            return Ok(true);
        }

        if let Some((target_client, target_harness, target_settings)) =
            resolve_vendor_fallback(ctx, s)?
        {
            rotate_in_place(
                ctx,
                notes,
                effects,
                appends,
                s,
                turn_id,
                FailoverPlan {
                    client: target_client,
                    harness: target_harness,
                    settings: target_settings,
                    line: line.to_string(),
                },
                RotateKind {
                    journal_kind: QUOTA_FAILOVER_JOURNAL_KIND,
                    trigger: "quota_failover",
                    lost_prefix: QUOTA_EXHAUSTED,
                    resume_note: VENDOR_FAILOVER_NOTE,
                    quota_retries: 0,
                },
            )?;
            return Ok(true);
        }
    }

    back_off(ctx, notes, s, line)?;
    Ok(false)
}

pub(super) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(conn.query_row(
        &format!("SELECT MIN(quota_retry_at) FROM sessions WHERE {DUE}"),
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let due = ctx
        .tx
        .prepare(&format!(
            "SELECT id FROM sessions WHERE {DUE} AND quota_retry_at <= ?1 ORDER BY quota_retry_at, id"
        ))?
        .query_map(params![ctx.clock.now_ms()], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for session_id in due {
        let s = load_session(ctx, &session_id)?;
        retry(ctx, &mut ticked.notes, &mut ticked.effects, &s, "quota_retry")?;
    }
    Ok(())
}
