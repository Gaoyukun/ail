use std::fmt;
use std::path::PathBuf;

use rusqlite::{ErrorCode, ffi};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstraintKind {
    Unique,
    PrimaryKey,
    Check,
    ForeignKey,
    Trigger,
    NotNull,
    Other,
}

#[derive(Debug)]
pub enum StoreError {
    DataDirLocked {
        dir: PathBuf,
    },
    DataDirForeign {
        dir: PathBuf,
        reason: String,
    },
    InstanceMismatch {
        dir: PathBuf,
        expected: String,
        found: String,
    },
    SchemaTooNew {
        db: &'static str,
        found: i64,
        supported: i64,
    },
    MigrationFailed {
        db: &'static str,
        from: i64,
        to: i64,
        backup_path: Option<PathBuf>,
        cause: String,
    },
    ReadTimeout {
        db: &'static str,
        timeout_ms: u64,
    },
    ShardLimitExceeded {
        log: &'static str,
        limit: usize,
        matched: Vec<i64>,
    },
    ShardStateCorrupt {
        log: &'static str,
        seq: i64,
        detail: String,
    },
    Constraint {
        kind: ConstraintKind,
        message: String,
    },
    InvalidArgument {
        message: String,
    },
    Io {
        context: String,
        message: String,
    },
}

impl StoreError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::DataDirLocked { .. } => "DATA_DIR_LOCKED",
            Self::DataDirForeign { .. } => "DATA_DIR_FOREIGN",
            Self::InstanceMismatch { .. } => "INSTANCE_MISMATCH",
            Self::SchemaTooNew { .. } => "SCHEMA_TOO_NEW",
            Self::MigrationFailed { .. } => "MIGRATION_FAILED",
            Self::ReadTimeout { .. } => "READ_TIMEOUT",
            Self::ShardLimitExceeded { .. } => "SHARD_LIMIT_EXCEEDED",
            Self::ShardStateCorrupt { .. } => "SHARD_STATE_CORRUPT",
            Self::Constraint { .. } => "CONSTRAINT",
            Self::InvalidArgument { .. } => "INVALID_ARGUMENT",
            Self::Io { .. } => "IO",
        }
    }

    pub fn raise_code(&self) -> Option<&str> {
        match self {
            Self::Constraint {
                kind: ConstraintKind::Trigger,
                message,
            } => Some(message),
            _ => None,
        }
    }

    pub(crate) fn io(context: impl Into<String>, err: impl fmt::Display) -> Self {
        Self::Io {
            context: context.into(),
            message: err.to_string(),
        }
    }

    pub(crate) fn is_dir_conflict(&self) -> bool {
        matches!(
            self,
            Self::DataDirLocked { .. }
                | Self::DataDirForeign { .. }
                | Self::InstanceMismatch { .. }
        )
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.code())?;
        match self {
            Self::DataDirLocked { dir } => write!(
                f,
                "data directory {} is held by another running instance",
                dir.display()
            ),
            Self::DataDirForeign { dir, reason } => write!(
                f,
                "{} is not an ail desk data directory: {reason}",
                dir.display()
            ),
            Self::InstanceMismatch {
                dir,
                expected,
                found,
            } => write!(
                f,
                "data directory {} belongs to instance {found:?}, not {expected:?}",
                dir.display()
            ),
            Self::SchemaTooNew {
                db,
                found,
                supported,
            } => write!(
                f,
                "{db} has user_version {found}; this build supports up to {supported}"
            ),
            Self::MigrationFailed {
                db,
                from,
                to,
                backup_path,
                cause,
            } => {
                write!(f, "{db} migration {from} -> {to} failed: {cause}; ")?;
                match backup_path {
                    Some(path) => write!(f, "backup at {}", path.display()),
                    None => write!(f, "no backup was taken because the database was empty"),
                }
            }
            Self::ReadTimeout { db, timeout_ms } => {
                write!(f, "read on {db} was interrupted after {timeout_ms} ms")
            }
            Self::ShardLimitExceeded {
                log,
                limit,
                matched,
            } => write!(
                f,
                "the query matched {} cold {log} shards {matched:?}, more than the limit of {limit}; narrow the scope and read in parts",
                matched.len()
            ),
            Self::ShardStateCorrupt { log, seq, detail } => {
                write!(f, "{log} shard {seq} cannot be resumed: {detail}")
            }
            Self::Constraint { kind, message } => write!(f, "{kind:?}: {message}"),
            Self::InvalidArgument { message } => write!(f, "{message}"),
            Self::Io { context, message } => write!(f, "{context}: {message}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        match &err {
            rusqlite::Error::SqliteFailure(failure, message)
                if failure.code == ErrorCode::ConstraintViolation =>
            {
                let kind = match failure.extended_code {
                    ffi::SQLITE_CONSTRAINT_UNIQUE => ConstraintKind::Unique,
                    ffi::SQLITE_CONSTRAINT_PRIMARYKEY => ConstraintKind::PrimaryKey,
                    ffi::SQLITE_CONSTRAINT_CHECK => ConstraintKind::Check,
                    ffi::SQLITE_CONSTRAINT_FOREIGNKEY => ConstraintKind::ForeignKey,
                    ffi::SQLITE_CONSTRAINT_TRIGGER => ConstraintKind::Trigger,
                    ffi::SQLITE_CONSTRAINT_NOTNULL => ConstraintKind::NotNull,
                    _ => ConstraintKind::Other,
                };
                Self::Constraint {
                    kind,
                    message: message.clone().unwrap_or_else(|| failure.to_string()),
                }
            }
            rusqlite::Error::SqliteFailure(failure, _) => Self::Io {
                context: format!(
                    "sqlite {:?} (extended code {})",
                    failure.code, failure.extended_code
                ),
                message: err.to_string(),
            },
            _ => Self::Io {
                context: "sqlite".to_string(),
                message: err.to_string(),
            },
        }
    }
}
