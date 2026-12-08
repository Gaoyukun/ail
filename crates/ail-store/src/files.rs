use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::error::StoreError;
use crate::log::LogKind;

pub(crate) const ARCHIVE_DIR: &str = "archive";
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

pub(crate) fn shard_file(kind: LogKind, seq: i64) -> String {
    format!("{}-{seq:06}.db", kind.name())
}

pub(crate) fn archived_path(file: &str) -> String {
    format!("{ARCHIVE_DIR}/{file}")
}

fn is_shard_file(kind: LogKind, name: &str) -> bool {
    name.strip_prefix(kind.name())
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|rest| rest.strip_suffix(".db"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_os_string();
    text.push(suffix);
    PathBuf::from(text)
}

pub(crate) fn prepare_dirs(data_dir: &Path) -> Result<(), StoreError> {
    let archive = data_dir.join(ARCHIVE_DIR);
    fs::create_dir_all(&archive)
        .map_err(|e| StoreError::io(format!("create {}", archive.display()), e))?;
    os::mark_not_indexed(data_dir)?;
    os::mark_not_indexed(&archive)
}

pub(crate) fn remove_orphans(
    data_dir: &Path,
    kind: LogKind,
    registered: &HashSet<String>,
    instance: &str,
) -> Result<(), StoreError> {
    let entries = fs::read_dir(data_dir)
        .map_err(|e| StoreError::io(format!("list {}", data_dir.display()), e))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| StoreError::io(format!("list {}", data_dir.display()), e))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let base = SIDECARS
            .iter()
            .find_map(|suffix| name.strip_suffix(suffix))
            .unwrap_or(name);
        if !is_shard_file(kind, base) || registered.contains(base) {
            continue;
        }
        let path = entry.path();
        guarded(&path, "remove orphan shard file", instance, || {
            fs::remove_file(&path)
        })?;
        tracing::warn!(
            event = "store.orphan_removed",
            instance,
            log_kind = kind.name(),
            path = %path.display(),
        );
    }
    Ok(())
}

pub(crate) fn check_single_file(path: &Path) -> Result<(), String> {
    for suffix in SIDECARS {
        let sidecar = with_suffix(path, suffix);
        match sidecar.try_exists() {
            Ok(false) => {}
            Ok(true) => return Err(format!("{} is still present", sidecar.display())),
            Err(e) => return Err(format!("cannot check {}: {e}", sidecar.display())),
        }
    }
    let mut header = [0u8; 20];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .map_err(|e| format!("cannot read the header of {}: {e}", path.display()))?;
    if header[18..20] != [1, 1] {
        return Err(format!(
            "{} has header bytes [18..20] = {:?}, not a rollback-journal file",
            path.display(),
            &header[18..20]
        ));
    }
    Ok(())
}

pub(crate) fn move_into_archive(
    from: &Path,
    to: &Path,
    instance: &str,
) -> Result<(), StoreError> {
    guarded(from, "move shard into archive", instance, || {
        fs::rename(from, to)
    })?;
    for dir in [from.parent(), to.parent()].into_iter().flatten() {
        os::sync_dir(dir)?;
    }
    Ok(())
}

pub(crate) fn set_readonly(path: &Path, instance: &str) -> Result<(), StoreError> {
    guarded(path, "make archived shard read-only", instance, || {
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(path, permissions)
    })
}

pub(crate) fn remove_expired(path: &Path, instance: &str) -> Result<(), StoreError> {
    guarded(path, "delete expired shard", instance, || fs::remove_file(path))
}

pub(crate) fn file_len(path: &Path) -> Result<u64, StoreError> {
    fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|e| StoreError::io(format!("measure {}", path.display()), e))
}

pub(crate) fn exists(path: &Path) -> Result<bool, StoreError> {
    path.try_exists()
        .map_err(|e| StoreError::io(format!("check {}", path.display()), e))
}

fn guarded<T>(
    path: &Path,
    action: &str,
    instance: &str,
    op: impl FnOnce() -> io::Result<T>,
) -> Result<T, StoreError> {
    op().map_err(|err| match os::lock_error(&err) {
        Some(os_error) => {
            let holders = os::holders(path);
            tracing::error!(
                event = "store.file_locked",
                instance,
                path = %path.display(),
                os_error,
                holders = %holders,
                action,
            );
            StoreError::io(
                format!("{action} {}", path.display()),
                format!("{err}; held by: {holders}"),
            )
        }
        None => StoreError::io(format!("{action} {}", path.display()), err),
    })
}

#[cfg(windows)]
mod os {
    use std::ffi::OsStr;
    use std::io;
    use std::iter::once;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        SetFileAttributesW,
    };
    use windows_sys::Win32::System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
        RmStartSession,
    };

    use crate::error::StoreError;

    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LIST_ATTEMPTS: usize = 3;

    fn wide(path: &Path) -> Vec<u16> {
        OsStr::new(path).encode_wide().chain(once(0)).collect()
    }

    pub(super) fn mark_not_indexed(dir: &Path) -> Result<(), StoreError> {
        let name = wide(dir);
        let attributes = unsafe { GetFileAttributesW(name.as_ptr()) };
        if attributes == INVALID_FILE_ATTRIBUTES {
            return Err(StoreError::io(
                format!("read attributes of {}", dir.display()),
                io::Error::last_os_error(),
            ));
        }
        if attributes & FILE_ATTRIBUTE_NOT_CONTENT_INDEXED != 0 {
            return Ok(());
        }
        let set = unsafe {
            SetFileAttributesW(
                name.as_ptr(),
                attributes | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED,
            )
        };
        if set == 0 {
            return Err(StoreError::io(
                format!("exclude {} from content indexing", dir.display()),
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }

    pub(super) fn sync_dir(_dir: &Path) -> Result<(), StoreError> {
        Ok(())
    }

    pub(super) fn lock_error(err: &io::Error) -> Option<i32> {
        err.raw_os_error()
            .filter(|code| *code == ACCESS_DENIED || *code == SHARING_VIOLATION)
    }

    pub(super) fn holders(path: &Path) -> String {
        match query(path) {
            Ok(list) if list.is_empty() => "none reported".to_string(),
            Ok(list) => list.join("; "),
            Err(err) => format!("restart manager failed: {err}"),
        }
    }

    fn query(path: &Path) -> Result<Vec<String>, String> {
        let mut session = 0u32;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        let started = unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) };
        if started != ERROR_SUCCESS {
            return Err(format!("RmStartSession returned {started}"));
        }
        let listed = list(session, &wide(path));
        let ended = unsafe { RmEndSession(session) };
        let listed = listed?;
        if ended != ERROR_SUCCESS {
            return Err(format!("RmEndSession returned {ended}"));
        }
        Ok(listed)
    }

    fn list(session: u32, name: &[u16]) -> Result<Vec<String>, String> {
        let files = [name.as_ptr()];
        let registered = unsafe {
            RmRegisterResources(session, 1, files.as_ptr(), 0, null(), 0, null())
        };
        if registered != ERROR_SUCCESS {
            return Err(format!("RmRegisterResources returned {registered}"));
        }
        let mut infos: Vec<RM_PROCESS_INFO> = Vec::new();
        for _ in 0..LIST_ATTEMPTS {
            let mut needed = 0u32;
            let mut count = infos.len() as u32;
            let mut reasons = 0u32;
            let buffer = if infos.is_empty() {
                null_mut()
            } else {
                infos.as_mut_ptr()
            };
            let status = unsafe { RmGetList(session, &mut needed, &mut count, buffer, &mut reasons) };
            match status {
                ERROR_SUCCESS => {
                    infos.truncate(count as usize);
                    return Ok(infos.iter().map(describe).collect());
                }
                ERROR_MORE_DATA => infos = vec![RM_PROCESS_INFO::default(); needed as usize],
                other => return Err(format!("RmGetList returned {other}")),
            }
        }
        Err(format!(
            "RmGetList kept reporting more holders after {LIST_ATTEMPTS} attempts"
        ))
    }

    fn describe(info: &RM_PROCESS_INFO) -> String {
        let end = info
            .strAppName
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(info.strAppName.len());
        format!(
            "pid {} {}",
            info.Process.dwProcessId,
            String::from_utf16_lossy(&info.strAppName[..end])
        )
    }
}

#[cfg(not(windows))]
mod os {
    use std::fs::File;
    use std::io;
    use std::path::Path;

    use crate::error::StoreError;

    pub(super) fn mark_not_indexed(_dir: &Path) -> Result<(), StoreError> {
        Ok(())
    }

    pub(super) fn sync_dir(dir: &Path) -> Result<(), StoreError> {
        File::open(dir)
            .and_then(|handle| handle.sync_all())
            .map_err(|e| StoreError::io(format!("fsync directory {}", dir.display()), e))
    }

    pub(super) fn lock_error(_err: &io::Error) -> Option<i32> {
        None
    }

    pub(super) fn holders(_path: &Path) -> String {
        String::new()
    }
}
