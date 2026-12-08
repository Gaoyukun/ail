use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard};

use ail_store::{HotDb, LogBatch, LogKind, SpanRow, Store, StoreError, TelemetryBatch};
use futures_util::future::BoxFuture;
use rusqlite::OptionalExtension;

use crate::error::TelemetryError;
use crate::segment::{SEGMENT_MAX_MS, segment};

pub trait SpanSink: Send + Sync {
    fn write(&self, batch: TelemetryBatch) -> BoxFuture<'_, Result<(), TelemetryError>>;
}

pub struct ShardSink {
    store: Store,
    last_seq: tokio::sync::Mutex<HashMap<String, i64>>,
}

impl ShardSink {
    pub fn new(store: Store) -> ShardSink {
        ShardSink {
            store,
            last_seq: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    async fn high_water(&self, sessions: Vec<String>) -> Result<Vec<(String, i64)>, TelemetryError> {
        self.store
            .read(HotDb::Desk, move |conn| {
                let mut found = Vec::with_capacity(sessions.len());
                for session in sessions {
                    let mark: Option<i64> = conn
                        .query_row("SELECT span_seq_hwm FROM sessions WHERE id = ?1", [session.as_str()], |row| row.get(0))
                        .optional()
                        .map_err(StoreError::from)?;
                    let Some(mark) = mark else {
                        return Err(TelemetryError::rejected(format!(
                            "spans of session {session}: desk.db has no such session to number its spans from"
                        )));
                    };
                    found.push((session, mark));
                }
                Ok(found)
            })
            .await
    }
}

fn check(span: &SpanRow) -> Result<(), TelemetryError> {
    if span.ended_at_ms != span.started_at_ms + span.duration_ms {
        return Err(TelemetryError::rejected(format!(
            "{} span of session {} ends at {} but starts at {} and lasts {} ms",
            span.kind, span.session_id, span.ended_at_ms, span.started_at_ms, span.duration_ms
        )));
    }
    Ok(())
}

fn check_row(row: &SpanRow) -> Result<(), TelemetryError> {
    if !(0..=SEGMENT_MAX_MS).contains(&row.duration_ms) {
        return Err(TelemetryError::rejected(format!(
            "{} row {} of session {} lasts {} ms; a telemetry row lasts 0 to {SEGMENT_MAX_MS} ms",
            row.kind, row.seq, row.session_id, row.duration_ms
        )));
    }
    Ok(())
}

impl SpanSink for ShardSink {
    fn write(&self, batch: TelemetryBatch) -> BoxFuture<'_, Result<(), TelemetryError>> {
        Box::pin(async move {
            let mut last_seq = self.last_seq.lock().await;
            let unseen: BTreeSet<String> = batch
                .spans
                .iter()
                .filter(|span| !last_seq.contains_key(&span.session_id))
                .map(|span| span.session_id.clone())
                .collect();
            if !unseen.is_empty() {
                let found = self.high_water(unseen.into_iter().collect()).await?;
                last_seq.extend(found);
            }
            let mut assigned: HashMap<String, i64> = HashMap::new();
            let mut rows = Vec::with_capacity(batch.spans.len());
            for span in batch.spans {
                check(&span)?;
                let last = assigned
                    .entry(span.session_id.clone())
                    .or_insert(last_seq[&span.session_id]);
                let segments = segment(span, *last + 1);
                *last += segments.len() as i64;
                rows.extend(segments);
            }
            for row in &rows {
                check_row(row)?;
            }
            self.store
                .append(
                    LogKind::Telemetry,
                    LogBatch::Telemetry(TelemetryBatch {
                        spans: rows,
                        points: batch.points,
                    }),
                )
                .await?;
            last_seq.extend(assigned);
            Ok(())
        })
    }
}

#[derive(Default)]
pub struct MemorySink {
    batches: Mutex<Vec<TelemetryBatch>>,
}

impl MemorySink {
    pub fn new() -> MemorySink {
        MemorySink::default()
    }

    pub fn batches(&self) -> Vec<TelemetryBatch> {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<TelemetryBatch>> {
        self.batches.lock().expect("the memory sink mutex is poisoned")
    }
}

impl SpanSink for MemorySink {
    fn write(&self, batch: TelemetryBatch) -> BoxFuture<'_, Result<(), TelemetryError>> {
        self.lock().push(batch);
        Box::pin(std::future::ready(Ok(())))
    }
}
