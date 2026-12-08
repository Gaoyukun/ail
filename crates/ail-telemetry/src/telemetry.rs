use std::sync::Arc;

use ail_store::{HotDb, LogKind, PointEventRow, ReadonlyStore, ShardScope, SpanRow, StoreError, TelemetryBatch};
use rusqlite::OptionalExtension;
use tokio::sync::Mutex;

use crate::diagnose::{self, Subject};
use crate::error::TelemetryError;
use crate::inflight;
use crate::ledger::{Ledger, Refusal, in_time};
use crate::query::{
    Anomalies, DiagnoseTarget, Diagnosis, GoalWaterfall, Panel, PanelQuery, SessionCalls, TopSlow,
    Window,
};
use crate::sink::SpanSink;
use crate::slice;

const GOAL_SQL: &str = "SELECT id FROM goals WHERE id = ?1";
const WORKFLOW_GOAL_SQL: &str = "SELECT goal_id FROM workflows WHERE id = ?1";
const SESSION_SQL: &str = "SELECT id FROM sessions WHERE id = ?1";

pub type Now = Arc<dyn Fn() -> i64 + Send + Sync>;

pub struct Telemetry {
    sink: Arc<dyn SpanSink>,
    reader: TelemetryReader,
    ledger: Mutex<Ledger>,
}

impl Telemetry {
    pub fn new(sink: Arc<dyn SpanSink>, store: ReadonlyStore, now: Now) -> Telemetry {
        Telemetry {
            sink,
            reader: TelemetryReader { store, now },
            ledger: Mutex::new(Ledger::default()),
        }
    }

    pub async fn record(&self, mut spans: Vec<SpanRow>, points: Vec<PointEventRow>) -> Result<(), TelemetryError> {
        let mut ledger = self.ledger.lock().await;
        let plan = match ledger.admit(&self.reader.store, &spans, &points).await {
            Ok(plan) => plan,
            Err(Refusal::Failed(err)) => return Err(err),
            Err(Refusal::Rejected {
                reason,
                span_kind,
                message,
            }) => {
                tracing::warn!(
                    event = "telemetry.rejected",
                    instance = %self.reader.store.instance(),
                    reason,
                    span_kind = %span_kind,
                    detail = %message,
                );
                return Err(TelemetryError::rejected(message));
            }
        };
        spans.sort_by_key(in_time);
        self.sink.write(TelemetryBatch { spans, points }).await?;
        ledger.commit(plan);
        Ok(())
    }

    pub fn reader(&self) -> &TelemetryReader {
        &self.reader
    }
}

#[derive(Clone)]
pub struct TelemetryReader {
    store: ReadonlyStore,
    now: Now,
}

impl TelemetryReader {
    pub async fn panel(&self, query: PanelQuery) -> Result<Panel, TelemetryError> {
        let as_of_ms = (self.now)();
        let scan = self
            .store
            .read_log(LogKind::Telemetry, window_scope(query.window()), move |shards| {
                Ok::<_, TelemetryError>(slice::scan_panel(shards, query)?)
            })
            .await?;
        let goal_id = scan.query().goal_id().map(str::to_string);
        let include_postmortem = scan.query().include_postmortem();
        let open = self
            .store
            .read(HotDb::Desk, move |conn| {
                Ok::<_, TelemetryError>(inflight::stages(conn, goal_id.as_deref(), include_postmortem)?)
            })
            .await?;
        Ok(scan.finish(&open, as_of_ms))
    }

    pub async fn goal_waterfall(&self, goal_id: &str) -> Result<GoalWaterfall, TelemetryError> {
        let as_of_ms = (self.now)();
        let goal = goal_id.to_string();
        let rows = self
            .store
            .read_log(LogKind::Telemetry, ShardScope::Goal(goal.clone()), move |shards| {
                Ok::<_, TelemetryError>(slice::waterfall_rows(shards, &goal)?)
            })
            .await?;
        let goal = goal_id.to_string();
        let open = self
            .store
            .read(HotDb::Desk, move |conn| {
                Ok::<_, TelemetryError>(inflight::stages(conn, Some(&goal), false)?)
            })
            .await?;
        Ok(slice::goal_waterfall(rows, open, goal_id, as_of_ms)?)
    }

    pub async fn session_calls(
        &self,
        session_id: &str,
        cursor: Option<i64>,
        limit: u32,
    ) -> Result<SessionCalls, TelemetryError> {
        positive(limit)?;
        self.find("session", SESSION_SQL, session_id).await?;
        let session_id = session_id.to_string();
        let after_seq = cursor.unwrap_or(0);
        self.store
            .read_log(LogKind::Telemetry, ShardScope::Session(session_id.clone()), move |shards| {
                Ok::<_, TelemetryError>(diagnose::session_calls(shards, &session_id, after_seq, limit as usize)?)
            })
            .await
    }

    pub async fn top_slow(&self, window: Window, limit: u32) -> Result<TopSlow, TelemetryError> {
        positive(limit)?;
        self.store
            .read_log(LogKind::Telemetry, window_scope(window), move |shards| {
                Ok::<_, TelemetryError>(diagnose::top_slow(shards, window, limit)?)
            })
            .await
    }

    pub async fn anomalies(&self, window: Window) -> Result<Anomalies, TelemetryError> {
        self.store
            .read_log(LogKind::Telemetry, window_scope(window), move |shards| {
                Ok::<_, TelemetryError>(diagnose::anomalies(shards, window)?)
            })
            .await
    }

    pub async fn diagnose(&self, target: DiagnoseTarget) -> Result<Diagnosis, TelemetryError> {
        let as_of_ms = (self.now)();
        let subject = match &target {
            DiagnoseTarget::Goal(id) => {
                self.find("goal", GOAL_SQL, id).await?;
                Subject::Goal(id.clone())
            }
            DiagnoseTarget::Workflow(id) => Subject::Workflow {
                goal_id: self.find("workflow", WORKFLOW_GOAL_SQL, id).await?,
                workflow_id: id.clone(),
            },
            DiagnoseTarget::Session(id) => {
                self.find("session", SESSION_SQL, id).await?;
                Subject::Session(id.clone())
            }
        };
        self.store
            .read_log(LogKind::Telemetry, subject.scope(), move |shards| {
                Ok::<_, TelemetryError>(diagnose::diagnosis(shards, target, &subject, as_of_ms)?)
            })
            .await
    }

    async fn find(&self, what: &'static str, sql: &'static str, id: &str) -> Result<String, TelemetryError> {
        let key = id.to_string();
        let found = self
            .store
            .read(HotDb::Desk, move |conn| {
                conn.query_row(sql, [key.as_str()], |row| row.get::<_, String>(0))
                    .optional()
                    .map_err(StoreError::from)
            })
            .await?;
        found.ok_or_else(|| TelemetryError::NotFound {
            what: format!("{what} {id}"),
        })
    }
}

fn positive(limit: u32) -> Result<(), TelemetryError> {
    if limit == 0 {
        return Err(TelemetryError::invalid("limit is 0; a page holds at least 1 item"));
    }
    Ok(())
}

fn window_scope(window: Window) -> ShardScope {
    ShardScope::Window {
        from_ms: window.from_ms(),
        to_ms: window.to_ms(),
    }
}
