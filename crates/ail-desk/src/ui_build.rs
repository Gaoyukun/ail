mod bundles;
mod manifest;
mod shells;

use std::path::Path;
use std::sync::Arc;

use ail_config::MAIN_LOCK_VIOLATION;
use ail_store::{HotDb, Store, StoreError, content_hash};
use axum::Json;
use axum::body::Body;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Extension, Path as RoutePath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{ControlApi, ReadApi, ShareApi, error};
use crate::error::DeskError;
use crate::hub::{Hub, INVALID_ARGUMENT};
use crate::join::JoinedClient;
use crate::push::ChangeKind;
use crate::shell::{IMMUTABLE, INVALID_BUNDLE, NO_CACHE, Shell, UiAssets, build_id, file_response, not_found};

pub(crate) use bundles::Bundles;
use bundles::PLUGIN_LIMITS;
pub(crate) use manifest::check_bundle;
use shells::{SHELL_ARCHIVE_MAX, SHELL_LIMITS, Shells};

pub(crate) const SHELL: &str = "shell";
pub(crate) const MANIFEST: &str = "manifest.json";
const STATIC: &str = "static/";
pub(crate) const BUNDLE_TOO_LARGE: &str = "BUNDLE_TOO_LARGE";
const SHA_HEADER: &str = "x-bundle-sha256";
const SOURCE_HEADER: &str = "x-bundle-source";
const SOURCES: [&str; 2] = ["prebuilt", "client_build"];
const ARCHIVE_MAX: usize = 24 * 1024 * 1024;

pub(crate) fn relative(path: &str) -> Option<String> {
    if path.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            part if part.contains(['\\', ':']) => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub(crate) struct Ui {
    pub(crate) shells: Shells,
    bundles: Bundles,
}

impl Ui {
    pub(crate) async fn open(
        instance: &str,
        assets: UiAssets,
        data_dir: &Path,
        store: &Store,
    ) -> Result<Arc<Ui>, DeskError> {
        let embedded = assets
            .shell
            .map(Shell::open)
            .transpose()
            .map_err(|e| DeskError::Ui(format!("the embedded web shell: {}: {}", e.code, e.message)))?;
        let shells = Shells::open(instance, data_dir, assets.binary, embedded, store).await?;
        let bundles = Bundles::open(instance, data_dir, store).await?;
        Ok(Arc::new(Ui { shells, bundles }))
    }

    fn items(&self) -> Vec<Value> {
        self.bundles
            .active()
            .into_iter()
            .map(|(id, active)| {
                json!({
                    "id": id,
                    "base_url": format!("/plugins/{id}/{}/", active.build),
                    "build": active.build,
                    "source": active.source,
                    "stored_at": active.stored_at,
                    "manifest": active.manifest,
                })
            })
            .collect()
    }

    fn shell_static(&self, plugin: &str, path: &str) -> Response {
        if plugin != SHELL {
            return not_found(format!(
                "only the embedded web shell has /plugins/{SHELL}/static/; the files of {plugin} are under /plugins/{plugin}/<build>/"
            ));
        }
        let Some(path) = relative(path).filter(|clean| clean == path) else {
            return not_found(format!("{path:?} is not a plain relative path"));
        };
        let file = format!("{STATIC}{path}");
        match self.shells.active().and_then(|shell| shell.files.get(&file).cloned()) {
            Some(bytes) => file_response(bytes, &file, NO_CACHE),
            None => not_found(format!("the web shell has no {file}")),
        }
    }
}

pub(crate) async fn list(State(api): State<Arc<ReadApi>>) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "plugins": api.ui.items(),
            "shell_build": api.ui.shells.active().map(|shell| shell.build.clone()),
        })),
    )
        .into_response()
}

pub(crate) async fn plugin_file(
    State(api): State<Arc<ReadApi>>,
    RoutePath((plugin, build, file)): RoutePath<(String, String, String)>,
) -> Response {
    let Some(file) = relative(&file).filter(|clean| *clean == file) else {
        return not_found(format!("{file:?} is not a plain relative path"));
    };
    if api.ui.bundles.get(&plugin).is_none() || !is_build(&build) {
        return not_found(format!("no UI plugin {plugin} with build {build} is kept"));
    }
    api.ui.bundles.serve(&plugin, &build, &file, IMMUTABLE).await
}

pub(crate) async fn plugin_static(
    State(api): State<Arc<ReadApi>>,
    RoutePath((plugin, path)): RoutePath<(String, String)>,
) -> Response {
    api.ui.shell_static(&plugin, &path)
}

pub(crate) async fn shared_static(
    State(api): State<Arc<ShareApi>>,
    RoutePath((plugin, path)): RoutePath<(String, String)>,
) -> Response {
    api.ui.shell_static(&plugin, &path)
}

fn is_build(build: &str) -> bool {
    build.len() == 12 && build.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) struct Rejection {
    status: StatusCode,
    code: String,
    message: String,
}

impl Rejection {
    pub(super) fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Rejection {
        Rejection {
            status,
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Rejection {
        Rejection::new(StatusCode::BAD_REQUEST, INVALID_BUNDLE, message)
    }

    pub(crate) fn too_large(message: impl Into<String>) -> Rejection {
        Rejection::new(StatusCode::PAYLOAD_TOO_LARGE, BUNDLE_TOO_LARGE, message)
    }

    pub(super) fn failed(err: impl Into<DeskError>) -> Rejection {
        let err = err.into();
        Rejection::new(StatusCode::INTERNAL_SERVER_ERROR, err.code(), err.to_string())
    }
}

pub(crate) async fn upload(
    State(hub): State<Arc<Hub>>,
    Extension(JoinedClient(client)): Extension<JoinedClient>,
    RoutePath(plugin): RoutePath<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let client = client.expect("the certificate guard admits only joined clients here");
    match accept(&hub, &client, &plugin, &headers, body).await {
        Ok(reply) => Json(reply).into_response(),
        Err(rejection) => {
            tracing::warn!(
                event = "ui.plugin_rejected",
                instance = %hub.instance(),
                plugin = %plugin,
                client = %client,
                code = %rejection.code,
                reason = %rejection.message,
            );
            error(rejection.status, &rejection.code, rejection.message)
        }
    }
}

async fn accept(
    hub: &Arc<Hub>,
    client: &str,
    plugin: &str,
    headers: &HeaderMap,
    body: Body,
) -> Result<Value, Rejection> {
    let main = main_client(hub.store()).await.map_err(Rejection::failed)?;
    if main.as_deref() != Some(client) {
        return Err(Rejection::new(
            StatusCode::FORBIDDEN,
            MAIN_LOCK_VIOLATION,
            format!("only the main repository client uploads UI plugins; {client} is not it (main: {main:?})"),
        ));
    }
    let source = headers
        .get(SOURCE_HEADER)
        .ok_or_else(|| Rejection::invalid(format!("the X-Bundle-Source header is missing; it is one of {SOURCES:?}")))?;
    let source = source
        .to_str()
        .ok()
        .and_then(|value| SOURCES.into_iter().find(|known| *known == value))
        .ok_or_else(|| Rejection::invalid(format!("X-Bundle-Source is {source:?}; it is one of {SOURCES:?}")))?;
    let archive = axum::body::to_bytes(body, ARCHIVE_MAX)
        .await
        .map_err(|e| Rejection::too_large(format!("the archive is over {ARCHIVE_MAX} bytes: {e}")))?;
    let declared = headers
        .get(SHA_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| Rejection::invalid("the X-Bundle-Sha256 header is missing"))?;
    let sha256 = content_hash(&archive);
    if !sha256.eq_ignore_ascii_case(declared.trim()) {
        return Err(Rejection::invalid(format!(
            "X-Bundle-Sha256 is {declared}, but the archive's SHA-256 is {sha256}"
        )));
    }
    let files = tokio::task::spawn_blocking(move || bundles::unpack(&archive, PLUGIN_LIMITS))
        .await
        .map_err(|e| Rejection::failed(DeskError::io("unpack the UI bundle", e)))??;
    let checked = check_bundle(plugin, &files).map_err(Rejection::invalid)?;
    let build = build_id(&files);
    let version = format!("{}+{build}", checked.version);
    hub.ui()
        .bundles
        .store(hub.store(), checked, build.clone(), sha256.clone(), source, files)
        .await
        .map_err(Rejection::failed)?;
    hub.push().changed(ChangeKind::Ui, None);
    tracing::info!(
        event = "ui.plugin_accepted",
        instance = %hub.instance(),
        plugin,
        version = %version,
        content_hash = %sha256,
        mode = source,
        client,
    );
    Ok(json!({ "plugin": plugin, "version": version, "build": build }))
}

async fn main_client(store: &Store) -> Result<Option<String>, StoreError> {
    store
        .read(HotDb::Desk, |conn| {
            conn.query_row("SELECT client FROM projects WHERE kind = 'main'", [], |row| row.get(0))
                .optional()
                .map_err(StoreError::from)
        })
        .await
}

pub(crate) async fn shell_status(State(api): State<Arc<ReadApi>>) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(api.ui.shells.status())).into_response()
}

fn shell_refused(hub: &Hub, target: &str, rejection: Rejection) -> Response {
    tracing::warn!(
        event = "ui.shell_refused",
        instance = %hub.instance(),
        target,
        code = %rejection.code,
        reason = %rejection.message,
    );
    error(rejection.status, &rejection.code, rejection.message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShellUpload {
    sha256: String,
}

pub(crate) async fn shell_upload(
    State(api): State<Arc<ControlApi>>,
    declared: Result<Query<ShellUpload>, QueryRejection>,
    body: Body,
) -> Response {
    let hub = &api.hub;
    let Query(declared) = match declared {
        Ok(declared) => declared,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    match accept_shell(hub, declared.sha256.trim().to_ascii_lowercase(), body).await {
        Ok(reply) => {
            hub.push().changed(ChangeKind::Ui, None);
            Json(reply).into_response()
        }
        Err(rejection) => shell_refused(hub, "upload", rejection),
    }
}

async fn accept_shell(hub: &Arc<Hub>, declared: String, body: Body) -> Result<Value, Rejection> {
    let archive = axum::body::to_bytes(body, SHELL_ARCHIVE_MAX)
        .await
        .map_err(|e| Rejection::too_large(format!("the archive is over {SHELL_ARCHIVE_MAX} bytes: {e}")))?;
    let sha256 = content_hash(&archive);
    if sha256 != declared {
        return Err(Rejection::invalid(format!(
            "?sha256= is {declared}, but the archive's SHA-256 is {sha256}"
        )));
    }
    let files = tokio::task::spawn_blocking(move || bundles::unpack(&archive, SHELL_LIMITS))
        .await
        .map_err(|e| Rejection::failed(DeskError::io("unpack the web shell", e)))??;
    hub.ui().shells.upload(hub.store(), sha256, files).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Activate {
    build: String,
}

pub(crate) async fn shell_activate(
    State(api): State<Arc<ControlApi>>,
    parsed: Result<Json<Activate>, JsonRejection>,
) -> Response {
    let hub = &api.hub;
    let Json(request) = match parsed {
        Ok(parsed) => parsed,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    match hub.ui().shells.activate(hub.store(), &request.build).await {
        Ok(reply) => {
            hub.push().changed(ChangeKind::Ui, None);
            Json(reply).into_response()
        }
        Err(rejection) => shell_refused(hub, &request.build, rejection),
    }
}
