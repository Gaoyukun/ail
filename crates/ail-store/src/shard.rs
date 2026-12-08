use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, Transaction, params};
use tokio::sync::RwLock;

use crate::conn;
use crate::error::StoreError;
use crate::files::{self, ARCHIVE_DIR};
use crate::log::{self, LogBatch, LogKind};
use crate::read::{Lease, ReadPool};

pub(crate) enum Access {
    Open(Arc<ReadPool>),
    Sealed(PathBuf),
}

pub(crate) struct Shard {
    pub(crate) id: i64,
    pub(crate) seq: i64,
    pub(crate) file: String,
    pub(crate) gate: Arc<RwLock<Access>>,
}

impl Shard {
    pub(crate) async fn lease(&self) -> Result<Lease, StoreError> {
        let guard = self.gate.clone().read_owned().await;
        match &*guard {
            Access::Open(pool) => {
                let pool = pool.clone();
                let permit = pool.admit().await?;
                Ok(Lease::pooled(self.seq, pool, permit, Some(Box::new(guard))))
            }
            Access::Sealed(path) => Ok(Lease::cold(self.seq, path.clone())),
        }
    }
}

#[derive(Default)]
pub(crate) struct Usage {
    pub(crate) bytes: u64,
    pub(crate) first_at: Option<i64>,
    pub(crate) last_at: Option<i64>,
    pub(crate) high_water: HashMap<String, i64>,
}

impl Usage {
    pub(crate) fn scan(conn: &Connection, kind: LogKind) -> Result<Usage, StoreError> {
        let (first_at, last_at) = bounds(conn, kind)?;
        let mut high_water = HashMap::new();
        let mut stmt = conn.prepare(match kind {
            LogKind::Transcripts => "SELECT session_id, max(seq) FROM chat_blocks GROUP BY session_id",
            LogKind::Telemetry => "SELECT session_id, max(seq) FROM spans GROUP BY session_id",
        })?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
        for row in rows {
            let (session, seq) = row?;
            high_water.insert(session, seq);
        }
        Ok(Usage {
            bytes: log::database_bytes(conn)?,
            first_at,
            last_at,
            high_water,
        })
    }

    pub(crate) fn record(&mut self, batch: &LogBatch, bytes: u64) {
        self.bytes = bytes;
        if let Some((first, last)) = batch.bounds() {
            self.first_at = Some(self.first_at.map_or(first, |at| at.min(first)));
            self.last_at = Some(self.last_at.map_or(last, |at| at.max(last)));
        }
        for (session, seq) in batch.session_seqs() {
            let entry = self.high_water.entry(session.to_string()).or_insert(seq);
            *entry = (*entry).max(seq);
        }
    }

    pub(crate) fn span_ms(&self) -> Option<i64> {
        Some(self.last_at? - self.first_at?)
    }
}

pub(crate) fn hwm_column(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Transcripts => "block_seq_hwm",
        LogKind::Telemetry => "span_seq_hwm",
    }
}

pub(crate) fn flush_high_water(
    tx: &Transaction<'_>,
    kind: LogKind,
    high_water: &[(String, i64)],
) -> Result<usize, StoreError> {
    let column = hwm_column(kind);
    let mut stmt = tx.prepare(&format!(
        "UPDATE sessions SET {column} = max({column}, ?2) WHERE id = ?1"
    ))?;
    let mut flushed = 0;
    for (session, seq) in high_water {
        flushed += stmt.execute(params![session, seq])?;
    }
    Ok(flushed)
}

fn bounds(conn: &Connection, kind: LogKind) -> Result<(Option<i64>, Option<i64>), StoreError> {
    let sql = match kind {
        LogKind::Transcripts => {
            "SELECT min(first), max(last) FROM (
               SELECT min(at) AS first, max(at) AS last FROM chat_blocks
               UNION ALL SELECT min(at), max(at) FROM turn_raw
               UNION ALL SELECT min(at), max(at) FROM epoch_snapshots)"
        }
        LogKind::Telemetry => {
            "SELECT min(first), max(last) FROM (
               SELECT min(started_at_ms) AS first, max(ended_at_ms) AS last FROM spans
               UNION ALL SELECT min(at_ms), max(at_ms) FROM point_events)"
        }
    };
    Ok(conn.query_row(sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

#[derive(Clone)]
pub(crate) struct ShardStats {
    pub(crate) first_at: Option<i64>,
    pub(crate) last_at: Option<i64>,
    pub(crate) rows: i64,
    pub(crate) bytes: u64,
    pub(crate) sessions: Vec<String>,
    pub(crate) goals: Vec<String>,
}

fn collect_stats(conn: &Connection, kind: LogKind) -> Result<ShardStats, StoreError> {
    let (first_at, last_at) = bounds(conn, kind)?;
    let (rows_sql, sessions_sql, goals_sql) = match kind {
        LogKind::Transcripts => (
            "SELECT (SELECT count(*) FROM chat_blocks) + (SELECT count(*) FROM turn_raw)
                  + (SELECT count(*) FROM epoch_snapshots)",
            "SELECT session_id FROM chat_blocks UNION SELECT session_id FROM turn_raw
             UNION SELECT session_id FROM epoch_snapshots",
            None,
        ),
        LogKind::Telemetry => (
            "SELECT (SELECT count(*) FROM spans) + (SELECT count(*) FROM point_events)",
            "SELECT session_id FROM spans
             UNION SELECT session_id FROM point_events WHERE session_id IS NOT NULL",
            Some(
                "SELECT goal_id FROM spans WHERE goal_id IS NOT NULL
                 UNION SELECT goal_id FROM point_events WHERE goal_id IS NOT NULL",
            ),
        ),
    };
    let rows = conn.query_row(rows_sql, [], |row| row.get(0))?;
    let sessions = strings(conn, sessions_sql)?;
    let goals = match goals_sql {
        Some(sql) => strings(conn, sql)?,
        None => Vec::new(),
    };
    Ok(ShardStats {
        first_at,
        last_at,
        rows,
        bytes: 0,
        sessions,
        goals,
    })
}

fn strings(conn: &Connection, sql: &str) -> Result<Vec<String>, StoreError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn step(instance: &str, kind: LogKind, seq: i64, name: &'static str) {
    tracing::debug!(
        event = "store.rotation_step",
        instance,
        log_kind = kind.name(),
        seq,
        step = name,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Branch {
    RerunStep4,
    RegisterArchived,
}

impl Branch {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::RerunStep4 => "rerun_step4",
            Self::RegisterArchived => "register_archived",
        }
    }
}

pub(crate) struct Seal<'a> {
    pub(crate) data_dir: &'a Path,
    pub(crate) instance: &'a str,
    pub(crate) kind: LogKind,
    pub(crate) seq: i64,
    pub(crate) file: &'a str,
}

pub(crate) struct Sealed {
    pub(crate) stats: ShardStats,
    pub(crate) archive_path: PathBuf,
}

impl Seal<'_> {
    pub(crate) fn active_path(&self) -> PathBuf {
        self.data_dir.join(self.file)
    }

    pub(crate) fn archive_path(&self) -> PathBuf {
        self.data_dir.join(ARCHIVE_DIR).join(self.file)
    }

    fn corrupt(&self, detail: String) -> StoreError {
        StoreError::ShardStateCorrupt {
            log: self.kind.name(),
            seq: self.seq,
            detail,
        }
    }

    pub(crate) fn locate(&self) -> Result<Branch, StoreError> {
        let active = self.active_path();
        let archived = self.archive_path();
        match (files::exists(&active)?, files::exists(&archived)?) {
            (true, false) => Ok(Branch::RerunStep4),
            (false, true) => Ok(Branch::RegisterArchived),
            (active_found, archive_found) => Err(self.corrupt(format!(
                "{} exists: {active_found}; {} exists: {archive_found}",
                active.display(),
                archived.display()
            ))),
        }
    }

    pub(crate) fn run(&self, branch: Branch, moved: &mut bool) -> Result<Sealed, StoreError> {
        let stats = match branch {
            Branch::RerunStep4 => self.seal_active(moved)?,
            Branch::RegisterArchived => {
                *moved = true;
                self.adopt_archived()?
            }
        };
        Ok(Sealed {
            stats,
            archive_path: self.archive_path(),
        })
    }

    fn step(&self, name: &'static str) {
        step(self.instance, self.kind, self.seq, name);
    }

    fn seal_active(&self, moved: &mut bool) -> Result<ShardStats, StoreError> {
        let active = self.active_path();
        let archived = self.archive_path();
        let conn = conn::open_exclusive(&active)?;
        let (busy, log, checkpointed): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        tracing::info!(
            event = "store.checkpoint",
            instance = self.instance,
            db = self.kind.name(),
            seq = self.seq,
            mode = "TRUNCATE",
            busy,
            log,
            checkpointed,
        );
        let wal = PathBuf::from(format!("{}-wal", active.display()));
        let wal_bytes = if files::exists(&wal)? {
            files::file_len(&wal)?
        } else {
            0
        };
        if busy != 0 || checkpointed != log || wal_bytes != 0 {
            return Err(StoreError::io(
                format!("checkpoint {} before sealing", active.display()),
                format!(
                    "busy={busy} log={log} checkpointed={checkpointed} wal_bytes={wal_bytes}; another connection still holds the shard"
                ),
            ));
        }
        self.step("checkpointed");
        let mode: String =
            conn.pragma_update_and_check(None, "journal_mode", "DELETE", |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("delete") {
            return Err(StoreError::io(
                format!("switch {} to journal_mode DELETE", active.display()),
                format!("the shard stayed in journal_mode {mode}"),
            ));
        }
        self.step("delete_mode");
        let mut stats = collect_stats(&conn, self.kind)?;
        conn.close()
            .map_err(|(_, e)| StoreError::io(format!("close {}", active.display()), e))?;
        self.step("closed");
        files::check_single_file(&active).map_err(|detail| self.corrupt(detail))?;
        stats.bytes = files::file_len(&active)?;
        files::move_into_archive(&active, &archived, self.instance)?;
        *moved = true;
        self.step("renamed");
        files::set_readonly(&archived, self.instance)?;
        self.step("readonly");
        Ok(stats)
    }

    fn adopt_archived(&self) -> Result<ShardStats, StoreError> {
        let active = self.active_path();
        let archived = self.archive_path();
        for suffix in ["-wal", "-shm"] {
            let sidecar = PathBuf::from(format!("{}{suffix}", active.display()));
            if files::exists(&sidecar)? {
                return Err(self.corrupt(format!(
                    "{} was left behind after the shard moved into the archive",
                    sidecar.display()
                )));
            }
        }
        files::check_single_file(&archived).map_err(|detail| self.corrupt(detail))?;
        files::set_readonly(&archived, self.instance)?;
        self.step("readonly");
        let conn = conn::open_cold(&archived)?;
        let mut stats = collect_stats(&conn, self.kind)?;
        conn.close()
            .map_err(|(_, e)| StoreError::io(format!("close {}", archived.display()), e))?;
        stats.bytes = files::file_len(&archived)?;
        Ok(stats)
    }
}

pub(crate) fn register_sealed(
    tx: &Transaction<'_>,
    kind: LogKind,
    id: i64,
    seq: i64,
    file: &str,
    stats: &ShardStats,
    sealed_at: i64,
) -> Result<(), StoreError> {
    let bytes = i64::try_from(stats.bytes)
        .map_err(|e| StoreError::io(format!("record size of {file}"), e))?;
    let changed = tx.execute(
        "UPDATE shards SET state = 'sealed', path = ?2, first_at = ?3, last_at = ?4,
                sealed_at = ?5, row_count = ?6, byte_count = ?7
          WHERE id = ?1 AND state = 'sealing'",
        params![
            id,
            files::archived_path(file),
            stats.first_at,
            stats.last_at,
            sealed_at,
            stats.rows,
            bytes
        ],
    )?;
    if changed != 1 {
        return Err(StoreError::ShardStateCorrupt {
            log: kind.name(),
            seq,
            detail: format!("desk.db has no sealing row with id {id} to mark sealed"),
        });
    }
    let mut sessions = tx.prepare("INSERT INTO shard_sessions (session_id, shard_id) VALUES (?1, ?2)")?;
    for session in &stats.sessions {
        sessions.execute(params![session, id])?;
    }
    let mut goals = tx.prepare("INSERT INTO shard_goals (goal_id, shard_id) VALUES (?1, ?2)")?;
    for goal in &stats.goals {
        goals.execute(params![goal, id])?;
    }
    Ok(())
}
