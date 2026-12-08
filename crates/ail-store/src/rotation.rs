use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tokio::sync::RwLock;

use crate::conn;
use crate::error::StoreError;
use crate::files;
use crate::log::{self, LogBatch, LogKind, LogShard, ShardScope};
use crate::migrate::{self, Schema};
use crate::read::{Lease, ReadConn, ReadPool, ReadScope};
use crate::shard::{self, Access, Branch, Seal, Sealed, Shard, Usage};
use crate::store::{Inner, Opened, StoreConfig, open_db, read_pool};
use crate::time::now_ms;
use crate::writer::Writer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RotationTrigger {
    Manual,
    Size,
    Age,
}

impl RotationTrigger {
    pub fn name(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Size => "size",
            Self::Age => "age",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RotationReport {
    pub log_kind: LogKind,
    pub trigger: RotationTrigger,
    pub sealed_seq: i64,
    pub active_seq: i64,
    pub archive_path: PathBuf,
    pub rows: i64,
    pub bytes: u64,
    pub sessions_flushed: usize,
    pub resumed_seq: Option<i64>,
}

pub(crate) struct Log {
    kind: LogKind,
    state: RwLock<LogState>,
    rotation: tokio::sync::Mutex<()>,
}

struct LogState {
    active: Active,
    sealing: Option<Arc<Shard>>,
}

struct Active {
    shard: Arc<Shard>,
    writer: Writer,
    usage: Arc<Mutex<Usage>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("ail-store shard usage mutex poisoned")
}

fn schema(kind: LogKind) -> &'static Schema {
    match kind {
        LogKind::Transcripts => &migrate::TRANSCRIPTS,
        LogKind::Telemetry => &migrate::TELEMETRY,
    }
}

async fn blocking<T, F>(what: &'static str, op: F) -> Result<T, StoreError>
where
    F: FnOnce() -> Result<T, StoreError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(op)
        .await
        .map_err(|e| StoreError::io(what, e))?
}

fn log_resumed(instance: &str, kind: LogKind, seq: i64, branch: Branch) {
    tracing::info!(
        event = "store.sealing_resumed",
        instance,
        log_kind = kind.name(),
        seq,
        branch = branch.name(),
    );
}

fn log_sealed(
    instance: &str,
    kind: LogKind,
    seq: i64,
    sealed: &Sealed,
    sessions_flushed: usize,
    elapsed: Duration,
) {
    tracing::info!(
        event = "store.rotation_sealed",
        instance,
        log_kind = kind.name(),
        seq,
        archive_path = %sealed.archive_path.display(),
        rows = sealed.stats.rows,
        bytes = sealed.stats.bytes,
        sessions_flushed,
        elapsed_ms = elapsed.as_millis() as u64,
    );
}

type Started = (Writer, Arc<ReadPool>, Arc<Mutex<Usage>>);

fn start_shard(
    config: &StoreConfig,
    kind: LogKind,
    opened: Opened,
    usage: Usage,
) -> Result<Started, StoreError> {
    let writer = Writer::spawn(
        kind.name(),
        opened.conn,
        opened.wal,
        config.write_queue,
        config.overload_after,
        config.slow_sql,
        &config.instance,
    )?;
    let pool = Arc::new(read_pool(config, kind.name(), opened.path));
    Ok((writer, pool, Arc::new(Mutex::new(usage))))
}

fn new_shard(id: i64, seq: i64, file: String, pool: Arc<ReadPool>) -> Arc<Shard> {
    Arc::new(Shard {
        id,
        seq,
        file,
        gate: Arc::new(RwLock::new(Access::Open(pool))),
    })
}

impl Log {
    pub(crate) fn open(
        config: &StoreConfig,
        desk: &mut Connection,
        kind: LogKind,
    ) -> Result<Log, StoreError> {
        resume_at_open(config, desk, kind)?;
        let registered: HashSet<String> = {
            let mut stmt = desk.prepare(
                "SELECT path FROM shards WHERE log = ?1 AND state IN ('active', 'sealing')",
            )?;
            let rows = stmt.query_map([kind.name()], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        files::remove_orphans(&config.data_dir, kind, &registered, &config.instance)?;
        let (id, seq, file, opened) = open_active(config, desk, kind)?;
        let usage = Usage::scan(&opened.conn, kind)?;
        let high_water: Vec<(String, i64)> = usage
            .high_water
            .iter()
            .map(|(session, seq)| (session.clone(), *seq))
            .collect();
        let tx = desk.transaction_with_behavior(TransactionBehavior::Immediate)?;
        shard::flush_high_water(&tx, kind, &high_water)?;
        tx.commit()?;
        let (writer, pool, usage) = start_shard(config, kind, opened, usage)?;
        Ok(Log {
            kind,
            state: RwLock::new(LogState {
                active: Active {
                    shard: new_shard(id, seq, file, pool),
                    writer,
                    usage,
                },
                sealing: None,
            }),
            rotation: tokio::sync::Mutex::new(()),
        })
    }
}

fn resume_at_open(
    config: &StoreConfig,
    desk: &mut Connection,
    kind: LogKind,
) -> Result<(), StoreError> {
    let pending: Vec<(i64, i64, String)> = {
        let mut stmt = desk.prepare(
            "SELECT id, seq, path FROM shards WHERE log = ?1 AND state = 'sealing' ORDER BY seq",
        )?;
        let rows = stmt.query_map([kind.name()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, seq, file) in pending {
        let started = Instant::now();
        let seal = Seal {
            data_dir: &config.data_dir,
            instance: &config.instance,
            kind,
            seq,
            file: &file,
        };
        let branch = seal.locate()?;
        log_resumed(&config.instance, kind, seq, branch);
        let mut moved = false;
        let sealed = seal.run(branch, &mut moved)?;
        let tx = desk.transaction_with_behavior(TransactionBehavior::Immediate)?;
        shard::register_sealed(&tx, kind, id, seq, &file, &sealed.stats, now_ms()?)?;
        tx.commit()?;
        log_sealed(&config.instance, kind, seq, &sealed, 0, started.elapsed());
    }
    Ok(())
}

fn open_active(
    config: &StoreConfig,
    desk: &mut Connection,
    kind: LogKind,
) -> Result<(i64, i64, String, Opened), StoreError> {
    let registered: Option<(i64, i64, String, i64)> = desk
        .query_row(
            "SELECT id, seq, path, user_version FROM shards WHERE log = ?1 AND state = 'active'",
            [kind.name()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    match registered {
        Some((id, seq, file, recorded)) => {
            let opened = open_db(config, &file, schema(kind), conn::LOG_WRITE, false)?;
            if opened.version != recorded {
                desk.execute(
                    "UPDATE shards SET user_version = ?1 WHERE id = ?2",
                    params![opened.version, id],
                )?;
            }
            Ok((id, seq, file, opened))
        }
        None => {
            let seq: i64 = desk.query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM shards WHERE log = ?1",
                [kind.name()],
                |row| row.get(0),
            )?;
            let file = files::shard_file(kind, seq);
            let opened = open_db(config, &file, schema(kind), conn::LOG_WRITE, true)?;
            desk.execute(
                "INSERT INTO shards (log, seq, state, path, user_version, opened_at)
                 VALUES (?1, ?2, 'active', ?3, ?4, ?5)",
                params![kind.name(), seq, file, opened.version, now_ms()?],
            )?;
            Ok((desk.last_insert_rowid(), seq, file, opened))
        }
    }
}

fn cold_shards(
    conn: &ReadConn<'_>,
    kind: LogKind,
    scope: &ShardScope,
) -> Result<Vec<(i64, String)>, StoreError> {
    let map = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?));
    let rows = match scope {
        ShardScope::Session(session) => conn
            .prepare(
                "SELECT s.seq, s.path FROM shard_sessions m JOIN shards s ON s.id = m.shard_id
                  WHERE m.session_id = ?1 AND s.log = ?2 AND s.state = 'sealed' ORDER BY s.seq",
            )?
            .query_map(params![session, kind.name()], map)?
            .collect::<Result<Vec<_>, _>>()?,
        ShardScope::Goal(goal) => conn
            .prepare(
                "SELECT s.seq, s.path FROM shard_goals m JOIN shards s ON s.id = m.shard_id
                  WHERE m.goal_id = ?1 AND s.log = ?2 AND s.state = 'sealed' ORDER BY s.seq",
            )?
            .query_map(params![goal, kind.name()], map)?
            .collect::<Result<Vec<_>, _>>()?,
        ShardScope::Window { from_ms, to_ms } => conn
            .prepare(
                "SELECT seq, path FROM shards
                  WHERE log = ?1 AND state = 'sealed' AND first_at < ?3 AND last_at >= ?2
                  ORDER BY seq",
            )?
            .query_map(params![kind.name(), from_ms, to_ms], map)?
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(rows)
}

impl Inner {
    fn log(&self, kind: LogKind) -> &Log {
        match kind {
            LogKind::Transcripts => &self.transcripts,
            LogKind::Telemetry => &self.telemetry,
        }
    }

    pub(crate) async fn append(&self, kind: LogKind, batch: LogBatch) -> Result<(), StoreError> {
        if batch.kind() != kind {
            return Err(StoreError::InvalidArgument {
                message: format!(
                    "a {} batch cannot be appended to {}",
                    batch.kind().name(),
                    kind.name()
                ),
            });
        }
        let state = self.log(kind).state.read().await;
        let usage = state.active.usage.clone();
        let appended = state
            .active
            .writer
            .call(move |conn| {
                let bytes = log::append_batch(conn, &batch)?;
                lock(&usage).record(&batch, bytes);
                Ok(())
            })
            .await;
        drop(state);
        if let Err(err) = &appended
            && matches!(err, StoreError::Io { .. })
        {
            self.degrade(kind, err);
        }
        appended
    }

    pub(crate) async fn read_log<T, E, F>(
        &self,
        kind: LogKind,
        scope: ShardScope,
        op: F,
    ) -> Result<T, E>
    where
        F: FnOnce(&[LogShard<'_>]) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        if kind == LogKind::Transcripts && matches!(scope, ShardScope::Goal(_)) {
            return Err(E::from(StoreError::InvalidArgument {
                message: "transcripts shards are not indexed by goal; read them by session or time window"
                    .to_string(),
            }));
        }
        let hot: Vec<Arc<Shard>> = {
            let state = self.log(kind).state.read().await;
            state
                .sealing
                .iter()
                .cloned()
                .chain([state.active.shard.clone()])
                .collect()
        };
        let cold: Vec<(i64, String)> = self
            .desk
            .reads
            .run(move |conn| cold_shards(conn, kind, &scope))
            .await
            .map_err(E::from)?;
        let cold: Vec<(i64, String)> = cold
            .into_iter()
            .filter(|(seq, _)| hot.iter().all(|shard| shard.seq != *seq))
            .collect();
        if cold.len() > self.config.cold_shard_limit {
            return Err(E::from(StoreError::ShardLimitExceeded {
                log: kind.name(),
                limit: self.config.cold_shard_limit,
                matched: cold.iter().map(|(seq, _)| *seq).collect(),
            }));
        }
        let mut leases: Vec<Lease> = cold
            .into_iter()
            .map(|(seq, path)| Lease::cold(seq, self.config.data_dir.join(path)))
            .collect();
        for shard in &hot {
            leases.push(shard.lease().await.map_err(E::from)?);
        }
        leases.sort_by_key(Lease::seq);
        ReadScope {
            db: kind.name(),
            instance: &self.config.instance,
            timeout: self.config.read_timeout,
            slow_sql: self.config.slow_sql,
        }
        .run(leases, op)
        .await
    }

    pub(crate) async fn rotate(&self, kind: LogKind) -> Result<RotationReport, StoreError> {
        let log = self.log(kind);
        let _turn = log.rotation.lock().await;
        self.rotate_now(log, RotationTrigger::Manual).await
    }

    pub(crate) async fn rotate_due(
        &self,
        kind: LogKind,
    ) -> Result<Option<RotationReport>, StoreError> {
        let log = self.log(kind);
        let _turn = log.rotation.lock().await;
        let due = {
            let state = log.state.read().await;
            let usage = lock(&state.active.usage);
            if usage.bytes >= self.config.rotate_bytes {
                Some(RotationTrigger::Size)
            } else if usage.span_ms().is_some_and(|span| {
                u128::try_from(span).is_ok_and(|span| span >= self.config.rotate_age.as_millis())
            }) {
                Some(RotationTrigger::Age)
            } else {
                None
            }
        };
        match due {
            Some(trigger) => self.rotate_now(log, trigger).await.map(Some),
            None => Ok(None),
        }
    }

    async fn rotate_now(
        &self,
        log: &Log,
        trigger: RotationTrigger,
    ) -> Result<RotationReport, StoreError> {
        let started = Instant::now();
        let kind = log.kind;
        let instance = self.config.instance.clone();
        let pending = log.state.read().await.sealing.clone();
        let resumed_seq = match pending {
            Some(shard) => {
                let seq = shard.seq;
                self.seal(log, shard, true).await?;
                Some(seq)
            }
            None => None,
        };
        let (old_id, old_seq, old_file) = {
            let state = log.state.read().await;
            let shard = &state.active.shard;
            (shard.id, shard.seq, shard.file.clone())
        };
        tracing::info!(
            event = "store.rotation_started",
            instance = %instance,
            log_kind = kind.name(),
            seq = old_seq,
            trigger = trigger.name(),
        );

        let next_seq = old_seq + 1;
        let next_file = files::shard_file(kind, next_seq);
        let config = self.config.clone();
        let created_file = next_file.clone();
        let (opened, usage) = blocking("create the next shard", move || {
            let registered = HashSet::from([old_file]);
            files::remove_orphans(&config.data_dir, kind, &registered, &config.instance)?;
            let path = config.data_dir.join(&created_file);
            if files::exists(&path)? {
                return Err(StoreError::io(
                    format!("create {}", path.display()),
                    "the next shard file already exists after removing orphans",
                ));
            }
            let opened = open_db(&config, &created_file, schema(kind), conn::LOG_WRITE, true)?;
            let usage = Usage::scan(&opened.conn, kind)?;
            shard::step(&config.instance, kind, old_seq, "next_created");
            Ok((opened, usage))
        })
        .await?;
        let user_version = opened.version;
        let (writer, pool, usage) = start_shard(&self.config, kind, opened, usage)?;

        let mut state = log.state.write().await;
        let high_water: Vec<(String, i64)> = lock(&state.active.usage)
            .high_water
            .iter()
            .map(|(session, seq)| (session.clone(), *seq))
            .collect();
        let opened_at = now_ms()?;
        let registered_file = next_file.clone();
        let switched = self
            .desk
            .writer
            .transaction(move |tx| -> Result<(i64, usize), StoreError> {
                let changed = tx.execute(
                    "UPDATE shards SET state = 'sealing' WHERE id = ?1 AND state = 'active'",
                    [old_id],
                )?;
                if changed != 1 {
                    return Err(StoreError::ShardStateCorrupt {
                        log: kind.name(),
                        seq: old_seq,
                        detail: "desk.db no longer lists it as the active shard".to_string(),
                    });
                }
                tx.execute(
                    "INSERT INTO shards (log, seq, state, path, user_version, opened_at)
                     VALUES (?1, ?2, 'active', ?3, ?4, ?5)",
                    params![kind.name(), next_seq, registered_file, user_version, opened_at],
                )?;
                let id = tx.last_insert_rowid();
                let flushed = shard::flush_high_water(tx, kind, &high_water)?;
                Ok((id, flushed))
            })
            .await;
        let (new_id, sessions_flushed) = match switched {
            Ok(switched) => switched,
            Err(err) => {
                drop(state);
                blocking("stop the unused shard writer", move || writer.close()).await?;
                return Err(err);
            }
        };
        shard::step(&instance, kind, old_seq, "switched");
        let previous = std::mem::replace(
            &mut state.active,
            Active {
                shard: new_shard(new_id, next_seq, next_file, pool),
                writer,
                usage,
            },
        );
        state.sealing = Some(previous.shard.clone());
        drop(state);

        let Active {
            shard: sealing,
            writer: old_writer,
            ..
        } = previous;
        blocking("close the sealing shard writer", move || old_writer.close()).await?;
        let sealed = self.seal(log, sealing, false).await?;
        log_sealed(
            &instance,
            kind,
            old_seq,
            &sealed,
            sessions_flushed,
            started.elapsed(),
        );
        Ok(RotationReport {
            log_kind: kind,
            trigger,
            sealed_seq: old_seq,
            active_seq: next_seq,
            archive_path: sealed.archive_path,
            rows: sealed.stats.rows,
            bytes: sealed.stats.bytes,
            sessions_flushed,
            resumed_seq,
        })
    }

    async fn seal(&self, log: &Log, shard: Arc<Shard>, resumed: bool) -> Result<Sealed, StoreError> {
        let started = Instant::now();
        let kind = log.kind;
        let mut access = shard.gate.write().await;
        if let Access::Open(pool) = &*access {
            let pool = pool.clone();
            blocking("close the sealing shard readers", move || pool.close_idle()).await?;
        }
        let data_dir = self.config.data_dir.clone();
        let instance = self.config.instance.clone();
        let (seq, file) = (shard.seq, shard.file.clone());
        let (outcome, moved) = tokio::task::spawn_blocking(move || {
            let seal = Seal {
                data_dir: &data_dir,
                instance: &instance,
                kind,
                seq,
                file: &file,
            };
            let mut moved = false;
            let outcome = seal.locate().and_then(|branch| {
                if resumed {
                    log_resumed(&instance, kind, seq, branch);
                }
                seal.run(branch, &mut moved)
            });
            (outcome, moved)
        })
        .await
        .map_err(|e| StoreError::io("seal shard task", e))?;
        let sealed = match outcome {
            Ok(sealed) => sealed,
            Err(err) => {
                if moved {
                    *access = Access::Sealed(
                        self.config
                            .data_dir
                            .join(files::ARCHIVE_DIR)
                            .join(&shard.file),
                    );
                }
                return Err(err);
            }
        };
        *access = Access::Sealed(sealed.archive_path.clone());
        let (id, file, stats) = (shard.id, shard.file.clone(), sealed.stats.clone());
        let sealed_at = now_ms()?;
        self.desk
            .writer
            .transaction(move |tx| {
                shard::register_sealed(tx, kind, id, seq, &file, &stats, sealed_at)
            })
            .await?;
        log.state.write().await.sealing = None;
        drop(access);
        if resumed {
            log_sealed(
                &self.config.instance,
                kind,
                seq,
                &sealed,
                0,
                started.elapsed(),
            );
        }
        Ok(sealed)
    }
}
