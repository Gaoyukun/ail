use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::StoreError;

pub(crate) const MARKER_FILE: &str = "ail-data.json";
const LOCK_FILE: &str = "desk.lock";
const CONFIG_FILE: &str = "desk.toml";
const KIND: &str = "desk";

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

pub(crate) fn claim(dir: &Path, instance: &str) -> Result<DirLock, StoreError> {
    let claimed = try_claim(dir, instance);
    if let Err(err) = &claimed
        && err.is_dir_conflict()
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

fn try_claim(dir: &Path, instance: &str) -> Result<DirLock, StoreError> {
    fs::create_dir_all(dir)
        .map_err(|e| StoreError::io(format!("create data directory {}", dir.display()), e))?;
    let marker = read_marker(dir)?;
    match &marker {
        Some(found) if found.kind != KIND => {
            return Err(StoreError::DataDirForeign {
                dir: dir.to_path_buf(),
                reason: format!("{MARKER_FILE} records kind {:?}", found.kind),
            });
        }
        Some(found) if found.instance != instance => {
            return Err(StoreError::InstanceMismatch {
                dir: dir.to_path_buf(),
                expected: instance.to_string(),
                found: found.instance.clone(),
            });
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
        .map_err(|e| StoreError::io(format!("open {}", lock_path.display()), e))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(StoreError::DataDirLocked {
                dir: dir.to_path_buf(),
            });
        }
        Err(TryLockError::Error(e)) => {
            return Err(StoreError::io(format!("lock {}", lock_path.display()), e));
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

fn read_marker(dir: &Path) -> Result<Option<Marker>, StoreError> {
    let path = dir.join(MARKER_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| StoreError::DataDirForeign {
                dir: dir.to_path_buf(),
                reason: format!("{MARKER_FILE} is not a valid marker: {e}"),
            }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::io(format!("read {}", path.display()), e)),
    }
}

fn ensure_unclaimed(dir: &Path) -> Result<(), StoreError> {
    let entries =
        fs::read_dir(dir).map_err(|e| StoreError::io(format!("list {}", dir.display()), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| StoreError::io(format!("list {}", dir.display()), e))?;
        let name = entry.file_name();
        if name != CONFIG_FILE && name != LOCK_FILE {
            return Err(StoreError::DataDirForeign {
                dir: dir.to_path_buf(),
                reason: format!("found {} but no {MARKER_FILE}", name.to_string_lossy()),
            });
        }
    }
    Ok(())
}

fn write_marker(dir: &Path, instance: &str) -> Result<(), StoreError> {
    let path = dir.join(MARKER_FILE);
    let marker = Marker {
        kind: KIND.to_string(),
        instance: instance.to_string(),
    };
    let body = serde_json::to_vec_pretty(&marker)
        .map_err(|e| StoreError::io(format!("encode {}", path.display()), e))?;
    fs::write(&path, body).map_err(|e| StoreError::io(format!("write {}", path.display()), e))
}
