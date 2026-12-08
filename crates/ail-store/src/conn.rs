use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::error::StoreError;

const MIB: i64 = 1024 * 1024;
const WRITE_BUSY_TIMEOUT: Duration = Duration::from_millis(5000);
const READ_CACHE_KIB: i64 = 4 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct WriteParams {
    synchronous: &'static str,
    journal_size_limit: i64,
    cache_kib: i64,
}

pub(crate) const CFG_WRITE: WriteParams = WriteParams {
    synchronous: "FULL",
    journal_size_limit: 16 * MIB,
    cache_kib: 2 * 1024,
};

pub(crate) const DESK_WRITE: WriteParams = WriteParams {
    synchronous: "FULL",
    journal_size_limit: 64 * MIB,
    cache_kib: 16 * 1024,
};

pub(crate) const LOG_WRITE: WriteParams = WriteParams {
    synchronous: "NORMAL",
    journal_size_limit: 64 * MIB,
    cache_kib: 8 * 1024,
};

pub(crate) fn open_write(
    path: &Path,
    params: WriteParams,
    create: bool,
) -> Result<Connection, StoreError> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| StoreError::io(format!("open {}", path.display()), e))?;
    let mode: String =
        conn.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::io(
            format!("set journal_mode on {}", path.display()),
            format!("database stayed in journal_mode {mode}"),
        ));
    }
    conn.execute_batch(&format!(
        "PRAGMA synchronous = {};
         PRAGMA mmap_size = 0;
         PRAGMA journal_size_limit = {};
         PRAGMA cache_size = -{};
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA wal_autocheckpoint = 1000;
         PRAGMA query_only = 0;",
        params.synchronous, params.journal_size_limit, params.cache_kib
    ))?;
    conn.busy_timeout(WRITE_BUSY_TIMEOUT)?;
    Ok(conn)
}

pub(crate) fn open_read(path: &Path, busy_timeout: Duration) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| StoreError::io(format!("open {} read-only", path.display()), e))?;
    conn.execute_batch(&format!(
        "PRAGMA mmap_size = 0;
         PRAGMA cache_size = -{READ_CACHE_KIB};
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA query_only = 1;"
    ))?;
    conn.busy_timeout(busy_timeout)?;
    Ok(conn)
}

pub(crate) fn open_cold(path: &Path) -> Result<Connection, StoreError> {
    let uri = immutable_uri(path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(&uri, flags)
        .map_err(|e| StoreError::io(format!("open cold shard {uri}"), e))?;
    conn.execute_batch(&format!(
        "PRAGMA mmap_size = 0;
         PRAGMA cache_size = -{READ_CACHE_KIB};
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA query_only = 1;"
    ))?;
    Ok(conn)
}

pub(crate) fn open_exclusive(path: &Path) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| StoreError::io(format!("open {} to seal it", path.display()), e))?;
    conn.busy_timeout(Duration::ZERO)?;
    conn.execute_batch(
        "PRAGMA mmap_size = 0;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;",
    )?;
    Ok(conn)
}

fn immutable_uri(path: &Path) -> Result<String, StoreError> {
    let absolute = std::path::absolute(path)
        .map_err(|e| StoreError::io(format!("resolve {}", path.display()), e))?;
    let text = absolute.to_str().ok_or_else(|| {
        StoreError::io(
            "build shard URI",
            format!("{} is not valid UTF-8", absolute.display()),
        )
    })?;
    let slashed = text
        .strip_prefix(r"\\?\")
        .unwrap_or(text)
        .replace('\\', "/");
    let mut uri = String::from(if slashed.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for ch in slashed.chars() {
        match ch {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3f"),
            '#' => uri.push_str("%23"),
            other => uri.push(other),
        }
    }
    uri.push_str("?mode=ro&immutable=1");
    Ok(uri)
}

pub(crate) fn describe(conn: &Connection) -> Result<(String, &'static str), StoreError> {
    let journal_mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    let synchronous: i64 = conn.pragma_query_value(None, "synchronous", |row| row.get(0))?;
    let synchronous = match synchronous {
        0 => "OFF",
        1 => "NORMAL",
        2 => "FULL",
        3 => "EXTRA",
        other => {
            return Err(StoreError::io(
                "read PRAGMA synchronous",
                format!("unknown value {other}"),
            ));
        }
    };
    Ok((journal_mode, synchronous))
}
