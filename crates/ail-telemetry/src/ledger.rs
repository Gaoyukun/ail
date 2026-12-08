use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Display;

use ail_store::{LogKind, PointEventRow, ReadonlyStore, ShardScope, SpanRow};

use crate::error::TelemetryError;
use crate::query::{PointKind, Precision, SpanKind, SpanOutcome};
use crate::segment::{SEGMENT_TAG, call_rows, restore, session_rows};

const IDLE_MS: i64 = 3_600_000;
const OPEN_END_MS: i64 = i64::MAX;

pub(crate) enum Refusal {
    Rejected {
        reason: &'static str,
        span_kind: String,
        message: String,
    },
    Failed(TelemetryError),
}

impl From<TelemetryError> for Refusal {
    fn from(err: TelemetryError) -> Self {
        Refusal::Failed(err)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Tool,
    BackgroundQueue,
    Job,
    Closed,
}

impl Next {
    fn name(self) -> &'static str {
        match self {
            Next::Tool => "a tool_call",
            Next::BackgroundQueue => "a background resource_queue",
            Next::Job => "a background_job",
            Next::Closed => "nothing",
        }
    }
}

#[derive(Debug, Clone)]
struct Link {
    session_id: String,
    end_ms: i64,
    next: Next,
}

#[derive(Debug, Clone)]
struct Covered {
    from_ms: i64,
    union: Vec<(i64, i64)>,
}

impl Covered {
    fn empty(from_ms: i64) -> Covered {
        Covered {
            from_ms,
            union: Vec::new(),
        }
    }

    fn add(&mut self, start_ms: i64, end_ms: i64) {
        if start_ms >= end_ms {
            return;
        }
        let first = self.union.partition_point(|&(_, end)| end < start_ms);
        let mut merged = (start_ms, end_ms);
        let mut last = first;
        while let Some(&(start, end)) = self.union.get(last).filter(|&&(start, _)| start <= merged.1) {
            merged = (merged.0.min(start), merged.1.max(end));
            last += 1;
        }
        self.union.splice(first..last, [merged]);
    }

    fn clash(&self, start_ms: i64, end_ms: i64) -> Option<(i64, i64)> {
        let at = self.union.partition_point(|&(_, end)| end <= start_ms);
        self.union
            .get(at)
            .copied()
            .filter(|&(start, end)| start.max(start_ms) < end.min(end_ms))
    }
}

pub(crate) struct Ledger {
    sessions: HashMap<String, Covered>,
    calls: HashMap<String, Link>,
    horizon_ms: i64,
}

pub(crate) struct Plan {
    sessions: Vec<(String, Covered)>,
    calls: Vec<(String, Link)>,
    horizon_ms: i64,
}

impl Default for Ledger {
    fn default() -> Self {
        Ledger {
            sessions: HashMap::new(),
            calls: HashMap::new(),
            horizon_ms: i64::MIN,
        }
    }
}

impl Ledger {
    pub(crate) async fn admit(
        &self,
        store: &ReadonlyStore,
        spans: &[SpanRow],
        points: &[PointEventRow],
    ) -> Result<Plan, Refusal> {
        if let Some((index, point)) = points
            .iter()
            .enumerate()
            .find(|(_, point)| PointKind::parse(&point.kind).is_none())
        {
            return Err(Refusal::Rejected {
                reason: "point_kind",
                span_kind: "point_event".to_string(),
                message: format!(
                    "point_kind: point #{index} of the batch at {} has kind {:?}, which is not one of the 10 point kinds",
                    point.at_ms, point.kind
                ),
            });
        }
        let mut kinds = Vec::with_capacity(spans.len());
        for (index, span) in spans.iter().enumerate() {
            kinds.push(check(span).map_err(|(reason, detail)| rejected(reason, index, span, detail))?);
        }
        let mut background = vec![false; spans.len()];
        let calls = self.chain(store, spans, &kinds, &mut background).await?;
        let sessions = self.foreground(store, spans, &background).await?;
        let horizon_ms = spans.iter().map(|span| span.ended_at_ms).fold(self.horizon_ms, i64::max);
        Ok(Plan {
            sessions,
            calls,
            horizon_ms,
        })
    }

    pub(crate) fn commit(&mut self, plan: Plan) {
        self.horizon_ms = plan.horizon_ms;
        self.sessions.extend(plan.sessions);
        self.calls.extend(plan.calls);
        let cut_ms = self.horizon_ms.saturating_sub(IDLE_MS);
        self.sessions.retain(|_, covered| {
            covered.union.retain(|&(_, end)| end > cut_ms);
            covered.from_ms = covered.from_ms.max(cut_ms);
            !covered.union.is_empty()
        });
        self.calls.retain(|_, link| link.end_ms >= cut_ms);
    }

    async fn chain(
        &self,
        store: &ReadonlyStore,
        spans: &[SpanRow],
        kinds: &[(SpanKind, SpanOutcome)],
        background: &mut [bool],
    ) -> Result<Vec<(String, Link)>, Refusal> {
        let mut calls: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, span) in spans.iter().enumerate() {
            if let Some(id) = span.call_id.as_deref() {
                calls.entry(id).or_default().push(index);
            }
        }
        for indexes in calls.values_mut() {
            indexes.sort_by_key(|&index| in_time(&spans[index]));
        }
        let unknown: BTreeSet<String> = calls
            .keys()
            .filter(|id| !self.calls.contains_key(**id))
            .map(|id| id.to_string())
            .collect();
        let earliest_ms = unknown
            .iter()
            .flat_map(|id| &calls[id.as_str()])
            .map(|&index| spans[index].started_at_ms)
            .min();
        let stored = match earliest_ms {
            Some(from_ms) => chains(store, unknown, from_ms).await?,
            None => HashMap::new(),
        };
        let mut links = Vec::with_capacity(calls.len());
        for (id, indexes) in calls {
            let first = indexes[0];
            let mut link = match (self.calls.get(id), stored.get(id)) {
                (Some(link), _) => Some(link.clone()),
                (None, Some(stages)) => {
                    Some(stored_link(id, stages).map_err(|detail| rejected("chain", first, &spans[first], detail))?)
                }
                (None, None) => None,
            };
            for index in indexes {
                let span = &spans[index];
                let (next, behind) = step(link.as_ref(), span, kinds[index])
                    .map_err(|detail| rejected("chain", index, span, format!("call {id}: {detail}")))?;
                background[index] = behind;
                link = Some(Link {
                    session_id: span.session_id.clone(),
                    end_ms: span.ended_at_ms,
                    next,
                });
            }
            links.push((id.to_string(), link.expect("a call of the batch has a stage")));
        }
        Ok(links)
    }

    async fn foreground(
        &self,
        store: &ReadonlyStore,
        spans: &[SpanRow],
        background: &[bool],
    ) -> Result<Vec<(String, Covered)>, Refusal> {
        let mut fronts: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, span) in spans.iter().enumerate().filter(|(index, _)| !background[*index]) {
            fronts.entry(span.session_id.as_str()).or_default().push(index);
        }
        for indexes in fronts.values() {
            for (at, &later) in indexes.iter().enumerate() {
                for &earlier in &indexes[..at] {
                    let (a, b) = (&spans[earlier], &spans[later]);
                    if overlaps(a, b) && !parallel(a, b) {
                        return Err(rejected(
                            "overlap",
                            later,
                            b,
                            format!(
                                "it overlaps {} {}..{} (span #{earlier}) of the same session",
                                a.kind, a.started_at_ms, a.ended_at_ms
                            ),
                        ));
                    }
                }
            }
        }
        let missing: BTreeMap<String, i64> = fronts
            .iter()
            .filter_map(|(session, indexes)| {
                let first_ms = indexes.iter().map(|&index| spans[index].started_at_ms).min()?;
                match self.sessions.get(*session) {
                    Some(covered) if covered.from_ms <= first_ms => None,
                    _ => Some((session.to_string(), first_ms)),
                }
            })
            .collect();
        let mut read = match missing.values().copied().min() {
            Some(from_ms) => covered_since(store, missing.into_keys().collect(), from_ms).await?,
            None => HashMap::new(),
        };
        let mut plan = Vec::with_capacity(fronts.len());
        for (session, indexes) in fronts {
            let known = self.sessions.get(session);
            let mut covered = match read.remove(session) {
                Some(mut covered) => {
                    for &(start, end) in known.map_or(&[][..], |known| known.union.as_slice()) {
                        covered.add(start, end);
                    }
                    covered
                }
                None => known.expect("a session not read back is covered in memory").clone(),
            };
            for &index in &indexes {
                let span = &spans[index];
                if let Some((start, end)) = covered.clash(span.started_at_ms, span.ended_at_ms) {
                    return Err(rejected(
                        "overlap",
                        index,
                        span,
                        format!("it overlaps the foreground time {start}..{end} already recorded for the session"),
                    ));
                }
            }
            for &index in &indexes {
                covered.add(spans[index].started_at_ms, spans[index].ended_at_ms);
            }
            plan.push((session.to_string(), covered));
        }
        Ok(plan)
    }
}

pub(crate) fn in_time(span: &SpanRow) -> (i64, i64) {
    (span.started_at_ms, span.ended_at_ms)
}

fn check(span: &SpanRow) -> Result<(SpanKind, SpanOutcome), (&'static str, String)> {
    let kind = SpanKind::parse(&span.kind)
        .ok_or_else(|| ("kind", format!("kind {:?} is not one of the 13 span kinds", span.kind)))?;
    let precision = Precision::parse(&span.precision).ok_or_else(|| {
        ("precision", format!("precision {:?} is not exact, acp_event or derived", span.precision))
    })?;
    let measured = precisions(kind);
    if !measured.contains(&precision) {
        let allowed: Vec<&str> = measured.iter().map(|precision| precision.name()).collect();
        return Err((
            "precision",
            format!("{} is measured {}, not {}", kind.name(), allowed.join(" or "), precision.name()),
        ));
    }
    let outcome = SpanOutcome::parse(&span.outcome)
        .ok_or_else(|| ("outcome", format!("outcome {:?} is not one of the 6 outcomes", span.outcome)))?;
    if outcome == SpanOutcome::Backgrounded && !matches!(kind, SpanKind::ToolCall | SpanKind::ResourceQueue) {
        return Err((
            "outcome",
            format!("{} does not go to the background; only tool_call and resource_queue are backgrounded", kind.name()),
        ));
    }
    if span.duration_ms < 0 || span.started_at_ms.checked_add(span.duration_ms) != Some(span.ended_at_ms) {
        return Err((
            "interval",
            format!(
                "it lasts {} ms; a span is closed: ended_at_ms = started_at_ms + duration_ms and duration_ms >= 0",
                span.duration_ms
            ),
        ));
    }
    let usage = [
        span.input_tokens,
        span.cache_read_tokens,
        span.cache_write_tokens,
        span.output_tokens,
        span.reasoning_tokens,
        span.ttft_ms,
    ];
    if kind != SpanKind::LlmCall && usage.iter().any(Option::is_some) {
        return Err((
            "usage",
            format!("{} carries tokens or ttft_ms, which belong to llm_call only", kind.name()),
        ));
    }
    if usage.iter().chain([&span.cost_microusd]).flatten().any(|value| *value < 0) {
        return Err(("usage", "tokens, ttft_ms and cost_microusd are never negative".to_string()));
    }
    match (span.reasoning_tokens, span.output_tokens) {
        (Some(reasoning), None) => {
            return Err((
                "usage",
                format!("reasoning_tokens {reasoning} come without output_tokens, which include them"),
            ));
        }
        (Some(reasoning), Some(output)) if reasoning > output => {
            return Err((
                "usage",
                format!("reasoning_tokens {reasoning} exceed output_tokens {output}, which include them"),
            ));
        }
        _ => {}
    }
    let chained = matches!(kind, SpanKind::ToolCall | SpanKind::ResourceQueue | SpanKind::BackgroundJob);
    match span.call_id.as_deref() {
        Some(id) if id.starts_with(SEGMENT_TAG) => Err((
            "call_id",
            format!("call_id {id:?} starts with {SEGMENT_TAG}, which marks stored segments"),
        )),
        Some(id) if !chained => Err((
            "chain",
            format!(
                "call_id {id:?} links resource_queue, tool_call and background_job only, not {}",
                kind.name()
            ),
        )),
        None if kind == SpanKind::BackgroundJob => Err((
            "chain",
            "background_job carries the call_id of the call it finishes".to_string(),
        )),
        None if outcome == SpanOutcome::Backgrounded => Err((
            "chain",
            format!("a backgrounded {} carries the call_id its background stage continues", kind.name()),
        )),
        _ => Ok((kind, outcome)),
    }
}

fn precisions(kind: SpanKind) -> &'static [Precision] {
    match kind {
        SpanKind::LlmCall | SpanKind::ToolCall => Precision::ALL,
        _ => &[Precision::Exact],
    }
}

fn step(link: Option<&Link>, span: &SpanRow, (kind, outcome): (SpanKind, SpanOutcome)) -> Result<(Next, bool), String> {
    if let Some(link) = link {
        if link.session_id != span.session_id {
            return Err(format!("the call belongs to session {}", link.session_id));
        }
        if link.next == Next::Closed {
            return Err(format!("the call already ended at {}", link.end_ms));
        }
        if span.started_at_ms != link.end_ms {
            return Err(format!(
                "the stage starts at {} but the call's previous stage ended at {}; the stages of a call join end to start",
                span.started_at_ms, link.end_ms
            ));
        }
    }
    let behind = match (link.map(|link| link.next), kind) {
        (None, SpanKind::ResourceQueue) | (None | Some(Next::Tool), SpanKind::ToolCall) => false,
        (Some(Next::BackgroundQueue), SpanKind::ResourceQueue) | (Some(Next::Job), SpanKind::BackgroundJob) => true,
        (None, _) => {
            return Err(format!("a call starts with resource_queue or tool_call, not {}", kind.name()));
        }
        (Some(next), _) => return Err(format!("{} comes next in the call, not {}", next.name(), kind.name())),
    };
    let next = match (kind, outcome) {
        (_, SpanOutcome::Backgrounded) if behind => {
            return Err(
                "the call is in the background already; only the stage that leaves the foreground is backgrounded"
                    .to_string(),
            );
        }
        (SpanKind::ResourceQueue, SpanOutcome::Ok) if behind => Next::Job,
        (SpanKind::ResourceQueue, SpanOutcome::Ok) => Next::Tool,
        (SpanKind::ResourceQueue, SpanOutcome::Backgrounded) => Next::BackgroundQueue,
        (SpanKind::ToolCall, SpanOutcome::Backgrounded) => Next::Job,
        _ => Next::Closed,
    };
    Ok((next, behind))
}

fn stored_link(id: &str, stages: &[SpanRow]) -> Result<Link, String> {
    let (last, earlier) = stages.split_last().expect("a stored call has a stage");
    let behind = earlier
        .iter()
        .any(|stage| stage.outcome == SpanOutcome::Backgrounded.name());
    let next = match (SpanKind::parse(&last.kind), SpanOutcome::parse(&last.outcome)) {
        (Some(SpanKind::BackgroundJob), _) => Next::Closed,
        (Some(SpanKind::ToolCall), Some(SpanOutcome::Backgrounded)) => Next::Job,
        (Some(SpanKind::ResourceQueue), Some(SpanOutcome::Ok)) if behind => Next::Job,
        (Some(SpanKind::ResourceQueue), Some(SpanOutcome::Ok)) => Next::Tool,
        (Some(SpanKind::ResourceQueue), Some(SpanOutcome::Backgrounded)) if !behind => Next::BackgroundQueue,
        (Some(SpanKind::ToolCall | SpanKind::ResourceQueue), _) => Next::Closed,
        _ => {
            return Err(format!(
                "the stored call {id} ends with a {} stage, which no call holds",
                last.kind
            ));
        }
    };
    Ok(Link {
        session_id: last.session_id.clone(),
        end_ms: last.ended_at_ms,
        next,
    })
}

fn stored_background(stage: &SpanRow, calls: &HashMap<String, Vec<SpanRow>>) -> bool {
    match SpanKind::parse(&stage.kind) {
        Some(SpanKind::BackgroundJob) => true,
        Some(SpanKind::ResourceQueue) => {
            stage.outcome != SpanOutcome::Backgrounded.name()
                && stage
                    .call_id
                    .as_deref()
                    .and_then(|id| calls.get(id))
                    .is_some_and(|chain| {
                        chain.iter().any(|earlier| {
                            earlier.outcome == SpanOutcome::Backgrounded.name()
                                && earlier.ended_at_ms <= stage.started_at_ms
                        })
                    })
        }
        _ => false,
    }
}

fn overlaps(a: &SpanRow, b: &SpanRow) -> bool {
    a.started_at_ms.max(b.started_at_ms) < a.ended_at_ms.min(b.ended_at_ms)
}

fn parallel(a: &SpanRow, b: &SpanRow) -> bool {
    a.kind == SpanKind::ToolCall.name()
        && b.kind == SpanKind::ToolCall.name()
        && a.batch_id.is_some()
        && a.batch_id == b.batch_id
}

fn rejected(reason: &'static str, index: usize, span: &SpanRow, detail: impl Display) -> Refusal {
    Refusal::Rejected {
        reason,
        span_kind: span.kind.clone(),
        message: format!(
            "{reason}: span #{index} of the batch, session {} ({} {}..{}): {detail}",
            span.session_id, span.kind, span.started_at_ms, span.ended_at_ms
        ),
    }
}

async fn covered_since(
    store: &ReadonlyStore,
    sessions: Vec<String>,
    from_ms: i64,
) -> Result<HashMap<String, Covered>, TelemetryError> {
    let wanted = sessions.clone();
    let stages = store
        .read_log(
            LogKind::Telemetry,
            ShardScope::Window {
                from_ms,
                to_ms: OPEN_END_MS,
            },
            move |shards| {
                let mut rows = Vec::new();
                for shard in shards {
                    for session in &wanted {
                        rows.extend(session_rows(shard.conn, session, from_ms)?);
                    }
                }
                Ok::<_, TelemetryError>(restore(rows))
            },
        )
        .await?;
    let queued: Vec<&SpanRow> = stages
        .iter()
        .filter(|stage| stage.kind == SpanKind::ResourceQueue.name() && stage.call_id.is_some())
        .collect();
    let calls = match queued.iter().map(|stage| stage.started_at_ms).min() {
        Some(earliest_ms) => {
            let ids = queued.iter().filter_map(|stage| stage.call_id.clone()).collect();
            chains(store, ids, earliest_ms).await?
        }
        None => HashMap::new(),
    };
    let mut covered: HashMap<String, Covered> = sessions
        .into_iter()
        .map(|session| (session, Covered::empty(from_ms)))
        .collect();
    for stage in stages.iter().filter(|stage| !stored_background(stage, &calls)) {
        covered
            .get_mut(&stage.session_id)
            .expect("only the asked sessions are read back")
            .add(stage.started_at_ms, stage.ended_at_ms);
    }
    Ok(covered)
}

async fn chains(
    store: &ReadonlyStore,
    ids: BTreeSet<String>,
    from_ms: i64,
) -> Result<HashMap<String, Vec<SpanRow>>, TelemetryError> {
    let mut found = call_stages(store, ids, from_ms).await?;
    let hidden: BTreeMap<String, i64> = found
        .iter()
        .filter_map(|(id, stages)| {
            let first = stages.first()?;
            (first.kind == SpanKind::ResourceQueue.name()
                && first.outcome != SpanOutcome::Backgrounded.name()
                && first.started_at_ms < from_ms
                && stages.get(1).is_none_or(|next| next.kind != SpanKind::ToolCall.name()))
                .then(|| (id.clone(), first.started_at_ms))
        })
        .collect();
    if let Some(earlier_ms) = hidden.values().copied().min() {
        found.extend(call_stages(store, hidden.into_keys().collect(), earlier_ms).await?);
    }
    Ok(found)
}

async fn call_stages(
    store: &ReadonlyStore,
    ids: BTreeSet<String>,
    from_ms: i64,
) -> Result<HashMap<String, Vec<SpanRow>>, TelemetryError> {
    let rows = store
        .read_log(
            LogKind::Telemetry,
            ShardScope::Window {
                from_ms,
                to_ms: OPEN_END_MS,
            },
            move |shards| {
                let mut rows = Vec::new();
                for shard in shards {
                    for id in &ids {
                        rows.extend(call_rows(shard.conn, id)?);
                    }
                }
                Ok::<_, TelemetryError>(rows)
            },
        )
        .await?;
    let mut found: HashMap<String, Vec<SpanRow>> = HashMap::new();
    for stage in restore(rows) {
        if let Some(id) = stage.call_id.clone() {
            found.entry(id).or_default().push(stage);
        }
    }
    for stages in found.values_mut() {
        stages.sort_by_key(|stage| (in_time(stage), stage.seq));
    }
    Ok(found)
}
