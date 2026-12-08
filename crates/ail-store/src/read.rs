use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::{CachedStatement, Connection, InterruptHandle, Params, Row, Statement};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::conn;
use crate::error::StoreError;
use crate::log::LogShard;
use crate::writer::OVERLOAD_LOG_INTERVAL;

const PROGRESS_STEPS: i32 = 1000;
const SQL_DIGEST_CHARS: usize = 160;

pub struct ReadConn<'a> {
    conn: &'a Connection,
    last_sql: &'a RefCell<String>,
}

impl<'a> ReadConn<'a> {
    pub fn prepare(&self, sql: &str) -> rusqlite::Result<Statement<'a>> {
        self.note(sql);
        self.conn.prepare(sql)
    }

    pub fn prepare_cached(&self, sql: &str) -> rusqlite::Result<CachedStatement<'a>> {
        self.note(sql);
        self.conn.prepare_cached(sql)
    }

    pub fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> rusqlite::Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        self.note(sql);
        self.conn.query_row(sql, params, f)
    }

    fn note(&self, sql: &str) {
        let mut last = self.last_sql.borrow_mut();
        last.clear();
        last.push_str(sql);
    }
}

struct Interrupt {
    handles: Vec<InterruptHandle>,
    finished: bool,
    fired: bool,
}

fn fire(state: &Mutex<Interrupt>) {
    let mut state = lock(state);
    if !state.finished && !state.handles.is_empty() {
        for handle in &state.handles {
            handle.interrupt();
        }
        state.fired = true;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("ail-store read mutex poisoned")
}

struct CancelOnDrop {
    state: Arc<Mutex<Interrupt>>,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            fire(&self.state);
        }
    }
}

struct Executed<T, E> {
    result: Result<T, E>,
    expired: bool,
    sql: String,
    elapsed: Duration,
}

pub(crate) struct Lease {
    seq: i64,
    source: Source,
    _hold: Option<Box<dyn Send>>,
}

enum Source {
    Pooled {
        pool: Arc<ReadPool>,
        _permit: OwnedSemaphorePermit,
    },
    Cold(PathBuf),
}

impl Lease {
    pub(crate) fn pooled(
        seq: i64,
        pool: Arc<ReadPool>,
        permit: OwnedSemaphorePermit,
        hold: Option<Box<dyn Send>>,
    ) -> Lease {
        Lease {
            seq,
            source: Source::Pooled {
                pool,
                _permit: permit,
            },
            _hold: hold,
        }
    }

    pub(crate) fn cold(seq: i64, path: PathBuf) -> Lease {
        Lease {
            seq,
            source: Source::Cold(path),
            _hold: None,
        }
    }

    pub(crate) fn seq(&self) -> i64 {
        self.seq
    }
}

struct Held {
    seq: i64,
    conn: Connection,
    home: Option<Arc<ReadPool>>,
}

pub(crate) struct ReadScope<'a> {
    pub(crate) db: &'static str,
    pub(crate) instance: &'a str,
    pub(crate) timeout: Duration,
    pub(crate) slow_sql: Duration,
}

impl ReadScope<'_> {
    pub(crate) async fn run<T, E, F>(&self, leases: Vec<Lease>, op: F) -> Result<T, E>
    where
        F: FnOnce(&[LogShard<'_>]) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        let deadline = Instant::now() + self.timeout;
        let state = Arc::new(Mutex::new(Interrupt {
            handles: Vec::new(),
            finished: false,
            fired: false,
        }));
        let timer_state = state.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            fire(&timer_state);
        });
        let mut guard = CancelOnDrop {
            state: state.clone(),
            armed: true,
        };
        let db = self.db;
        let instance = self.instance.to_string();
        let joined = tokio::task::spawn_blocking(move || {
            let executed = execute(db, &instance, &leases, deadline, &state, op);
            drop(leases);
            executed
        })
        .await;
        guard.armed = false;
        timer.abort();
        let executed = joined.map_err(|e| StoreError::io(format!("{} read task", self.db), e))?;
        if !executed.expired && executed.elapsed >= self.slow_sql {
            tracing::warn!(
                event = "store.slow_sql",
                instance = %self.instance,
                db = self.db,
                sql_digest = %digest(&executed.sql),
                elapsed_ms = executed.elapsed.as_millis() as u64,
            );
        }
        match executed.result {
            Err(_) if executed.expired => {
                let timeout_ms = self.timeout.as_millis() as u64;
                tracing::warn!(
                    event = "store.read_timeout",
                    instance = %self.instance,
                    db = self.db,
                    sql_digest = %digest(&executed.sql),
                    timeout_ms,
                );
                Err(E::from(StoreError::ReadTimeout {
                    db: self.db,
                    timeout_ms,
                }))
            }
            result => result,
        }
    }
}

fn execute<T, E, F>(
    db: &'static str,
    instance: &str,
    leases: &[Lease],
    deadline: Instant,
    state: &Mutex<Interrupt>,
    op: F,
) -> Executed<T, E>
where
    F: FnOnce(&[LogShard<'_>]) -> Result<T, E>,
    E: From<StoreError>,
{
    let mut held = Vec::with_capacity(leases.len());
    for lease in leases {
        let opened = match &lease.source {
            Source::Pooled { pool, .. } => pool.checkout().map(|conn| Held {
                seq: lease.seq,
                conn,
                home: Some(pool.clone()),
            }),
            Source::Cold(path) => conn::open_cold(path).map(|conn| Held {
                seq: lease.seq,
                conn,
                home: None,
            }),
        };
        match opened {
            Ok(entry) => held.push(entry),
            Err(err) => {
                release(db, instance, held);
                return Executed {
                    result: Err(E::from(err)),
                    expired: false,
                    sql: String::new(),
                    elapsed: Duration::ZERO,
                };
            }
        }
    }
    lock(state).handles = held
        .iter()
        .map(|entry| entry.conn.get_interrupt_handle())
        .collect();
    let expired = Arc::new(AtomicBool::new(false));
    let prepared = prepare(&mut held, deadline, &expired);
    let started = Instant::now();
    let (result, sql) = match prepared {
        Ok(()) => {
            let last_sql = RefCell::new(String::new());
            let readers: Vec<ReadConn<'_>> = held
                .iter()
                .map(|entry| ReadConn {
                    conn: &entry.conn,
                    last_sql: &last_sql,
                })
                .collect();
            let shards: Vec<LogShard<'_>> = held
                .iter()
                .zip(&readers)
                .map(|(entry, conn)| LogShard {
                    seq: entry.seq,
                    conn,
                })
                .collect();
            let result = op(&shards);
            drop(shards);
            drop(readers);
            (result, last_sql.into_inner())
        }
        Err(err) => (Err(E::from(err)), String::new()),
    };
    let elapsed = started.elapsed();
    let fired = {
        let mut state = lock(state);
        state.finished = true;
        state.fired
    };
    let failures = release(db, instance, held);
    let result = match (result, failures) {
        (Ok(_), Some(err)) => Err(E::from(err)),
        (result, _) => result,
    };
    Executed {
        result,
        expired: fired || expired.load(Ordering::SeqCst),
        sql,
        elapsed,
    }
}

fn prepare(
    held: &mut [Held],
    deadline: Instant,
    expired: &Arc<AtomicBool>,
) -> Result<(), StoreError> {
    for entry in held.iter_mut() {
        let progress_expired = expired.clone();
        entry.conn.progress_handler(
            PROGRESS_STEPS,
            Some(move || {
                let over = Instant::now() >= deadline;
                if over {
                    progress_expired.store(true, Ordering::SeqCst);
                }
                over
            }),
        )?;
        entry.conn.execute_batch("BEGIN DEFERRED")?;
    }
    Ok(())
}

fn release(db: &'static str, instance: &str, held: Vec<Held>) -> Option<StoreError> {
    let mut first = None;
    for mut entry in held {
        let seq = entry.seq;
        let outcome = match reset(&mut entry.conn) {
            Ok(()) => match entry.home {
                Some(pool) => {
                    lock(&pool.idle).push(entry.conn);
                    Ok(())
                }
                None => entry
                    .conn
                    .close()
                    .map_err(|(_, err)| StoreError::io("close cold shard connection", err)),
            },
            Err(err) => Err(err),
        };
        if let Err(err) = outcome {
            tracing::error!(
                event = "store.read_release_failed",
                instance,
                db,
                seq,
                error = %err,
            );
            first.get_or_insert(err);
        }
    }
    first
}

fn reset(conn: &mut Connection) -> Result<(), StoreError> {
    if !conn.is_autocommit() {
        conn.execute_batch("ROLLBACK")?;
    }
    conn.progress_handler(0, None::<fn() -> bool>)?;
    Ok(())
}

pub(crate) struct ReadPool {
    db: &'static str,
    path: PathBuf,
    instance: String,
    timeout: Duration,
    overload_after: Duration,
    slow_sql: Duration,
    idle: Mutex<Vec<Connection>>,
    permits: Arc<Semaphore>,
    waiting: AtomicUsize,
    last_overload: Mutex<Option<Instant>>,
}

impl ReadPool {
    pub(crate) fn new(
        db: &'static str,
        path: PathBuf,
        instance: &str,
        size: usize,
        timeout: Duration,
        overload_after: Duration,
        slow_sql: Duration,
    ) -> ReadPool {
        ReadPool {
            db,
            path,
            instance: instance.to_string(),
            timeout,
            overload_after,
            slow_sql,
            idle: Mutex::new(Vec::new()),
            permits: Arc::new(Semaphore::new(size)),
            waiting: AtomicUsize::new(0),
            last_overload: Mutex::new(None),
        }
    }

    pub(crate) async fn run<T, E, F>(self: &Arc<Self>, op: F) -> Result<T, E>
    where
        F: FnOnce(&ReadConn<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        let permit = self.admit().await?;
        let scope = ReadScope {
            db: self.db,
            instance: &self.instance,
            timeout: self.timeout,
            slow_sql: self.slow_sql,
        };
        scope
            .run(
                vec![Lease::pooled(0, self.clone(), permit, None)],
                move |shards| op(shards[0].conn),
            )
            .await
    }

    pub(crate) async fn admit(self: &Arc<Self>) -> Result<OwnedSemaphorePermit, StoreError> {
        let requested = Instant::now();
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let permit = self.permits.clone().acquire_owned().await;
        let queued = self.waiting.fetch_sub(1, Ordering::SeqCst);
        let permit = permit.map_err(|e| StoreError::io(format!("{} read pool", self.db), e))?;
        self.note_wait(requested.elapsed(), queued);
        Ok(permit)
    }

    pub(crate) fn close_idle(&self) -> Result<(), StoreError> {
        let idle = std::mem::take(&mut *lock(&self.idle));
        for conn in idle {
            conn.close().map_err(|(_, err)| {
                StoreError::io(format!("close {} read connection", self.db), err)
            })?;
        }
        Ok(())
    }

    fn checkout(&self) -> Result<Connection, StoreError> {
        if let Some(conn) = lock(&self.idle).pop() {
            return Ok(conn);
        }
        conn::open_read(&self.path, self.timeout)
    }

    fn note_wait(&self, waited: Duration, queued: usize) {
        if waited < self.overload_after {
            return;
        }
        let mut last = lock(&self.last_overload);
        if last.is_some_and(|at| at.elapsed() < OVERLOAD_LOG_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
        tracing::warn!(
            event = "blocking.overload",
            instance = %self.instance,
            pool = %format!("{}.read", self.db),
            queued,
            oldest_ms = waited.as_millis() as u64,
        );
    }
}

fn digest(sql: &str) -> String {
    let collapsed = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(SQL_DIGEST_CHARS).collect()
}
