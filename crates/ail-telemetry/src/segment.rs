use std::collections::{BTreeMap, BTreeSet};

use ail_store::{LogShard, ReadConn, SpanRow, StoreError};
use rusqlite::params;

pub const SEGMENT_MAX_MS: i64 = 21_600_000;
pub const SEGMENT_TAG: &str = "__seg:";

macro_rules! select_spans {
    ($filter:literal) => {
        concat!(
            "SELECT session_id, seq, goal_id, workflow_id, turn_id, turn_seq, batch_id, call_id, kind, name, precision, \
             started_at_ms, duration_ms, ended_at_ms, outcome, is_postmortem, input_tokens, cache_read_tokens, \
             cache_write_tokens, output_tokens, reasoning_tokens, ttft_ms, cost_microusd FROM spans WHERE ",
            $filter
        )
    };
}

pub const WINDOW_SQL: &str = select_spans!(
    "ended_at_ms >= ?1 AND ended_at_ms < ?2 AND started_at_ms < ?3 AND (ended_at_ms > ?1 OR started_at_ms = ended_at_ms)"
);
pub const CALL_SQL: &str = select_spans!("call_id = ?1");
const SESSION_SQL: &str = select_spans!("session_id = ?1 AND ended_at_ms > ?2");
const CALLS_SQL: &str = select_spans!("session_id = ?1 AND seq > ?2 ORDER BY seq");
const GOAL_SQL: &str = select_spans!("goal_id = ?1 AND is_postmortem = 0");
const WORKFLOW_SQL: &str = select_spans!("goal_id = ?1 AND workflow_id = ?2 AND is_postmortem = 0");
const SESSION_ALL_SQL: &str = select_spans!("session_id = ?1 AND is_postmortem = 0");

pub(crate) fn segment(span: SpanRow, first_seq: i64) -> Vec<SpanRow> {
    if span.duration_ms <= SEGMENT_MAX_MS {
        return vec![SpanRow { seq: first_seq, ..span }];
    }
    let count = span.duration_ms / SEGMENT_MAX_MS + i64::from(span.duration_ms % SEGMENT_MAX_MS != 0);
    let lengths: Vec<i64> = (0..count)
        .map(|index| (span.duration_ms - index * SEGMENT_MAX_MS).min(SEGMENT_MAX_MS))
        .collect();
    let call_id = span
        .call_id
        .clone()
        .unwrap_or_else(|| format!("{SEGMENT_TAG}{}:{first_seq}", span.session_id));
    let input = spread(span.input_tokens, &lengths);
    let cache_read = spread(span.cache_read_tokens, &lengths);
    let cache_write = spread(span.cache_write_tokens, &lengths);
    let reasoning = spread(span.reasoning_tokens, &lengths);
    let output = match (span.output_tokens, span.reasoning_tokens) {
        (Some(output), Some(reasoning)) => shares(output - reasoning, &lengths)
            .into_iter()
            .zip(shares(reasoning, &lengths))
            .map(|(plain, reasoning)| Some(plain + reasoning))
            .collect(),
        (output, _) => spread(output, &lengths),
    };
    let cost = spread(span.cost_microusd, &lengths);
    let mut started = span.started_at_ms;
    let mut segments = Vec::with_capacity(lengths.len());
    for (index, length) in lengths.iter().enumerate() {
        segments.push(SpanRow {
            seq: first_seq + index as i64,
            call_id: Some(call_id.clone()),
            started_at_ms: started,
            duration_ms: *length,
            ended_at_ms: started + length,
            input_tokens: input[index],
            cache_read_tokens: cache_read[index],
            cache_write_tokens: cache_write[index],
            output_tokens: output[index],
            reasoning_tokens: reasoning[index],
            ttft_ms: if index == 0 { span.ttft_ms } else { None },
            cost_microusd: cost[index],
            ..span.clone()
        });
        started += length;
    }
    segments
}

fn spread(total: Option<i64>, lengths: &[i64]) -> Vec<Option<i64>> {
    match total {
        Some(total) => shares(total, lengths).into_iter().map(Some).collect(),
        None => vec![None; lengths.len()],
    }
}

fn shares(total: i64, lengths: &[i64]) -> Vec<i64> {
    let duration: i128 = lengths.iter().map(|length| i128::from(*length)).sum();
    let mut elapsed = 0_i128;
    let mut given = 0_i128;
    lengths
        .iter()
        .map(|length| {
            elapsed += i128::from(*length);
            let upto = i128::from(total) * elapsed / duration;
            let share = upto - given;
            given = upto;
            i64::try_from(share).expect("a share of an i64 total fits in i64")
        })
        .collect()
}

pub fn restore(mut rows: Vec<SpanRow>) -> Vec<SpanRow> {
    rows.sort_by(|a, b| (&a.session_id, a.seq).cmp(&(&b.session_id, b.seq)));
    let mut stages = Stages::default();
    let mut restored = Vec::with_capacity(rows.len());
    for row in rows {
        restored.extend(stages.push(row));
    }
    restored.extend(stages.finish());
    restored
}

#[derive(Default)]
struct Stages {
    open: Option<SpanRow>,
    tail: (i64, i64),
}

impl Stages {
    fn push(&mut self, row: SpanRow) -> Option<SpanRow> {
        let tail = std::mem::replace(&mut self.tail, (row.seq, row.duration_ms));
        match self.open.as_mut() {
            Some(stage) if continues(stage, tail, &row) => {
                absorb(stage, &row);
                None
            }
            _ => self.open.replace(row).map(untagged),
        }
    }

    fn last_seq(&self) -> i64 {
        self.tail.0
    }

    fn finish(self) -> Option<SpanRow> {
        self.open.map(untagged)
    }
}

fn untagged(mut stage: SpanRow) -> SpanRow {
    if stage.call_id.as_deref().is_some_and(|id| id.starts_with(SEGMENT_TAG)) {
        stage.call_id = None;
    }
    stage
}

fn continues(stage: &SpanRow, (tail_seq, tail_duration_ms): (i64, i64), row: &SpanRow) -> bool {
    row.call_id.is_some()
        && stage.call_id == row.call_id
        && stage.session_id == row.session_id
        && stage.kind == row.kind
        && stage.outcome == row.outcome
        && tail_seq + 1 == row.seq
        && stage.ended_at_ms == row.started_at_ms
        && tail_duration_ms == SEGMENT_MAX_MS
}

fn absorb(stage: &mut SpanRow, row: &SpanRow) {
    stage.ended_at_ms = row.ended_at_ms;
    stage.duration_ms = stage.ended_at_ms - stage.started_at_ms;
    stage.input_tokens = sum(stage.input_tokens, row.input_tokens);
    stage.cache_read_tokens = sum(stage.cache_read_tokens, row.cache_read_tokens);
    stage.cache_write_tokens = sum(stage.cache_write_tokens, row.cache_write_tokens);
    stage.output_tokens = sum(stage.output_tokens, row.output_tokens);
    stage.reasoning_tokens = sum(stage.reasoning_tokens, row.reasoning_tokens);
    stage.cost_microusd = sum(stage.cost_microusd, row.cost_microusd);
}

fn sum(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

pub fn window_stages(conn: &ReadConn<'_>, from_ms: i64, to_ms: i64) -> Result<Vec<SpanRow>, StoreError> {
    let hits = spans(conn, WINDOW_SQL, [from_ms, to_ms.saturating_add(SEGMENT_MAX_MS), to_ms])?;
    let open: BTreeSet<&str> = hits
        .iter()
        .filter(|row| row.started_at_ms <= from_ms || (row.duration_ms == SEGMENT_MAX_MS && row.ended_at_ms >= to_ms))
        .filter_map(|row| row.call_id.as_deref())
        .collect();
    let mut rows = BTreeMap::new();
    for call_id in open {
        for row in call_rows(conn, call_id)? {
            rows.insert((row.session_id.clone(), row.seq), row);
        }
    }
    for row in hits {
        rows.insert((row.session_id.clone(), row.seq), row);
    }
    Ok(restore(rows.into_values().collect())
        .into_iter()
        .filter(|stage| {
            stage.ended_at_ms >= from_ms
                && stage.started_at_ms < to_ms
                && (stage.ended_at_ms > from_ms || stage.started_at_ms == stage.ended_at_ms)
        })
        .collect())
}

pub(crate) fn call_rows(conn: &ReadConn<'_>, call_id: &str) -> Result<Vec<SpanRow>, StoreError> {
    spans(conn, CALL_SQL, [call_id])
}

pub(crate) fn session_rows(conn: &ReadConn<'_>, session_id: &str, from_ms: i64) -> Result<Vec<SpanRow>, StoreError> {
    spans(conn, SESSION_SQL, params![session_id, from_ms])
}

pub(crate) fn session_page(
    shards: &[LogShard<'_>],
    session_id: &str,
    after_seq: i64,
    limit: usize,
) -> Result<(Vec<SpanRow>, Option<i64>), StoreError> {
    let mut stages = Stages::default();
    let mut page = Vec::with_capacity(limit);
    for shard in shards {
        let mut statement = shard.conn.prepare_cached(CALLS_SQL)?;
        let mut rows = statement.query(params![session_id, after_seq])?;
        while let Some(row) = rows.next()? {
            let last_seq = stages.last_seq();
            if let Some(stage) = stages.push(span_row(row)?) {
                page.push(stage);
                if page.len() == limit {
                    return Ok((page, Some(last_seq)));
                }
            }
        }
    }
    page.extend(stages.finish());
    Ok((page, None))
}

pub(crate) fn goal_rows(conn: &ReadConn<'_>, goal_id: &str) -> Result<Vec<SpanRow>, StoreError> {
    spans(conn, GOAL_SQL, [goal_id])
}

pub(crate) fn workflow_rows(conn: &ReadConn<'_>, goal_id: &str, workflow_id: &str) -> Result<Vec<SpanRow>, StoreError> {
    spans(conn, WORKFLOW_SQL, [goal_id, workflow_id])
}

pub(crate) fn whole_session_rows(conn: &ReadConn<'_>, session_id: &str) -> Result<Vec<SpanRow>, StoreError> {
    spans(conn, SESSION_ALL_SQL, [session_id])
}

fn spans<P: rusqlite::Params>(conn: &ReadConn<'_>, sql: &str, params: P) -> Result<Vec<SpanRow>, StoreError> {
    let mut statement = conn.prepare_cached(sql)?;
    let rows = statement.query_map(params, span_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn span_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SpanRow> {
    Ok(SpanRow {
        session_id: row.get(0)?,
        seq: row.get(1)?,
        goal_id: row.get(2)?,
        workflow_id: row.get(3)?,
        turn_id: row.get(4)?,
        turn_seq: row.get(5)?,
        batch_id: row.get(6)?,
        call_id: row.get(7)?,
        kind: row.get(8)?,
        name: row.get(9)?,
        precision: row.get(10)?,
        started_at_ms: row.get(11)?,
        duration_ms: row.get(12)?,
        ended_at_ms: row.get(13)?,
        outcome: row.get(14)?,
        is_postmortem: row.get(15)?,
        input_tokens: row.get(16)?,
        cache_read_tokens: row.get(17)?,
        cache_write_tokens: row.get(18)?,
        output_tokens: row.get(19)?,
        reasoning_tokens: row.get(20)?,
        ttft_ms: row.get(21)?,
        cost_microusd: row.get(22)?,
    })
}
