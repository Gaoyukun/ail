use std::collections::HashMap;

use ail_store::{LogShard, ReadConn, SpanRow, StoreError};
use rusqlite::types::Type;
use rusqlite::{Params, Row, params};

use crate::inflight::Stage;
use crate::query::{
    Effort, GoalWaterfall, POINTS_MAX, Panel, PanelBucket, PanelQuery, PointEvent, PointKind, SpanClass, SpanKind,
    Tokens, Tpm, WATERFALL_BARS_MAX, WaterfallBar, WaterfallSession,
};
use crate::segment::{SEGMENT_MAX_MS, restore};

pub(crate) const KINDS: usize = SpanKind::ALL.len();
const MINUTE_MS: f64 = 60_000.0;
const POINTS_READ: i64 = POINTS_MAX as i64 + 1;

macro_rules! panel_spans {
    ($goal:literal) => {
        concat!(
            "SELECT started_at_ms, ended_at_ms, kind, input_tokens, cache_read_tokens, cache_write_tokens, output_tokens, \
             reasoning_tokens, cost_microusd FROM spans WHERE ",
            $goal,
            "ended_at_ms >= ?1 AND ended_at_ms < ?2 AND started_at_ms < ?3 \
             AND (ended_at_ms > ?1 OR started_at_ms = ended_at_ms) AND is_postmortem <= ?4"
        )
    };
}

macro_rules! window_points {
    ($goal:literal) => {
        concat!(
            "SELECT at_ms, kind, goal_id, workflow_id, session_id, detail FROM point_events WHERE ",
            $goal,
            "at_ms >= ?1 AND at_ms < ?2 ORDER BY at_ms, id LIMIT ?3"
        )
    };
}

pub const PANEL_SQL: &str = panel_spans!("");
pub const GOAL_PANEL_SQL: &str = panel_spans!("goal_id = ?5 AND ");
pub const POINTS_SQL: &str = window_points!("");
const GOAL_POINTS_SQL: &str = window_points!("goal_id = ?4 AND ");
const WATERFALL_SQL: &str = "SELECT session_id, seq, workflow_id, call_id, kind, outcome, started_at_ms, duration_ms, \
     ended_at_ms FROM spans WHERE goal_id = ?1 AND is_postmortem = 0";

pub(crate) type Usage = [Option<i64>; 6];

pub(crate) struct PanelScan {
    query: PanelQuery,
    slicer: Slicer,
    points: Vec<PointEvent>,
    points_truncated: bool,
}

pub(crate) fn scan_panel(shards: &[LogShard<'_>], query: PanelQuery) -> Result<PanelScan, StoreError> {
    let window = query.window();
    let (from, to) = (window.from_ms(), window.to_ms());
    let upper = to.saturating_add(SEGMENT_MAX_MS);
    let postmortem = i64::from(query.include_postmortem());
    let mut slicer = Slicer::new(from, to, query.bucket_ms(), query.buckets() as usize);
    for shard in shards {
        match query.goal_id() {
            None => slicer.scan(shard.conn, PANEL_SQL, params![from, upper, to, postmortem])?,
            Some(goal_id) => slicer.scan(shard.conn, GOAL_PANEL_SQL, params![from, upper, to, postmortem, goal_id])?,
        }
    }
    let (points, points_truncated) = window_points(shards, from, to, query.goal_id())?;
    Ok(PanelScan {
        query,
        slicer,
        points,
        points_truncated,
    })
}

impl PanelScan {
    pub(crate) fn query(&self) -> &PanelQuery {
        &self.query
    }

    pub(crate) fn finish(self, inflight: &[Stage], as_of_ms: i64) -> Panel {
        let PanelScan {
            query,
            mut slicer,
            points,
            points_truncated,
        } = self;
        let cut = as_of_ms.min(slicer.to);
        for stage in inflight {
            slicer.add_inflight(stage.started_at_ms, cut, stage.kind);
        }
        Panel {
            window: query.window(),
            bucket_ms: query.bucket_ms(),
            goal_id: query.goal_id().map(str::to_string),
            include_postmortem: query.include_postmortem(),
            as_of_ms,
            buckets: slicer.finish(),
            points,
            points_truncated,
        }
    }
}

pub(crate) fn waterfall_rows(shards: &[LogShard<'_>], goal_id: &str) -> Result<Vec<SpanRow>, StoreError> {
    let mut rows = Vec::new();
    for shard in shards {
        let mut statement = shard.conn.prepare_cached(WATERFALL_SQL)?;
        let mut found = statement.query([goal_id])?;
        while let Some(row) = found.next()? {
            rows.push(SpanRow {
                session_id: row.get(0)?,
                seq: row.get(1)?,
                workflow_id: row.get(2)?,
                call_id: row.get(3)?,
                kind: row.get(4)?,
                outcome: row.get(5)?,
                started_at_ms: row.get(6)?,
                duration_ms: row.get(7)?,
                ended_at_ms: row.get(8)?,
                ..SpanRow::default()
            });
        }
    }
    Ok(rows)
}

pub(crate) fn goal_waterfall(
    rows: Vec<SpanRow>,
    inflight: Vec<Stage>,
    goal_id: &str,
    as_of_ms: i64,
) -> Result<GoalWaterfall, StoreError> {
    let mut lanes = Lanes::default();
    let mut bars = Vec::new();
    for stage in restore(rows) {
        let kind = SpanKind::parse(&stage.kind).ok_or_else(|| unknown("span kind", &stage.kind))?;
        let lane = lanes.add(stage.session_id, stage.workflow_id, stage.started_at_ms, kind, stage.duration_ms);
        bars.push((stage.started_at_ms, stage.ended_at_ms, lane, kind, false));
    }
    for stage in inflight.into_iter().filter(|stage| stage.started_at_ms <= as_of_ms) {
        let session_id = stage.session_id.expect("an in-flight stage of a goal belongs to a session of that goal");
        let lane = lanes.add(session_id, stage.workflow_id, stage.started_at_ms, stage.kind, as_of_ms - stage.started_at_ms);
        bars.push((stage.started_at_ms, as_of_ms, lane, stage.kind, true));
    }
    bars.sort_unstable();
    let truncated = bars.len() > WATERFALL_BARS_MAX;
    bars.truncate(WATERFALL_BARS_MAX);
    let mut sessions: Vec<(i64, WaterfallSession)> = lanes
        .lanes
        .into_iter()
        .map(|lane| {
            let session = WaterfallSession {
                session_id: lane.session_id,
                workflow_id: lane.workflow_id,
                effort: effort(&lane.kinds),
                bars: Vec::new(),
            };
            (lane.first_ms, session)
        })
        .collect();
    for (started_at_ms, ended_at_ms, lane, kind, inflight) in bars {
        sessions[lane].1.bars.push(WaterfallBar {
            kind,
            started_at_ms,
            ended_at_ms,
            inflight,
        });
    }
    sessions.sort_by(|(a_first, a), (b_first, b)| (a_first, &a.session_id).cmp(&(b_first, &b.session_id)));
    Ok(GoalWaterfall {
        goal_id: goal_id.to_string(),
        as_of_ms,
        sessions: sessions.into_iter().map(|(_, session)| session).collect(),
        truncated,
    })
}

#[derive(Default)]
struct Lanes {
    lanes: Vec<Lane>,
    index: HashMap<String, usize>,
}

impl Lanes {
    fn add(&mut self, session_id: String, workflow_id: Option<String>, started_at_ms: i64, kind: SpanKind, ms: i64) -> usize {
        let lane = match self.index.get(&session_id) {
            Some(&lane) => lane,
            None => {
                self.index.insert(session_id.clone(), self.lanes.len());
                self.lanes.push(Lane {
                    session_id,
                    workflow_id,
                    first_ms: started_at_ms,
                    kinds: [0; KINDS],
                });
                self.lanes.len() - 1
            }
        };
        let entry = &mut self.lanes[lane];
        entry.first_ms = entry.first_ms.min(started_at_ms);
        entry.kinds[kind as usize] += ms;
        lane
    }
}

struct Lane {
    session_id: String,
    workflow_id: Option<String>,
    first_ms: i64,
    kinds: [i64; KINDS],
}

pub(crate) fn window_points(
    shards: &[LogShard<'_>],
    from: i64,
    to: i64,
    goal_id: Option<&str>,
) -> Result<(Vec<PointEvent>, bool), StoreError> {
    let mut points = Vec::new();
    for shard in shards {
        match goal_id {
            None => points.extend(read_points(shard.conn, POINTS_SQL, params![from, to, POINTS_READ])?),
            Some(goal_id) => {
                points.extend(read_points(shard.conn, GOAL_POINTS_SQL, params![from, to, POINTS_READ, goal_id])?)
            }
        }
    }
    points.sort_by_key(|point| point.at_ms);
    let truncated = points.len() > POINTS_MAX;
    points.truncate(POINTS_MAX);
    Ok((points, truncated))
}

pub(crate) struct Slicer {
    from: i64,
    to: i64,
    width: i64,
    buckets: Vec<Bucket>,
}

#[derive(Default)]
struct Bucket {
    kinds: [i64; KINDS],
    inflight: [i64; KINDS],
    usage: Usage,
    wall: Wall,
}

#[derive(Default)]
struct Wall {
    spans: Vec<(i64, i64)>,
    unsorted: bool,
}

impl Slicer {
    pub(crate) fn new(from: i64, to: i64, width: i64, buckets: usize) -> Slicer {
        Slicer {
            from,
            to,
            width,
            buckets: (0..buckets).map(|_| Bucket::default()).collect(),
        }
    }

    fn scan<P: Params>(&mut self, conn: &ReadConn<'_>, sql: &str, params: P) -> Result<(), StoreError> {
        let mut statement = conn.prepare_cached(sql)?;
        let mut rows = statement.query(params)?;
        while let Some(row) = rows.next()? {
            let started: i64 = row.get(0)?;
            let ended: i64 = row.get(1)?;
            let kind = closed(row, 2, "span kind", SpanKind::parse)?;
            let usage: Usage = if kind == SpanKind::LlmCall {
                [row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?]
            } else {
                [None, None, None, None, None, row.get(8)?]
            };
            self.add(started, ended, kind, &usage);
        }
        Ok(())
    }

    pub(crate) fn add(&mut self, started: i64, ended: i64, kind: SpanKind, usage: &Usage) {
        self.put(started, ended, kind, usage, false);
    }

    fn add_inflight(&mut self, started: i64, cut: i64, kind: SpanKind) {
        if started.max(self.from) < cut {
            self.put(started, cut, kind, &[None; 6], true);
        }
    }

    fn put(&mut self, started: i64, ended: i64, kind: SpanKind, usage: &Usage, inflight: bool) {
        if started == ended {
            let index = self.index(started);
            self.buckets[index].take(usage, |value| value);
            return;
        }
        let from = started.max(self.from);
        let to = ended.min(self.to);
        let leaf = kind.class().is_leaf();
        for index in self.index(from)..=self.index(to - 1) {
            let (bucket_from, bucket_to) = bounds(self.from, self.width, self.to, index);
            let (piece_from, piece_to) = (from.max(bucket_from), to.min(bucket_to));
            let bucket = &mut self.buckets[index];
            bucket.kinds[kind as usize] += piece_to - piece_from;
            if inflight {
                bucket.inflight[kind as usize] += piece_to - piece_from;
            }
            if leaf {
                bucket.wall.add(piece_from, piece_to);
            }
            if piece_from == started && piece_to == ended {
                bucket.take(usage, |value| value);
            } else {
                bucket.take(usage, |value| share(value, started, ended, piece_from, piece_to));
            }
        }
    }

    fn index(&self, at: i64) -> usize {
        ((at - self.from) / self.width) as usize
    }

    pub(crate) fn finish(self) -> Vec<PanelBucket> {
        let Slicer { from, to, width, buckets } = self;
        buckets
            .into_iter()
            .enumerate()
            .map(|(index, bucket)| {
                let (from_ms, to_ms) = bounds(from, width, to, index);
                let [input, cache_read, cache_write, output, reasoning, cost] = bucket.usage;
                let tokens = Tokens {
                    input: input.unwrap_or(0),
                    cache_read: cache_read.unwrap_or(0),
                    cache_write: cache_write.unwrap_or(0),
                    output: output.unwrap_or(0),
                    reasoning,
                    cost_microusd: cost,
                };
                let minutes = (to_ms - from_ms) as f64 / MINUTE_MS;
                let tpm = Tpm {
                    total: (tokens.input + tokens.output + tokens.cache_read + tokens.cache_write) as f64 / minutes,
                    uncached: (tokens.input + tokens.output + tokens.cache_write) as f64 / minutes,
                    output: tokens.output as f64 / minutes,
                };
                PanelBucket {
                    from_ms,
                    to_ms,
                    effort: effort(&bucket.kinds),
                    inflight: effort(&bucket.inflight),
                    wall_ms: bucket.wall.total(),
                    tokens,
                    tpm,
                }
            })
            .collect()
    }
}

impl Bucket {
    fn take(&mut self, usage: &Usage, part: impl Fn(i64) -> i64) {
        for (sum, value) in self.usage.iter_mut().zip(usage) {
            if let Some(value) = value {
                *sum = Some(sum.unwrap_or(0) + part(*value));
            }
        }
    }
}

impl Wall {
    fn add(&mut self, from: i64, to: i64) {
        if self.unsorted || self.spans.last().is_some_and(|&(_, last_to)| to < last_to) {
            self.unsorted = true;
            self.spans.push((from, to));
            return;
        }
        let mut start = from;
        while let Some(&(span_from, span_to)) = self.spans.last() {
            if span_to < start {
                break;
            }
            start = start.min(span_from);
            self.spans.pop();
        }
        self.spans.push((start, to));
    }

    fn total(mut self) -> i64 {
        if self.unsorted {
            self.spans.sort_unstable();
        }
        let mut total = 0;
        let mut open: Option<(i64, i64)> = None;
        for (from, to) in self.spans {
            open = match open {
                Some((open_from, open_to)) if from <= open_to => Some((open_from, open_to.max(to))),
                Some((open_from, open_to)) => {
                    total += open_to - open_from;
                    Some((from, to))
                }
                None => Some((from, to)),
            };
        }
        total + open.map_or(0, |(open_from, open_to)| open_to - open_from)
    }
}

fn bounds(from: i64, width: i64, to: i64, index: usize) -> (i64, i64) {
    let bucket_from = from + index as i64 * width;
    (bucket_from, (bucket_from + width).min(to))
}

fn share(total: i64, started: i64, ended: i64, from: i64, to: i64) -> i64 {
    let length = i128::from(ended - started);
    let upto = |at: i64| i128::from(total) * i128::from(at - started) / length;
    i64::try_from(upto(to) - upto(from)).expect("a share of an i64 total fits in i64")
}

pub(crate) fn effort(kinds: &[i64; KINDS]) -> Effort {
    let mut effort = Effort::default();
    for (kind, ms) in SpanKind::ALL.iter().copied().zip(kinds.iter().copied()) {
        if ms == 0 {
            continue;
        }
        effort.kinds.insert(kind, ms);
        match kind.class() {
            SpanClass::ActiveCompute => effort.leaves.active_compute_ms += ms,
            SpanClass::AsyncBackground => effort.leaves.async_background_ms += ms,
            SpanClass::SystemQueueWait => effort.leaves.system_queue_wait_ms += ms,
            SpanClass::HumanWait => effort.leaves.human_wait_ms += ms,
            SpanClass::DelegatedWait if kind == SpanKind::SubSessionWait => effort.delegated.sub_session_wait_ms += ms,
            SpanClass::DelegatedWait => effort.delegated.child_workflow_wait_ms += ms,
        }
    }
    effort
}

fn read_points<P: Params>(conn: &ReadConn<'_>, sql: &str, params: P) -> Result<Vec<PointEvent>, StoreError> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query(params)?;
    let mut points = Vec::new();
    while let Some(row) = rows.next()? {
        points.push(PointEvent {
            at_ms: row.get(0)?,
            kind: closed(row, 1, "point event kind", PointKind::parse)?,
            goal_id: row.get(2)?,
            workflow_id: row.get(3)?,
            session_id: row.get(4)?,
            detail: row.get(5)?,
        });
    }
    Ok(points)
}

pub(crate) fn closed<T>(row: &Row<'_>, index: usize, what: &str, parse: fn(&str) -> Option<T>) -> Result<T, StoreError> {
    let text = row
        .get_ref(index)?
        .as_str()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(e)))?;
    parse(text).ok_or_else(|| unknown(what, text))
}

pub(crate) fn unknown(what: &str, text: &str) -> StoreError {
    StoreError::Io {
        context: format!("read a telemetry {what}"),
        message: format!("{text:?} is not a known {what}"),
    }
}
