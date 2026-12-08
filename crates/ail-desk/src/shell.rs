use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as RoutePath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::api::{ReadApi, error};

#[path = "../../ail-ui/check.rs"]
mod check;

use check::INDEX;

pub(crate) const NOT_FOUND: &str = "NOT_FOUND";
pub(crate) const IMMUTABLE: &str = "public, max-age=31536000, immutable";
pub(crate) const NO_CACHE: &str = "no-cache";
pub(crate) const API_CONTRACT: &str = env!("AIL_API_CONTRACT");
pub(crate) const SHELL_META: &str = "shell.json";
pub(crate) const INVALID_BUNDLE: &str = "INVALID_BUNDLE";
pub(crate) const SHELL_API_INCOMPATIBLE: &str = "SHELL_API_INCOMPATIBLE";
const ASSETS: &str = "assets/";
const HEAD_END: &str = "</head>";
const META_SCHEMA: u64 = 1;

#[derive(Clone, Default)]
pub struct UiAssets {
    pub shell: Option<BTreeMap<String, Vec<u8>>>,
    pub binary: String,
}

impl std::fmt::Debug for UiAssets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiAssets")
            .field("shell_files", &self.shell.as_ref().map(BTreeMap::len))
            .field("binary", &self.binary)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MetaFile {
    schema_version: u64,
    host_api_version: String,
    api_contract: String,
    commit: String,
}

pub(crate) struct Invalid {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl Invalid {
    fn bundle(message: impl Into<String>) -> Invalid {
        Invalid {
            code: INVALID_BUNDLE,
            message: message.into(),
        }
    }
}

pub(crate) fn build_id<'a>(files: impl IntoIterator<Item = (&'a String, &'a Vec<u8>)>) -> String {
    let mut hash = Sha256::new();
    for (path, content) in files {
        for bytes in [path.as_bytes(), content.as_slice()] {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
    }
    hash.finalize()[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) struct Shell {
    pub(crate) build: String,
    pub(crate) host_api_version: String,
    pub(crate) commit: String,
    index: Vec<u8>,
    pub(crate) files: BTreeMap<String, Vec<u8>>,
}

fn meta(files: &BTreeMap<String, Vec<u8>>) -> Result<MetaFile, Invalid> {
    let bytes = files
        .get(SHELL_META)
        .ok_or_else(|| Invalid::bundle(format!("it has no {SHELL_META}; `npm --prefix web run build` writes it")))?;
    let meta: MetaFile =
        serde_json::from_slice(bytes).map_err(|e| Invalid::bundle(format!("{SHELL_META} does not parse: {e}")))?;
    if meta.schema_version != META_SCHEMA {
        return Err(Invalid::bundle(format!(
            "{SHELL_META} has schemaVersion {}; this desk reads {META_SCHEMA}",
            meta.schema_version
        )));
    }
    if meta.host_api_version.is_empty() || meta.commit.is_empty() {
        return Err(Invalid::bundle(format!("{SHELL_META} has an empty hostApiVersion or commit")));
    }
    if meta.api_contract != API_CONTRACT {
        return Err(Invalid {
            code: SHELL_API_INCOMPATIBLE,
            message: format!(
                "the shell was built against API contract {}, but this desk serves {API_CONTRACT} (spec/contracts/api/routes.yaml and live.yaml differ); build the shell from the commit of this desk binary",
                meta.api_contract
            ),
        });
    }
    Ok(meta)
}

impl Shell {
    pub(crate) fn open(files: BTreeMap<String, Vec<u8>>) -> Result<Shell, Invalid> {
        let paths: Vec<&str> = files.keys().map(String::as_str).collect();
        check::check_shell(&paths, files.get(INDEX).map(Vec::as_slice)).map_err(Invalid::bundle)?;
        let meta = meta(&files)?;
        let build = build_id(&files);
        let html = std::str::from_utf8(&files[INDEX]).map_err(|e| Invalid::bundle(format!("{INDEX} is not UTF-8: {e}")))?;
        let at = html
            .find(HEAD_END)
            .ok_or_else(|| Invalid::bundle(format!("{INDEX} has no {HEAD_END}")))?;
        let mut index = String::with_capacity(html.len() + 64);
        index.push_str(&html[..at]);
        index.push_str(&format!(r#"<meta name="ail-shell-build" content="{build}">"#));
        index.push_str(&html[at..]);
        Ok(Shell {
            build,
            host_api_version: meta.host_api_version,
            commit: meta.commit,
            index: index.into_bytes(),
            files,
        })
    }
}

pub(crate) fn file_response(bytes: Vec<u8>, path: &str, cache: &'static str) -> Response {
    (
        [
            (header::CACHE_CONTROL, cache),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_TYPE, mime(path)),
        ],
        bytes,
    )
        .into_response()
}

pub(crate) fn not_found(what: impl Into<String>) -> Response {
    error(StatusCode::NOT_FOUND, NOT_FOUND, what)
}

pub(crate) async fn index(State(api): State<Arc<ReadApi>>) -> Response {
    match api.ui.shells.active() {
        Some(shell) => file_response(shell.index.clone(), INDEX, "no-store"),
        None => not_found("this desk runs without a web shell"),
    }
}

pub(crate) async fn asset(
    State(api): State<Arc<ReadApi>>,
    RoutePath(file): RoutePath<String>,
) -> Response {
    let path = format!("{ASSETS}{file}");
    match api.ui.shells.asset(&path).await {
        Ok(Some(bytes)) => file_response(bytes, &path, IMMUTABLE),
        Ok(None) => not_found(format!("no kept web shell has {path}")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "IO", format!("read {path} of a kept web shell: {e}")),
    }
}

pub(crate) fn mime(file: &str) -> &'static str {
    let extension = Path::new(file)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("js" | "mjs") => "text/javascript",
        Some("css") => "text/css",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("map" | "json") => "application/json",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("csv") => "text/csv; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}
