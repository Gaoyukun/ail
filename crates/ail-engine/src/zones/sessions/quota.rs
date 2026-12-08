use ail_store::ReadConn;
use regex::Regex;
use rusqlite::params;
use serde_json::{Value, json};

use crate::engine::{Ctx, Ticked};
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::resume::retry;
use super::row::{SessionRow, load_session, record, refs, set_status};
use super::{Block, Note, QUOTA_EXHAUSTED, TurnFailure};

const FIRST_WAIT_MS: i64 = 10 * 60_000;
const MAX_DOUBLINGS: i64 = 16;
const DUE: &str = "quota_retry_at IS NOT NULL AND close_sent_at IS NULL";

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

pub(super) fn back_off(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, line: &str) -> Result<(), EngineError> {
    let retry_at = ctx.clock.now_ms() + (FIRST_WAIT_MS << s.quota_retries.min(MAX_DOUBLINGS));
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
