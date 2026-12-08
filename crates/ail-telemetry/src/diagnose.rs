use std::collections::BTreeMap;

use ail_store::{LogShard, ReadConn, ShardScope, SpanRow, StoreError};
use rusqlite::Params;

use crate::query::{
    Anomalies, BOTTLENECKS_MAX, BUCKET_MIN_MS, Bottleneck, CallSpan, DiagnoseTarget, Diagnosis, LeafEffort, LeafShare,
    PointKind, Precision, SPIKE_BUCKETS, SPIKE_FACTOR, SPIKES_MAX, SUMMARY_SPIKES_MAX, SessionCalls, SlowSpan,
    SpanKind, SpanOutcome, SpikeBucket, Tally, TopSlow, Window,
};
use crate::segment::{goal_rows, restore, session_page, whole_session_rows, window_stages, workflow_rows};
use crate::slice::{KINDS, Slicer, Usage, closed, effort, unknown, window_points};

const NO_USAGE: Usage = [None; 6];
const GOAL_EVENTS_SQL: &str = "SELECT kind, count(*) FROM point_events WHERE goal_id = ?1 GROUP BY kind";
const WORKFLOW_EVENTS_SQL: &str =
    "SELECT kind, count(*) FROM point_events WHERE goal_id = ?1 AND workflow_id = ?2 GROUP BY kind";
const SESSION_EVENTS_SQL: &str = "SELECT kind, count(*) FROM point_events WHERE session_id = ?1 GROUP BY kind";

pub(crate) enum Subject {
    Goal(String),
    Workflow { goal_id: String, workflow_id: String },
    Session(String),
}

impl Subject {
    pub(crate) fn scope(&self) -> ShardScope {
        match self {
            Subject::Goal(goal_id) | Subject::Workflow { goal_id, .. } => ShardScope::Goal(goal_id.clone()),
            Subject::Session(session_id) => ShardScope::Session(session_id.clone()),
        }
    }

    fn rows(&self, conn: &ReadConn<'_>) -> Result<Vec<SpanRow>, StoreError> {
        match self {
            Subject::Goal(goal_id) => goal_rows(conn, goal_id),
            Subject::Workflow { goal_id, workflow_id } => workflow_rows(conn, goal_id, workflow_id),
            Subject::Session(session_id) => whole_session_rows(conn, session_id),
        }
    }

    fn count_events(&self, conn: &ReadConn<'_>, events: &mut BTreeMap<PointKind, i64>) -> Result<(), StoreError> {
        match self {
            Subject::Goal(goal_id) => count_events(conn, GOAL_EVENTS_SQL, [goal_id], events),
            Subject::Workflow { goal_id, workflow_id } => {
                count_events(conn, WORKFLOW_EVENTS_SQL, [goal_id, workflow_id], events)
            }
            Subject::Session(session_id) => count_events(conn, SESSION_EVENTS_SQL, [session_id], events),
        }
    }
}

pub(crate) fn session_calls(
    shards: &[LogShard<'_>],
    session_id: &str,
    after_seq: i64,
    limit: usize,
) -> Result<SessionCalls, StoreError> {
    let (stages, next_cursor) = session_page(shards, session_id, after_seq, limit)?;
    Ok(SessionCalls {
        session_id: session_id.to_string(),
        items: stages.into_iter().map(call_span).collect::<Result<_, _>>()?,
        next_cursor,
    })
}

pub(crate) fn top_slow(shards: &[LogShard<'_>], window: Window, limit: u32) -> Result<TopSlow, StoreError> {
    let mut groups: [Vec<SpanRow>; 4] = Default::default();
    let mut tallies: BTreeMap<SpanKind, Tally> = BTreeMap::new();
    for shard in shards {
        for stage in window_stages(shard.conn, window.from_ms(), window.to_ms())? {
            if stage.is_postmortem {
                continue;
            }
            let kind = kind_of(&stage)?;
            let group = match kind {
                SpanKind::ToolCall => 0,
                SpanKind::ScriptExec => 1,
                SpanKind::BackgroundJob => 2,
                SpanKind::ResourceQueue => 3,
                _ => continue,
            };
            tallies.entry(kind).or_default().add(outcome_of(&stage)?, stage.duration_ms);
            groups[group].push(stage);
        }
    }
    let [tools, scripts, jobs, queues] = groups;
    Ok(TopSlow {
        window,
        limit,
        tools: slowest(tools, limit)?,
        scripts: slowest(scripts, limit)?,
        jobs: slowest(jobs, limit)?,
        queues: slowest(queues, limit)?,
        tallies,
    })
}

pub(crate) fn anomalies(shards: &[LogShard<'_>], window: Window) -> Result<Anomalies, StoreError> {
    let (from, to) = (window.from_ms(), window.to_ms());
    let mut spikes = Spikes::new(from, to);
    let mut outcomes: BTreeMap<SpanKind, BTreeMap<SpanOutcome, i64>> = BTreeMap::new();
    for shard in shards {
        for stage in window_stages(shard.conn, from, to)? {
            if stage.is_postmortem {
                continue;
            }
            let kind = kind_of(&stage)?;
            let outcome = outcome_of(&stage)?;
            if outcome.is_anomaly() {
                *outcomes.entry(kind).or_default().entry(outcome).or_default() += 1;
            }
            spikes.add(&stage, kind);
        }
    }
    let (points, points_truncated) = window_points(shards, from, to, None)?;
    Ok(Anomalies {
        window,
        bucket_ms: spikes.width,
        points,
        points_truncated,
        spikes: spikes.finish(SPIKES_MAX),
        outcomes,
    })
}

pub(crate) fn diagnosis(
    shards: &[LogShard<'_>],
    target: DiagnoseTarget,
    subject: &Subject,
    as_of_ms: i64,
) -> Result<Diagnosis, StoreError> {
    let mut rows = Vec::new();
    let mut events = BTreeMap::new();
    for shard in shards {
        rows.extend(subject.rows(shard.conn)?);
        subject.count_events(shard.conn, &mut events)?;
    }
    let stages: Vec<(SpanKind, SpanRow)> = restore(rows)
        .into_iter()
        .map(|stage| kind_of(&stage).map(|kind| (kind, stage)))
        .collect::<Result<_, _>>()?;
    let mut kinds = [0_i64; KINDS];
    let mut necks: BTreeMap<(SpanKind, Option<&str>), Bottleneck> = BTreeMap::new();
    let mut extent: Option<(i64, i64)> = None;
    for (kind, stage) in &stages {
        kinds[*kind as usize] += stage.duration_ms;
        if !kind.class().is_leaf() || stage.duration_ms == 0 {
            continue;
        }
        let neck = necks.entry((*kind, stage.name.as_deref())).or_insert_with(|| Bottleneck {
            kind: *kind,
            name: stage.name.clone(),
            count: 0,
            total_ms: 0,
            max_ms: 0,
        });
        neck.count += 1;
        neck.total_ms += stage.duration_ms;
        neck.max_ms = neck.max_ms.max(stage.duration_ms);
        extent = Some(match extent {
            Some((from, to)) => (from.min(stage.started_at_ms), to.max(stage.ended_at_ms)),
            None => (stage.started_at_ms, stage.ended_at_ms),
        });
    }
    let spikes = match extent {
        Some((from, to)) => {
            let mut spikes = Spikes::new(from, to);
            for (kind, stage) in &stages {
                spikes.add(stage, *kind);
            }
            spikes.finish(SUMMARY_SPIKES_MAX)
        }
        None => Vec::new(),
    };
    let mut bottlenecks: Vec<Bottleneck> = necks.into_values().collect();
    bottlenecks.sort_by(|a, b| b.total_ms.cmp(&a.total_ms).then_with(|| (a.kind, &a.name).cmp(&(b.kind, &b.name))));
    bottlenecks.truncate(BOTTLENECKS_MAX);
    let effort = effort(&kinds);
    Ok(Diagnosis {
        target,
        as_of_ms,
        leaf_share: leaf_share(&effort.leaves),
        effort,
        bottlenecks,
        spikes,
        events,
    })
}

struct Spikes {
    width: i64,
    slicer: Slicer,
}

impl Spikes {
    fn new(from: i64, to: i64) -> Spikes {
        let length = to.abs_diff(from);
        let minute = BUCKET_MIN_MS.unsigned_abs();
        let width = length.div_ceil(SPIKE_BUCKETS.unsigned_abs()).div_ceil(minute) * minute;
        let buckets = length.div_ceil(width) as usize;
        let width = i64::try_from(width).expect("a spike bucket is no wider than its window plus a minute");
        Spikes {
            width,
            slicer: Slicer::new(from, to, width, buckets),
        }
    }

    fn add(&mut self, stage: &SpanRow, kind: SpanKind) {
        if kind.class().is_leaf() && stage.duration_ms > 0 {
            self.slicer.add(stage.started_at_ms, stage.ended_at_ms, kind, &NO_USAGE);
        }
    }

    fn finish(self, max: usize) -> Vec<SpikeBucket> {
        let buckets = self.slicer.finish();
        let count = buckets.len() as i64;
        let mut totals: BTreeMap<SpanKind, i64> = BTreeMap::new();
        for bucket in &buckets {
            for (kind, ms) in &bucket.effort.kinds {
                *totals.entry(*kind).or_default() += ms;
            }
        }
        let mut spikes = Vec::new();
        for bucket in &buckets {
            for (&kind, &effort_ms) in &bucket.effort.kinds {
                let total = totals[&kind];
                if effort_ms * count >= SPIKE_FACTOR * total {
                    spikes.push(SpikeBucket {
                        from_ms: bucket.from_ms,
                        to_ms: bucket.to_ms,
                        kind,
                        effort_ms,
                        baseline_ms: total / count,
                    });
                }
            }
        }
        spikes.sort_by(|a, b| {
            (b.effort_ms - b.baseline_ms)
                .cmp(&(a.effort_ms - a.baseline_ms))
                .then_with(|| (a.from_ms, a.kind).cmp(&(b.from_ms, b.kind)))
        });
        spikes.truncate(max);
        spikes
    }
}

fn leaf_share(leaves: &LeafEffort) -> Option<LeafShare> {
    let total = leaves.active_compute_ms + leaves.async_background_ms + leaves.system_queue_wait_ms + leaves.human_wait_ms;
    if total == 0 {
        return None;
    }
    let share = |ms: i64| (ms as f64 * 1_000.0 / total as f64).round() / 1_000.0;
    Some(LeafShare {
        active_compute: share(leaves.active_compute_ms),
        async_background: share(leaves.async_background_ms),
        system_queue_wait: share(leaves.system_queue_wait_ms),
        human_wait: share(leaves.human_wait_ms),
    })
}

fn slowest(mut stages: Vec<SpanRow>, limit: u32) -> Result<Vec<SlowSpan>, StoreError> {
    stages.sort_by(|a, b| {
        b.duration_ms
            .cmp(&a.duration_ms)
            .then_with(|| (a.started_at_ms, &a.session_id, a.seq).cmp(&(b.started_at_ms, &b.session_id, b.seq)))
    });
    stages.truncate(limit as usize);
    stages.into_iter().map(slow_span).collect()
}

fn slow_span(stage: SpanRow) -> Result<SlowSpan, StoreError> {
    Ok(SlowSpan {
        kind: kind_of(&stage)?,
        precision: precision_of(&stage)?,
        outcome: outcome_of(&stage)?,
        session_id: stage.session_id,
        seq: stage.seq,
        goal_id: stage.goal_id,
        call_id: stage.call_id,
        name: stage.name,
        started_at_ms: stage.started_at_ms,
        duration_ms: stage.duration_ms,
    })
}

fn call_span(stage: SpanRow) -> Result<CallSpan, StoreError> {
    Ok(CallSpan {
        kind: kind_of(&stage)?,
        precision: precision_of(&stage)?,
        outcome: outcome_of(&stage)?,
        seq: stage.seq,
        turn_id: stage.turn_id,
        turn_seq: stage.turn_seq,
        batch_id: stage.batch_id,
        call_id: stage.call_id,
        name: stage.name,
        started_at_ms: stage.started_at_ms,
        duration_ms: stage.duration_ms,
        ended_at_ms: stage.ended_at_ms,
        is_postmortem: stage.is_postmortem,
        input_tokens: stage.input_tokens,
        cache_read_tokens: stage.cache_read_tokens,
        cache_write_tokens: stage.cache_write_tokens,
        output_tokens: stage.output_tokens,
        reasoning_tokens: stage.reasoning_tokens,
        ttft_ms: stage.ttft_ms,
        cost_microusd: stage.cost_microusd,
    })
}

fn kind_of(stage: &SpanRow) -> Result<SpanKind, StoreError> {
    SpanKind::parse(&stage.kind).ok_or_else(|| unknown("span kind", &stage.kind))
}

fn outcome_of(stage: &SpanRow) -> Result<SpanOutcome, StoreError> {
    SpanOutcome::parse(&stage.outcome).ok_or_else(|| unknown("span outcome", &stage.outcome))
}

fn precision_of(stage: &SpanRow) -> Result<Precision, StoreError> {
    Precision::parse(&stage.precision).ok_or_else(|| unknown("span precision", &stage.precision))
}

fn count_events<P: Params>(
    conn: &ReadConn<'_>,
    sql: &str,
    params: P,
    events: &mut BTreeMap<PointKind, i64>,
) -> Result<(), StoreError> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query(params)?;
    while let Some(row) = rows.next()? {
        let kind = closed(row, 0, "point event kind", PointKind::parse)?;
        *events.entry(kind).or_default() += row.get::<_, i64>(1)?;
    }
    Ok(())
}
