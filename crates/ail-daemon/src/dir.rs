use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{DATA_DIR_FOREIGN, DATA_DIR_LOCKED, DaemonError, INSTANCE_MISMATCH};

const MARKER_FILE: &str = "ail-state.json";
const LOCK_FILE: &str = "daemon.lock";
const KIND: &str = "daemon";

#[derive(Serialize, Deserialize)]
struct Marker {
    kind: String,
    instance: String,
}

pub(crate) struct DirLock {
    file: File,
    dir: PathBuf,
    instance: String,
}

impl Drop for DirLock {
    fn drop(&mut self) {
        if let Err(e) = self.file.unlock() {
            tracing::error!(
                event = "dir.unlock_failed",
                instance = %self.instance,
                dir = %self.dir.display(),
                detail = %e,
            );
        }
    }
}

pub(crate) fn claim(dir: &Path, instance: &str) -> Result<DirLock, DaemonError> {
    let claimed = try_claim(dir, instance);
    if let Err(err) = &claimed
        && matches!(err.code(), DATA_DIR_LOCKED | DATA_DIR_FOREIGN | INSTANCE_MISMATCH)
    {
        tracing::error!(
            event = "dir.lock_conflict",
            instance,
            dir = %dir.display(),
            code = err.code(),
            detail = %err,
        );
    }
    claimed
}

fn foreign(dir: &Path, reason: String) -> DaemonError {
    DaemonError::new(
        DATA_DIR_FOREIGN,
        format!("{} is not an ail daemon state directory: {reason}", dir.display()),
    )
}

fn try_claim(dir: &Path, instance: &str) -> Result<DirLock, DaemonError> {
    fs::create_dir_all(dir)
        .map_err(|e| DaemonError::io(format!("create state directory {}", dir.display()), e))?;
    let marker = read_marker(dir)?;
    match &marker {
        Some(found) if found.kind != KIND => {
            return Err(foreign(
                dir,
                format!("{MARKER_FILE} records kind {:?}", found.kind),
            ));
        }
        Some(found) if found.instance != instance => {
            return Err(DaemonError::new(
                INSTANCE_MISMATCH,
                format!(
                    "state directory {} belongs to instance {:?}, not {instance:?}",
                    dir.display(),
                    found.instance
                ),
            ));
        }
        Some(_) => {}
        None => ensure_unclaimed(dir)?,
    }
    let lock_path = dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| DaemonError::io(format!("open {}", lock_path.display()), e))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(DaemonError::new(
                DATA_DIR_LOCKED,
                format!(
                    "state directory {} is held by another running instance",
                    dir.display()
                ),
            ));
        }
        Err(TryLockError::Error(e)) => {
            return Err(DaemonError::io(format!("lock {}", lock_path.display()), e));
        }
    }
    if marker.is_none() {
        write_marker(dir, instance)?;
    }
    Ok(DirLock {
        file,
        dir: dir.to_path_buf(),
        instance: instance.to_string(),
    })
}

fn read_marker(dir: &Path) -> Result<Option<Marker>, DaemonError> {
    let path = dir.join(MARKER_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| foreign(dir, format!("{MARKER_FILE} is not a valid marker: {e}"))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(DaemonError::io(format!("read {}", path.display()), e)),
    }
}

fn ensure_unclaimed(dir: &Path) -> Result<(), DaemonError> {
    let entries = fs::read_dir(dir)
        .map_err(|e| DaemonError::io(format!("list {}", dir.display()), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| DaemonError::io(format!("list {}", dir.display()), e))?;
        let name = entry.file_name();
        if name != LOCK_FILE {
            return Err(foreign(
                dir,
                format!("found {} but no {MARKER_FILE}", name.to_string_lossy()),
            ));
        }
    }
    Ok(())
}

fn write_marker(dir: &Path, instance: &str) -> Result<(), DaemonError> {
    let path = dir.join(MARKER_FILE);
    let marker = Marker {
        kind: KIND.to_string(),
        instance: instance.to_string(),
    };
    let body = serde_json::to_vec_pretty(&marker)
        .map_err(|e| DaemonError::io(format!("encode {}", path.display()), e))?;
    fs::write(&path, body).map_err(|e| DaemonError::io(format!("write {}", path.display()), e))
}
