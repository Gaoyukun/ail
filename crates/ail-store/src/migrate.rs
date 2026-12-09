use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{Connection, TransactionBehavior};

use crate::error::StoreError;
use crate::time::now_ms;

pub(crate) struct Schema {
    pub(crate) db: &'static str,
    steps: &'static [&'static str],
}

pub(crate) const CFG: Schema = Schema {
    db: "cfg",
    steps: &[include_str!("migrations/cfg/0001.sql")],
};

pub(crate) const DESK: Schema = Schema {
    db: "desk",
    steps: &[
        include_str!("migrations/desk/0001.sql"),
        include_str!("migrations/desk/0002.sql"),
        include_str!("migrations/desk/0003.sql"),
        include_str!("migrations/desk/0004.sql"),
        include_str!("migrations/desk/0005.sql"),
        include_str!("migrations/desk/0006.sql"),
    ],
};

pub(crate) const TRANSCRIPTS: Schema = Schema {
    db: "transcripts",
    steps: &[include_str!("migrations/transcripts/0001.sql")],
};

pub(crate) const TELEMETRY: Schema = Schema {
    db: "telemetry",
    steps: &[include_str!("migrations/telemetry/0001.sql")],
};

impl Schema {
    fn latest(&self) -> i64 {
        self.steps.len() as i64
    }
}

pub(crate) fn user_version(conn: &Connection) -> Result<i64, StoreError> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

pub(crate) fn migrate(
    conn: &mut Connection,
    schema: &Schema,
    file: &Path,
    backups: &Path,
    instance: &str,
) -> Result<i64, StoreError> {
    let from = user_version(conn)?;
    let to = schema.latest();
    if from > to {
        return Err(StoreError::SchemaTooNew {
            db: schema.db,
            found: from,
            supported: to,
        });
    }
    if from == to {
        return Ok(to);
    }
    let started = Instant::now();
    let backup_path =
        backup(conn, file, from, backups).map_err(|e| StoreError::MigrationFailed {
            db: schema.db,
            from,
            to,
            backup_path: None,
            cause: format!("backup before migration failed: {e}"),
        })?;
    apply(conn, schema, from).map_err(|e| StoreError::MigrationFailed {
        db: schema.db,
        from,
        to,
        backup_path: backup_path.clone(),
        cause: e.to_string(),
    })?;
    tracing::info!(
        event = "store.migrated",
        instance,
        db = schema.db,
        from,
        to,
        backup_path = %backup_path.as_deref().map_or("none".into(), Path::to_string_lossy),
        elapsed_ms = started.elapsed().as_millis() as u64,
    );
    Ok(to)
}

fn backup(
    conn: &Connection,
    file: &Path,
    from: i64,
    backups: &Path,
) -> Result<Option<PathBuf>, StoreError> {
    let objects: i64 =
        conn.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
    if objects == 0 {
        return Ok(None);
    }
    fs::create_dir_all(backups)
        .map_err(|e| StoreError::io(format!("create {}", backups.display()), e))?;
    let name = file.file_name().ok_or_else(|| {
        StoreError::io(
            "name backup",
            format!("{} has no file name", file.display()),
        )
    })?;
    let path = backups.join(format!(
        "{}.v{from}.{}.bak",
        name.to_string_lossy(),
        now_ms()?
    ));
    let target = path.to_str().ok_or_else(|| {
        StoreError::io(
            "name backup",
            format!("{} is not valid UTF-8", path.display()),
        )
    })?;
    conn.execute("VACUUM INTO ?1", [target])?;
    Ok(Some(path))
}

fn apply(conn: &mut Connection, schema: &Schema, from: i64) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (index, sql) in schema.steps.iter().enumerate().skip(from as usize) {
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as i64 + 1)?;
    }
    tx.commit()?;
    Ok(())
}
