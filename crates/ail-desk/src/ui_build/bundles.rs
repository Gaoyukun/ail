use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use ail_store::{HotDb, Store, StoreError};
use axum::http::StatusCode;
use axum::response::Response;
use flate2::read::GzDecoder;
use rusqlite::params;
use serde_json::Value;

use super::manifest::Checked;
use super::{Rejection, check_bundle, relative};
use crate::api::error;
use crate::error::DeskError;
use crate::hub::now_ms;
use crate::shell::{file_response, not_found};

pub(super) const DIR: &str = "ui-bundles";
pub(super) const PLUGIN_LIMITS: Limits = Limits {
    files: 256,
    file: 8 * 1024 * 1024,
    total: 16 * 1024 * 1024,
};
const KEPT: i64 = 5;

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) files: usize,
    pub(crate) file: u64,
    pub(crate) total: u64,
}

#[derive(Clone)]
pub(crate) struct Active {
    pub(crate) build: String,
    pub(crate) source: String,
    pub(crate) stored_at: i64,
    pub(crate) manifest: Value,
}

pub(crate) struct Bundles {
    root: PathBuf,
    active: RwLock<BTreeMap<String, Active>>,
    taking: tokio::sync::Mutex<()>,
}

fn build_of(version: &str) -> Option<&str> {
    version.rsplit_once('+').map(|(_, build)| build)
}

struct Row {
    plugin: String,
    version: String,
    source: String,
    stored_at: i64,
}

fn load(root: &Path, row: &Row) -> Result<Active, String> {
    let build = build_of(&row.version).ok_or_else(|| format!("its version {} has no +<build>", row.version))?;
    let dir = root.join(&row.plugin).join(build);
    let mut files = BTreeMap::new();
    read_tree(&dir, "", &mut files).map_err(|e| format!("the active build {build} cannot be read: {e}"))?;
    let checked = check_bundle(&row.plugin, &files).map_err(|e| format!("the active build {build}: {e}"))?;
    Ok(Active {
        build: build.to_string(),
        source: row.source.clone(),
        stored_at: row.stored_at,
        manifest: checked.manifest,
    })
}

pub(super) fn read_tree(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir.join(prefix))? {
        let entry = entry?;
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            read_tree(dir, &format!("{path}/"), files)?;
        } else {
            files.insert(path, fs::read(entry.path())?);
        }
    }
    Ok(())
}

impl Bundles {
    pub(crate) async fn open(instance: &str, data_dir: &Path, store: &Store) -> Result<Bundles, DeskError> {
        let root = data_dir.join(DIR);
        let rows: Vec<Row> = store
            .read(HotDb::Desk, |conn| {
                let mut statement = conn.prepare(
                    "SELECT plugin, version, source, stored_at FROM ui_bundles WHERE active = 1 ORDER BY plugin",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok(Row {
                        plugin: row.get(0)?,
                        version: row.get(1)?,
                        source: row.get(2)?,
                        stored_at: row.get(3)?,
                    })
                })?;
                rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
            })
            .await?;
        let dir = root.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            rows.into_iter()
                .map(|row| {
                    let loaded = load(&dir, &row);
                    (row.plugin, loaded)
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|e| DeskError::io("load the stored UI bundles", e))?;
        let mut active = BTreeMap::new();
        for (plugin, loaded) in loaded {
            match loaded {
                Ok(bundle) => {
                    active.insert(plugin, bundle);
                }
                Err(reason) => tracing::warn!(
                    event = "ui.plugin_rejected",
                    instance,
                    plugin = %plugin,
                    reason = %reason,
                ),
            }
        }
        Ok(Bundles {
            root,
            active: RwLock::new(active),
            taking: tokio::sync::Mutex::new(()),
        })
    }

    pub(crate) fn active(&self) -> Vec<(String, Active)> {
        let active = self.active.read().expect("ui bundles lock poisoned");
        active.iter().map(|(id, a)| (id.clone(), a.clone())).collect()
    }

    pub(crate) fn get(&self, plugin: &str) -> Option<Active> {
        self.active
            .read()
            .expect("ui bundles lock poisoned")
            .get(plugin)
            .cloned()
    }

    pub(crate) async fn serve(&self, plugin: &str, build: &str, file: &str, cache: &'static str) -> Response {
        let path = self.root.join(plugin).join(build).join(file);
        let name = file.to_string();
        let shown = path.display().to_string();
        let read = tokio::task::spawn_blocking(move || fs::read(&path)).await;
        match read {
            Ok(Ok(bytes)) => file_response(bytes, &name, cache),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                not_found(format!("{plugin} build {build} has no {name}"))
            }
            Ok(Err(e)) => error(StatusCode::INTERNAL_SERVER_ERROR, "IO", format!("read {shown}: {e}")),
            Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "IO", format!("read {shown}: {e}")),
        }
    }

    pub(crate) async fn store(
        &self,
        store: &Store,
        checked: Checked,
        build: String,
        sha256: String,
        source: &'static str,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Result<(), DeskError> {
        let _taking = self.taking.lock().await;
        let plugin = checked.id.clone();
        let dir = self.root.join(&plugin);
        let target = dir.join(&build);
        let tmp = dir.join(format!(".tmp-{build}"));
        tokio::task::spawn_blocking(move || write_dir(&tmp, &target, &files))
            .await
            .map_err(|e| DeskError::io("store the UI bundle", e))?
            .map_err(|e| DeskError::io(format!("store the UI bundle of {plugin}"), e))?;
        let version = format!("{}+{build}", checked.version);
        let host_api = checked.host_api;
        let now = now_ms();
        let id = plugin.clone();
        let (stored_at, dropped) = store
            .write(HotDb::Desk, move |tx| {
                let last: Option<i64> = tx.query_row(
                    "SELECT MAX(stored_at) FROM ui_bundles WHERE plugin = ?1",
                    params![id],
                    |row| row.get(0),
                )?;
                let at = last.map_or(now, |last| now.max(last + 1));
                tx.execute("UPDATE ui_bundles SET active = 0 WHERE plugin = ?1 AND active = 1", params![id])?;
                tx.execute(
                    "INSERT INTO ui_bundles (plugin, version, sha256, host_api, source, stored_at, active) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1) \
                     ON CONFLICT (plugin, version) DO UPDATE SET sha256 = excluded.sha256, host_api = excluded.host_api, source = excluded.source, stored_at = excluded.stored_at, active = 1",
                    params![id, version, sha256, host_api, source, at],
                )?;
                let dropped = {
                    let mut statement = tx.prepare(
                        "SELECT version FROM ui_bundles WHERE plugin = ?1 ORDER BY stored_at DESC LIMIT -1 OFFSET ?2",
                    )?;
                    let rows = statement.query_map(params![id, KEPT], |row| row.get::<_, String>(0))?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };
                for version in &dropped {
                    tx.execute("DELETE FROM ui_bundles WHERE plugin = ?1 AND version = ?2", params![id, version])?;
                }
                Ok::<_, StoreError>((at, dropped))
            })
            .await?;
        self.active.write().expect("ui bundles lock poisoned").insert(
            plugin.clone(),
            Active {
                build,
                source: source.to_string(),
                stored_at,
                manifest: checked.manifest,
            },
        );
        let old: Vec<PathBuf> = dropped
            .iter()
            .filter_map(|version| build_of(version))
            .map(|build| dir.join(build))
            .collect();
        let removed = tokio::task::spawn_blocking(move || {
            old.into_iter()
                .filter(|path| path.exists())
                .map(|path| fs::remove_dir_all(&path).map_err(|e| format!("{}: {e}", path.display())))
                .filter_map(Result::err)
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|e| DeskError::io("remove old UI bundles", e))?;
        if !removed.is_empty() {
            return Err(DeskError::io(
                format!("remove old builds of UI plugin {plugin}"),
                removed.join("; "),
            ));
        }
        Ok(())
    }
}

pub(super) fn write_dir(tmp: &Path, target: &Path, files: &BTreeMap<String, Vec<u8>>) -> std::io::Result<()> {
    if target.is_dir() {
        return Ok(());
    }
    if tmp.exists() {
        fs::remove_dir_all(tmp)?;
    }
    for (path, bytes) in files {
        let file = tmp.join(path);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&file, bytes)?;
    }
    fs::rename(tmp, target)
}

pub(crate) fn unpack(archive: &[u8], limits: Limits) -> Result<BTreeMap<String, Vec<u8>>, Rejection> {
    let mut tar = tar::Archive::new(GzDecoder::new(archive));
    let entries = tar
        .entries()
        .map_err(|e| Rejection::invalid(format!("not a tar.gz archive: {e}")))?;
    let mut files = BTreeMap::new();
    let mut total = 0u64;
    for entry in entries {
        let mut entry = entry.map_err(|e| Rejection::invalid(format!("the archive is corrupt: {e}")))?;
        let raw = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| Rejection::invalid("an archive path is not UTF-8"))?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() {
            return Err(Rejection::invalid(format!(
                "{raw}: a bundle holds regular files and directories only, not {kind:?}"
            )));
        }
        let path = relative(&raw).ok_or_else(|| {
            Rejection::invalid(format!("{raw}: the path is not a plain relative path inside the bundle"))
        })?;
        if files.len() == limits.files {
            return Err(Rejection::too_large(format!("the bundle has more than {} files", limits.files)));
        }
        let size = entry
            .header()
            .size()
            .map_err(|e| Rejection::invalid(format!("{raw}: bad size: {e}")))?;
        if size > limits.file {
            return Err(Rejection::too_large(format!("{raw} is {size} bytes; one file is at most {}", limits.file)));
        }
        total += size;
        if total > limits.total {
            return Err(Rejection::too_large(format!("the bundle unpacks to over {} bytes", limits.total)));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        entry
            .read_to_end(&mut bytes)
            .map_err(|e| Rejection::invalid(format!("{raw}: {e}")))?;
        if files.insert(path, bytes).is_some() {
            return Err(Rejection::invalid(format!("{raw} is in the archive twice")));
        }
    }
    Ok(files)
}
