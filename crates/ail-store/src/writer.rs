use std::any::type_name;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rusqlite::{Connection, Transaction, TransactionBehavior};
use tokio::sync::{mpsc, oneshot};

use crate::error::StoreError;

pub(crate) const OVERLOAD_LOG_INTERVAL: Duration = Duration::from_secs(10);

type Deliver = Box<dyn FnOnce() + Send>;
type Job = Box<dyn FnOnce(&mut Connection) -> Deliver + Send>;

struct Command {
    job: Job,
    digest: &'static str,
    enqueued: Instant,
}

pub(crate) struct Writer {
    db: &'static str,
    instance: String,
    sender: Option<mpsc::Sender<Command>>,
    thread: Option<JoinHandle<Result<(), StoreError>>>,
}

impl Writer {
    pub(crate) fn spawn(
        db: &'static str,
        conn: Connection,
        wal: WalWatch,
        queue: usize,
        overload_after: Duration,
        slow_sql: Duration,
        instance: &str,
    ) -> Result<Writer, StoreError> {
        let (sender, receiver) = mpsc::channel(queue);
        let worker = Worker {
            db,
            instance: instance.to_string(),
            overload_after,
            slow_sql,
            wal,
        };
        let thread = thread::Builder::new()
            .name(format!("ail-store-{db}"))
            .spawn(move || worker.run(conn, receiver))
            .map_err(|e| StoreError::io(format!("spawn {db} writer thread"), e))?;
        Ok(Writer {
            db,
            instance: instance.to_string(),
            sender: Some(sender),
            thread: Some(thread),
        })
    }

    pub(crate) async fn call<T, E, F>(&self, op: F) -> Result<T, E>
    where
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.submit(type_name::<F>(), op).await
    }

    async fn submit<T, E, F>(&self, digest: &'static str, op: F) -> Result<T, E>
    where
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        let (reply, response) = oneshot::channel();
        let db = self.db;
        let job: Job = Box::new(move |conn| -> Deliver {
            let result = op(conn);
            Box::new(move || {
                if reply.send(result).is_err() {
                    tracing::debug!(event = "store.reply_dropped", db);
                }
            })
        });
        let sender = self.sender.as_ref().ok_or_else(|| self.stopped())?;
        sender
            .send(Command {
                job,
                digest,
                enqueued: Instant::now(),
            })
            .await
            .map_err(|_| self.stopped())?;
        response.await.map_err(|_| E::from(self.stopped()))?
    }

    pub(crate) async fn transaction<T, E, F>(&self, op: F) -> Result<T, E>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        let db = self.db;
        let instance = self.instance.clone();
        self.submit(type_name::<F>(), move |conn: &mut Connection| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| E::from(StoreError::from(e)))?;
            match op(&tx) {
                Ok(value) => {
                    tx.commit().map_err(|e| E::from(StoreError::from(e)))?;
                    Ok(value)
                }
                Err(err) => {
                    if let Err(rollback) = tx.rollback() {
                        tracing::error!(
                            event = "store.rollback_failed",
                            instance = %instance,
                            db,
                            error = %rollback,
                        );
                    }
                    Err(err)
                }
            }
        })
        .await
    }

    pub(crate) fn close(mut self) -> Result<(), StoreError> {
        self.sender.take();
        match self.thread.take() {
            Some(thread) => thread.join().map_err(|_| {
                StoreError::io(format!("{} writer", self.db), "writer thread panicked")
            })?,
            None => Ok(()),
        }
    }

    fn stopped(&self) -> StoreError {
        StoreError::io(format!("{} writer", self.db), "writer thread has stopped")
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.sender.take();
        let Some(thread) = self.thread.take() else {
            return;
        };
        match thread.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::error!(
                event = "store.close_failed",
                instance = %self.instance,
                db = self.db,
                error = %err,
            ),
            Err(_) => tracing::error!(
                event = "store.writer_panicked",
                instance = %self.instance,
                db = self.db,
            ),
        }
    }
}

pub(crate) struct WalWatch {
    path: PathBuf,
    limit: u64,
    warned: Option<Instant>,
}

impl WalWatch {
    pub(crate) fn new(db: &str, path: &Path, conn: &Connection) -> Result<WalWatch, StoreError> {
        let limit: i64 = conn.pragma_query_value(None, "journal_size_limit", |row| row.get(0))?;
        let limit = u64::try_from(limit).map_err(|_| {
            StoreError::io(
                format!("watch the {db} WAL"),
                format!("journal_size_limit is {limit}, not a byte limit"),
            )
        })?;
        let mut wal = path.as_os_str().to_os_string();
        wal.push("-wal");
        Ok(WalWatch {
            path: PathBuf::from(wal),
            limit,
            warned: None,
        })
    }
}

struct Worker {
    db: &'static str,
    instance: String,
    overload_after: Duration,
    slow_sql: Duration,
    wal: WalWatch,
}

impl Worker {
    fn run(
        mut self,
        mut conn: Connection,
        mut receiver: mpsc::Receiver<Command>,
    ) -> Result<(), StoreError> {
        let pool = format!("{}.write", self.db);
        let mut last_overload: Option<Instant> = None;
        while let Some(command) = receiver.blocking_recv() {
            let waited = command.enqueued.elapsed();
            if waited >= self.overload_after
                && last_overload.is_none_or(|at| at.elapsed() >= OVERLOAD_LOG_INTERVAL)
            {
                tracing::warn!(
                    event = "blocking.overload",
                    instance = %self.instance,
                    pool = %pool,
                    queued = receiver.len() + 1,
                    oldest_ms = waited.as_millis() as u64,
                );
                last_overload = Some(Instant::now());
            }
            let started = Instant::now();
            let deliver = (command.job)(&mut conn);
            let elapsed = started.elapsed();
            if elapsed >= self.slow_sql {
                tracing::warn!(
                    event = "store.slow_sql",
                    instance = %self.instance,
                    db = self.db,
                    sql_digest = command.digest,
                    elapsed_ms = elapsed.as_millis() as u64,
                );
            }
            self.check_wal();
            deliver();
        }
        conn.close()
            .map_err(|(_, err)| StoreError::io(format!("close {} writer connection", self.db), err))
    }

    fn check_wal(&mut self) {
        let wal = &mut self.wal;
        let wal_bytes = match fs::metadata(&wal.path) {
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => {
                tracing::error!(
                    event = "store.wal_check_failed",
                    instance = %self.instance,
                    db = self.db,
                    path = %wal.path.display(),
                    error = %err,
                );
                return;
            }
        };
        if wal_bytes <= wal.limit
            || wal.warned.is_some_and(|at| at.elapsed() < OVERLOAD_LOG_INTERVAL)
        {
            return;
        }
        wal.warned = Some(Instant::now());
        tracing::warn!(
            event = "store.wal_large",
            instance = %self.instance,
            db = self.db,
            wal_bytes,
            limit_bytes = wal.limit,
        );
    }
}
