use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use ail_store::{HotDb, Store, StoreError};
use axum::http::StatusCode;
use rusqlite::params;
use serde_json::{Value, json};

use super::bundles::{DIR, Limits, read_tree, write_dir};
use super::{Rejection, SHELL};
use crate::error::DeskError;
use crate::hub::now_ms;
use crate::shell::{API_CONTRACT, Invalid, Shell};

pub(crate) const EMBEDDED: &str = "embedded";
const UPLOADED: &str = "uploaded";
const ASSETS: &str = "assets/";
const KEPT: i64 = 5;
pub(crate) const SHELL_ARCHIVE_MAX: usize = 64 * 1024 * 1024;
pub(crate) const SHELL_LIMITS: Limits = Limits {
    files: 2048,
    file: 16 * 1024 * 1024,
    total: 64 * 1024 * 1024,
};

#[derive(Clone)]
struct Row {
    build: String,
    commit: String,
    binary: String,
    stored_at: i64,
    active: bool,
}

struct State {
    active: Option<Arc<Shell>>,
    uploaded: Option<String>,
    rows: Vec<Row>,
    assets: HashMap<String, String>,
    rejected: Option<(String, String)>,
}

pub(crate) struct Shells {
    instance: String,
    root: PathBuf,
    binary: String,
    embedded: Option<Arc<Shell>>,
    state: RwLock<State>,
    taking: tokio::sync::Mutex<()>,
}

fn described(shell: &Shell) -> Value {
    json!({ "build": shell.build, "commit": shell.commit, "host_api_version": shell.host_api_version })
}

fn rejection(invalid: Invalid) -> Rejection {
    let status = if invalid.code == "IO" {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::BAD_REQUEST
    };
    Rejection::new(status, invalid.code, invalid.message)
}

async fn read_rows(store: &Store) -> Result<Vec<Row>, StoreError> {
    store
        .read(HotDb::Desk, |conn| {
            let mut statement = conn.prepare(
                "SELECT build, source_commit, binary, stored_at, active FROM shell_builds ORDER BY stored_at DESC",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(Row {
                    build: row.get(0)?,
                    commit: row.get(1)?,
                    binary: row.get(2)?,
                    stored_at: row.get(3)?,
                    active: row.get::<_, i64>(4)? == 1,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
        })
        .await
}

async fn load(root: &Path, build: &str) -> Result<Shell, Invalid> {
    let dir = root.join(build);
    tokio::task::spawn_blocking(move || {
        let mut files = BTreeMap::new();
        read_tree(&dir, "", &mut files).map_err(|e| Invalid {
            code: "IO",
            message: format!("read {}: {e}", dir.display()),
        })?;
        Shell::open(files)
    })
    .await
    .map_err(|e| Invalid {
        code: "IO",
        message: format!("load the web shell {build}: {e}"),
    })?
}

fn asset_names(root: &Path, build: &str) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(root.join(build).join(ASSETS.trim_end_matches('/')))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            names.push(format!("{ASSETS}{}", entry.file_name().to_string_lossy()));
        }
    }
    Ok(names)
}

impl Shells {
    pub(crate) async fn open(
        instance: &str,
        data_dir: &Path,
        binary: String,
        embedded: Option<Shell>,
        store: &Store,
    ) -> Result<Shells, DeskError> {
        let root = data_dir.join(DIR).join(SHELL);
        let embedded = embedded.map(Arc::new);
        let mut rows = read_rows(store).await?;
        let mut active = embedded.clone();
        let mut uploaded = None;
        let mut rejected = None;
        if let Some(row) = rows.iter_mut().find(|row| row.active) {
            if row.binary != binary {
                let build = row.build.clone();
                store
                    .write(HotDb::Desk, move |tx| {
                        tx.execute("UPDATE shell_builds SET active = 0 WHERE build = ?1", params![build])?;
                        Ok::<_, StoreError>(())
                    })
                    .await?;
                tracing::warn!(
                    event = "ui.shell_reset",
                    instance,
                    build = %row.build,
                    activated_by = %row.binary,
                    binary = %binary,
                );
                row.active = false;
            } else {
                match load(&root, &row.build).await {
                    Ok(shell) => {
                        uploaded = Some(row.build.clone());
                        active = Some(Arc::new(shell));
                    }
                    Err(invalid) => {
                        tracing::error!(
                            event = "ui.shell_rejected",
                            instance,
                            build = %row.build,
                            code = invalid.code,
                            reason = %invalid.message,
                        );
                        rejected = Some((row.build.clone(), format!("{}: {}", invalid.code, invalid.message)));
                    }
                }
            }
        }
        let mut assets = HashMap::new();
        for row in &rows {
            let listed = {
                let (root, build) = (root.clone(), row.build.clone());
                tokio::task::spawn_blocking(move || asset_names(&root, &build))
                    .await
                    .map_err(|e| DeskError::io("list the kept web shells", e))?
            };
            match listed {
                Ok(names) => {
                    for name in names {
                        assets.entry(name).or_insert_with(|| row.build.clone());
                    }
                }
                Err(e) => tracing::error!(
                    event = "ui.shell_rejected",
                    instance,
                    build = %row.build,
                    code = "IO",
                    reason = %format!("the kept build has no readable {ASSETS}: {e}"),
                ),
            }
        }
        if let Some(shell) = &active {
            tracing::info!(
                event = "ui.shell_loaded",
                instance,
                source = if uploaded.is_some() { UPLOADED } else { EMBEDDED },
                asset_count = shell.files.len(),
                build = %shell.build,
            );
        }
        Ok(Shells {
            instance: instance.to_string(),
            root,
            binary,
            embedded,
            state: RwLock::new(State {
                active,
                uploaded,
                rows,
                assets,
                rejected,
            }),
            taking: tokio::sync::Mutex::new(()),
        })
    }

    pub(crate) fn active(&self) -> Option<Arc<Shell>> {
        self.state.read().expect("shells lock poisoned").active.clone()
    }

    pub(crate) async fn asset(&self, path: &str) -> std::io::Result<Option<Vec<u8>>> {
        let kept = {
            let state = self.state.read().expect("shells lock poisoned");
            if let Some(bytes) = state.active.as_ref().and_then(|shell| shell.files.get(path)) {
                return Ok(Some(bytes.clone()));
            }
            if let Some(bytes) = self.embedded.as_ref().and_then(|shell| shell.files.get(path)) {
                return Ok(Some(bytes.clone()));
            }
            state.assets.get(path).cloned()
        };
        let Some(build) = kept else {
            return Ok(None);
        };
        let file = self.root.join(build).join(path);
        tokio::task::spawn_blocking(move || match fs::read(&file) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        })
        .await
        .map_err(std::io::Error::other)?
    }

    pub(crate) fn status(&self) -> Value {
        let state = self.state.read().expect("shells lock poisoned");
        let active = state.active.as_ref().map(|shell| {
            let mut value = described(shell);
            value["source"] = json!(if state.uploaded.is_some() { UPLOADED } else { EMBEDDED });
            value
        });
        let uploaded: Vec<Value> = state
            .rows
            .iter()
            .map(|row| {
                json!({
                    "build": row.build,
                    "commit": row.commit,
                    "binary": row.binary,
                    "stored_at": row.stored_at,
                    "active": state.uploaded.as_deref() == Some(row.build.as_str()),
                })
            })
            .collect();
        json!({
            "api_contract": API_CONTRACT,
            "binary": self.binary,
            "active": active,
            "embedded": self.embedded.as_deref().map(described),
            "uploaded": uploaded,
            "rejected": state.rejected.as_ref().map(|(build, reason)| json!({ "build": build, "reason": reason })),
        })
    }

    fn adopt(&self, shell: Option<Arc<Shell>>, uploaded: Option<String>, rows: Vec<Row>, newest: bool) {
        let mut state = self.state.write().expect("shells lock poisoned");
        if let (true, Some(shell), Some(build)) = (newest, &shell, &uploaded) {
            for path in shell.files.keys().filter(|path| path.starts_with(ASSETS)) {
                state.assets.insert(path.clone(), build.clone());
            }
        }
        state.assets.retain(|_, build| rows.iter().any(|row| row.build == *build));
        state.active = shell;
        state.uploaded = uploaded;
        state.rows = rows;
        state.rejected = None;
    }

    pub(crate) async fn upload(
        &self,
        store: &Store,
        sha256: String,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Result<Value, Rejection> {
        let shell = Arc::new(Shell::open(files).map_err(rejection)?);
        let _taking = self.taking.lock().await;
        let build = shell.build.clone();
        let (target, tmp) = (self.root.join(&build), self.root.join(format!(".tmp-{build}")));
        let written = shell.clone();
        tokio::task::spawn_blocking(move || write_dir(&tmp, &target, &written.files))
            .await
            .map_err(|e| Rejection::failed(DeskError::io("store the web shell", e)))?
            .map_err(|e| Rejection::failed(DeskError::io(format!("store the web shell {build}"), e)))?;
        let hash = sha256.clone();
        let (id, commit, binary, now) = (build.clone(), shell.commit.clone(), self.binary.clone(), now_ms());
        let dropped = store
            .write(HotDb::Desk, move |tx| {
                let last: Option<i64> = tx.query_row("SELECT MAX(stored_at) FROM shell_builds", [], |row| row.get(0))?;
                let at = last.map_or(now, |last| now.max(last + 1));
                tx.execute("UPDATE shell_builds SET active = 0 WHERE active = 1", [])?;
                tx.execute(
                    "INSERT INTO shell_builds (build, sha256, source_commit, binary, stored_at, active) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 1) \
                     ON CONFLICT (build) DO UPDATE SET sha256 = excluded.sha256, source_commit = excluded.source_commit, binary = excluded.binary, stored_at = excluded.stored_at, active = 1",
                    params![id, sha256, commit, binary, at],
                )?;
                let dropped = {
                    let mut statement =
                        tx.prepare("SELECT build FROM shell_builds ORDER BY stored_at DESC LIMIT -1 OFFSET ?1")?;
                    let rows = statement.query_map(params![KEPT], |row| row.get::<_, String>(0))?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };
                for old in &dropped {
                    tx.execute("DELETE FROM shell_builds WHERE build = ?1", params![old])?;
                }
                Ok::<_, StoreError>(dropped)
            })
            .await
            .map_err(Rejection::failed)?;
        let rows = read_rows(store).await.map_err(Rejection::failed)?;
        self.adopt(Some(shell.clone()), Some(build.clone()), rows, true);
        tracing::info!(
            event = "ui.shell_accepted",
            instance = %self.instance,
            build = %build,
            commit = %shell.commit,
            content_hash = %hash,
        );
        self.remove(dropped).await.map_err(Rejection::failed)?;
        Ok(json!({ "build": build, "commit": shell.commit, "source": UPLOADED }))
    }

    pub(crate) async fn activate(&self, store: &Store, build: &str) -> Result<Value, Rejection> {
        let _taking = self.taking.lock().await;
        let (shell, uploaded) = if build == EMBEDDED {
            store
                .write(HotDb::Desk, |tx| {
                    tx.execute("UPDATE shell_builds SET active = 0 WHERE active = 1", [])?;
                    Ok::<_, StoreError>(())
                })
                .await
                .map_err(Rejection::failed)?;
            (self.embedded.clone(), None)
        } else {
            let kept = self
                .state
                .read()
                .expect("shells lock poisoned")
                .rows
                .iter()
                .any(|row| row.build == build);
            if !kept {
                return Err(Rejection::new(
                    StatusCode::NOT_FOUND,
                    crate::shell::NOT_FOUND,
                    format!("no uploaded web shell {build} is kept; GET /api/ui/shell lists them, or activate {EMBEDDED}"),
                ));
            }
            let shell = Arc::new(load(&self.root, build).await.map_err(rejection)?);
            let (id, binary) = (build.to_string(), self.binary.clone());
            store
                .write(HotDb::Desk, move |tx| {
                    tx.execute("UPDATE shell_builds SET active = 0 WHERE active = 1", [])?;
                    tx.execute(
                        "UPDATE shell_builds SET active = 1, binary = ?2 WHERE build = ?1",
                        params![id, binary],
                    )?;
                    Ok::<_, StoreError>(())
                })
                .await
                .map_err(Rejection::failed)?;
            (Some(shell), Some(build.to_string()))
        };
        let rows = read_rows(store).await.map_err(Rejection::failed)?;
        let source = if uploaded.is_some() { UPLOADED } else { EMBEDDED };
        let shown = shell.as_ref().map(|shell| shell.build.clone());
        self.adopt(shell, uploaded, rows, false);
        tracing::info!(
            event = "ui.shell_activated",
            instance = %self.instance,
            build = shown.as_deref().unwrap_or("none"),
            source,
        );
        Ok(json!({ "build": shown, "source": source }))
    }

    async fn remove(&self, dropped: Vec<String>) -> Result<(), DeskError> {
        let dirs: Vec<PathBuf> = dropped.iter().map(|build| self.root.join(build)).collect();
        let failed = tokio::task::spawn_blocking(move || {
            dirs.into_iter()
                .filter(|path| path.exists())
                .filter_map(|path| fs::remove_dir_all(&path).err().map(|e| format!("{}: {e}", path.display())))
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|e| DeskError::io("remove old web shells", e))?;
        if failed.is_empty() {
            Ok(())
        } else {
            Err(DeskError::io("remove old web shells", failed.join("; ")))
        }
    }
}
