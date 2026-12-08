use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rusqlite::{Connection, Transaction};

use crate::conn::{self, WriteParams};
use crate::dir::{self, DirLock};
use crate::error::StoreError;
use crate::expiry::ExpiryReport;
use crate::files;
use crate::log::{LogBatch, LogKind, LogShard, ShardScope};
use crate::migrate::{self, Schema};
use crate::read::{ReadConn, ReadPool};
use crate::rotation::{Log, RotationReport};
use crate::writer::{WalWatch, Writer};

const MIB: u64 = 1024 * 1024;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone)]
pub struct StoreConfig {
    pub data_dir: PathBuf,
    pub instance: String,
    pub read_timeout: Duration,
    pub read_pool_size: usize,
    pub write_queue: usize,
    pub overload_after: Duration,
    pub slow_sql: Duration,
    pub rotate_bytes: u64,
    pub rotate_age: Duration,
    pub cold_shard_limit: usize,
    pub archive_retention: Option<Duration>,
}

impl StoreConfig {
    pub fn new(data_dir: impl Into<PathBuf>, instance: impl Into<String>) -> StoreConfig {
        StoreConfig {
            data_dir: data_dir.into(),
            instance: instance.into(),
            read_timeout: Duration::from_secs(2),
            read_pool_size: 8,
            write_queue: 256,
            overload_after: Duration::from_secs(1),
            slow_sql: Duration::from_millis(200),
            rotate_bytes: 512 * MIB,
            rotate_age: 30 * DAY,
            cold_shard_limit: 8,
            archive_retention: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotDb {
    Cfg,
    Desk,
}

pub(crate) struct Db {
    pub(crate) writer: Writer,
    pub(crate) reads: Arc<ReadPool>,
}

pub(crate) struct Inner {
    pub(crate) config: StoreConfig,
    pub(crate) cfg: Db,
    pub(crate) desk: Db,
    pub(crate) transcripts: Log,
    pub(crate) telemetry: Log,
    pub(crate) telemetry_degraded: AtomicBool,
    _lock: DirLock,
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

#[derive(Clone)]
pub struct ReadonlyStore {
    inner: Arc<Inner>,
}

pub(crate) struct Opened {
    pub(crate) path: PathBuf,
    pub(crate) conn: Connection,
    pub(crate) wal: WalWatch,
    pub(crate) version: i64,
}

impl Store {
    pub fn open(config: StoreConfig) -> Result<Store, StoreError> {
        let lock = dir::claim(&config.data_dir, &config.instance)?;
        files::prepare_dirs(&config.data_dir)?;
        let cfg = open_db(&config, "cfg.db", &migrate::CFG, conn::CFG_WRITE, true)?;
        let mut desk = open_db(&config, "desk.db", &migrate::DESK, conn::DESK_WRITE, true)?;
        let transcripts = Log::open(&config, &mut desk.conn, LogKind::Transcripts)?;
        let telemetry = Log::open(&config, &mut desk.conn, LogKind::Telemetry)?;
        let inner = Inner {
            cfg: spawn_db(&config, migrate::CFG.db, cfg)?,
            desk: spawn_db(&config, migrate::DESK.db, desk)?,
            transcripts,
            telemetry,
            telemetry_degraded: AtomicBool::new(false),
            config,
            _lock: lock,
        };
        Ok(Store {
            inner: Arc::new(inner),
        })
    }

    pub async fn write<T, E, F>(&self, db: HotDb, op: F) -> Result<T, E>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.inner.hot(db).writer.transaction(op).await
    }

    pub async fn read<T, E, F>(&self, db: HotDb, op: F) -> Result<T, E>
    where
        F: FnOnce(&ReadConn<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.inner.hot(db).reads.run(op).await
    }

    pub async fn append(&self, kind: LogKind, batch: LogBatch) -> Result<(), StoreError> {
        self.inner.append(kind, batch).await
    }

    pub async fn read_log<T, E, F>(&self, kind: LogKind, scope: ShardScope, op: F) -> Result<T, E>
    where
        F: FnOnce(&[LogShard<'_>]) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.inner.read_log(kind, scope, op).await
    }

    pub async fn rotate(&self, kind: LogKind) -> Result<RotationReport, StoreError> {
        self.inner.rotate(kind).await
    }

    pub async fn rotate_due(&self, kind: LogKind) -> Result<Option<RotationReport>, StoreError> {
        self.inner.rotate_due(kind).await
    }

    pub async fn expire_due(&self, kind: LogKind, now: i64) -> Result<ExpiryReport, StoreError> {
        self.inner.expire_due(kind, now).await
    }

    pub fn readonly(&self) -> ReadonlyStore {
        ReadonlyStore {
            inner: self.inner.clone(),
        }
    }

    pub fn telemetry_degraded(&self) -> bool {
        self.inner.telemetry_degraded.load(Ordering::SeqCst)
    }

    pub fn data_dir(&self) -> &Path {
        &self.inner.config.data_dir
    }

    pub fn instance(&self) -> &str {
        &self.inner.config.instance
    }
}

impl ReadonlyStore {
    pub async fn read<T, E, F>(&self, db: HotDb, op: F) -> Result<T, E>
    where
        F: FnOnce(&ReadConn<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.inner.hot(db).reads.run(op).await
    }

    pub async fn read_log<T, E, F>(&self, kind: LogKind, scope: ShardScope, op: F) -> Result<T, E>
    where
        F: FnOnce(&[LogShard<'_>]) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        self.inner.read_log(kind, scope, op).await
    }

    pub fn telemetry_degraded(&self) -> bool {
        self.inner.telemetry_degraded.load(Ordering::SeqCst)
    }

    pub fn instance(&self) -> &str {
        &self.inner.config.instance
    }

    pub fn data_dir(&self) -> &Path {
        &self.inner.config.data_dir
    }
}

impl Inner {
    fn hot(&self, db: HotDb) -> &Db {
        match db {
            HotDb::Cfg => &self.cfg,
            HotDb::Desk => &self.desk,
        }
    }

    pub(crate) fn degrade(&self, kind: LogKind, cause: &StoreError) {
        if !self.telemetry_degraded.swap(true, Ordering::SeqCst) {
            tracing::error!(
                event = "telemetry.degraded",
                instance = %self.config.instance,
                state = "degraded",
                log_kind = kind.name(),
                cause = %cause,
            );
        }
    }
}

pub(crate) fn open_db(
    config: &StoreConfig,
    file: &str,
    schema: &Schema,
    params: WriteParams,
    create: bool,
) -> Result<Opened, StoreError> {
    let path = config.data_dir.join(file);
    let mut conn = conn::open_write(&path, params, create)?;
    let found = migrate::user_version(&conn)?;
    let (journal_mode, synchronous) = conn::describe(&conn)?;
    tracing::info!(
        event = "store.db_opened",
        instance = %config.instance,
        db = schema.db,
        path = %path.display(),
        user_version = found,
        journal_mode = %journal_mode,
        synchronous,
    );
    let version = migrate::migrate(
        &mut conn,
        schema,
        &path,
        &config.data_dir.join("backups"),
        &config.instance,
    )?;
    let wal = WalWatch::new(schema.db, &path, &conn)?;
    Ok(Opened {
        path,
        conn,
        wal,
        version,
    })
}

fn spawn_db(config: &StoreConfig, name: &'static str, opened: Opened) -> Result<Db, StoreError> {
    let writer = Writer::spawn(
        name,
        opened.conn,
        opened.wal,
        config.write_queue,
        config.overload_after,
        config.slow_sql,
        &config.instance,
    )?;
    Ok(Db {
        writer,
        reads: Arc::new(read_pool(config, name, opened.path)),
    })
}

pub(crate) fn read_pool(config: &StoreConfig, name: &'static str, path: PathBuf) -> ReadPool {
    ReadPool::new(
        name,
        path,
        &config.instance,
        config.read_pool_size,
        config.read_timeout,
        config.overload_after,
        config.slow_sql,
    )
}
