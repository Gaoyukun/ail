use ail_store::{ReadConn, StoreError};
use rusqlite::params;

use crate::query::SpanKind;

const OPEN_TURNS: &str = "SELECT t.session_id, t.workflow_id, s.harness, t.started_at FROM turns t \
     JOIN sessions s ON s.id = t.session_id \
     WHERE t.ended_at IS NULL AND (?1 IS NULL OR t.goal_id = ?1) AND t.is_postmortem <= ?2";
const QUEUED_SESSIONS: &str =
    "SELECT id, workflow_id, queued_at FROM sessions WHERE status = 'queued' AND (?1 IS NULL OR goal_id = ?1)";
const OPEN_JOBS: &str = "SELECT j.id, j.session_id, s.workflow_id, j.state, j.created_at, j.started_at \
     FROM background_jobs j LEFT JOIN sessions s ON s.id = j.session_id \
     WHERE j.state IN ('queued', 'running') AND (?1 IS NULL OR s.goal_id = ?1)";
const OPEN_WAITS: &str =
    "SELECT session_id, workflow_id, kind, started_at FROM open_waits WHERE ?1 IS NULL OR goal_id = ?1";
const SCRIPT_ENGINE: &str = "script-engine";

#[derive(Debug, Clone)]
pub(crate) struct Stage {
    pub(crate) session_id: Option<String>,
    pub(crate) workflow_id: Option<String>,
    pub(crate) kind: SpanKind,
    pub(crate) started_at_ms: i64,
}

pub(crate) fn stages(conn: &ReadConn<'_>, goal_id: Option<&str>, include_postmortem: bool) -> Result<Vec<Stage>, StoreError> {
    let mut stages = Vec::new();
    let mut statement = conn.prepare_cached(OPEN_TURNS)?;
    let mut rows = statement.query(params![goal_id, i64::from(include_postmortem)])?;
    while let Some(row) = rows.next()? {
        let harness: String = row.get(2)?;
        stages.push(Stage {
            session_id: Some(row.get(0)?),
            workflow_id: row.get(1)?,
            kind: if harness == SCRIPT_ENGINE { SpanKind::ScriptExec } else { SpanKind::LlmCall },
            started_at_ms: row.get(3)?,
        });
    }
    let mut statement = conn.prepare_cached(QUEUED_SESSIONS)?;
    let mut rows = statement.query(params![goal_id])?;
    while let Some(row) = rows.next()? {
        stages.push(Stage {
            session_id: Some(row.get(0)?),
            workflow_id: row.get(1)?,
            kind: SpanKind::ResourceQueue,
            started_at_ms: row.get(2)?,
        });
    }
    let mut statement = conn.prepare_cached(OPEN_JOBS)?;
    let mut rows = statement.query(params![goal_id])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let state: String = row.get(3)?;
        let (kind, started_at_ms) = match state.as_str() {
            "queued" => (SpanKind::ResourceQueue, row.get(4)?),
            _ => {
                let started_at: Option<i64> = row.get(5)?;
                let started_at_ms = started_at.ok_or_else(|| StoreError::Io {
                    context: "read the in-flight background jobs".to_string(),
                    message: format!("background job {id} is running but has no started_at to count it from"),
                })?;
                (SpanKind::BackgroundJob, started_at_ms)
            }
        };
        stages.push(Stage {
            session_id: row.get(1)?,
            workflow_id: row.get(2)?,
            kind,
            started_at_ms,
        });
    }
    let mut statement = conn.prepare_cached(OPEN_WAITS)?;
    let mut rows = statement.query(params![goal_id])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(2)?;
        let kind = SpanKind::parse(&kind).ok_or_else(|| StoreError::Io {
            context: "read the open waits".to_string(),
            message: format!("{kind:?} is not a known span kind"),
        })?;
        stages.push(Stage {
            session_id: Some(row.get(0)?),
            workflow_id: row.get(1)?,
            kind,
            started_at_ms: row.get(3)?,
        });
    }
    Ok(stages)
}
