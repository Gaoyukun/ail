use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ail_engine::NOT_FOUND;
use ail_proto::ErrBody;
use axum::Json;
use axum::body::Body;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Extension, Path as RoutePath, Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

use crate::api::{ControlApi, Page, page_limit};
use crate::hub::{Hub, Refusal, now_ms};
use crate::join::JoinedClient;
use crate::push::ChangeKind;

pub(super) const LIST: &str = "/api/artifacts";
const DIR: &str = "artifacts";
const BLOB: &str = "blob";
const META: &str = "meta.json";
const STAGING: &str = ".tmp-";
const SIZE_MAX: u64 = 512 * 1024 * 1024;
const FIELD_MAX: usize = 64;
const SHA256_HEX: usize = 64;
const STREAM_CHUNK: usize = 64 * 1024;
const ARTIFACT_TOO_LARGE: &str = "ARTIFACT_TOO_LARGE";
const ARTIFACT_CONFLICT: &str = "ARTIFACT_CONFLICT";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Declared {
    version: String,
    os: String,
    arch: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    sha256: String,
    size: u64,
    uploaded_at: i64,
    version: String,
    os: String,
    arch: String,
}


fn root(hub: &Hub) -> PathBuf {
    hub.store().data_dir().join(DIR)
}

fn is_sha256(text: &str) -> bool {
    text.len() == SHA256_HEX && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn check_declared(declared: &Declared) -> Result<(), Refusal> {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-');
    for (name, value) in [
        ("version", &declared.version),
        ("os", &declared.os),
        ("arch", &declared.arch),
    ] {
        if value.is_empty() || value.len() > FIELD_MAX || !value.bytes().all(allowed) {
            return Err(Refusal::invalid(format!(
                "{name} {value:?} must be 1 to {FIELD_MAX} letters, digits or . _ + -"
            )));
        }
    }
    Ok(())
}

fn check_size(headers: &HeaderMap) -> Result<(), Refusal> {
    let value = headers
        .get(header::CONTENT_LENGTH)
        .ok_or_else(|| Refusal::invalid("POST /api/artifacts needs a Content-Length header"))?;
    let size: u64 = value
        .to_str()
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| Refusal::invalid(format!("Content-Length {value:?} is not a byte count")))?;
    if size == 0 {
        return Err(Refusal::invalid("the artifact is empty"));
    }
    if size > SIZE_MAX {
        return Err(Refusal {
            status: 413,
            body: ErrBody {
                code: ARTIFACT_TOO_LARGE.to_string(),
                message: format!("the artifact is {size} bytes, over the limit of {SIZE_MAX}"),
                details: Some(json!({ "max_bytes": SIZE_MAX })),
            },
        });
    }
    Ok(())
}

fn staging_name() -> Result<String, Refusal> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|e| Refusal::io("draw a name for the staging directory", e))?;
    Ok(format!("{STAGING}{}", hex(&bytes)))
}

pub(crate) async fn upload(
    State(api): State<Arc<ControlApi>>,
    declared: Result<Query<Declared>, QueryRejection>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    match accept(&api.hub, declared, &headers, body).await {
        Ok(artifact) => {
            api.hub.push().changed(ChangeKind::Artifacts, None);
            Json(artifact).into_response()
        }
        Err(refused) => {
            tracing::warn!(
                event = "artifact.rejected",
                instance = %api.hub.instance(),
                code = %refused.body.code,
                reason = %refused.body.message,
            );
            refused.into_response()
        }
    }
}

async fn accept(
    hub: &Hub,
    declared: Result<Query<Declared>, QueryRejection>,
    headers: &HeaderMap,
    body: Body,
) -> Result<Artifact, Refusal> {
    let Query(declared) = declared.map_err(|e| Refusal::invalid(e.body_text()))?;
    check_declared(&declared)?;
    check_size(headers)?;
    let root = root(hub);
    let staging = root.join(staging_name()?);
    tokio::fs::create_dir_all(&staging)
        .await
        .map_err(|e| Refusal::io(format!("create {}", staging.display()), e))?;
    let placed = place(hub, &root, &staging, declared, body).await;
    match tokio::fs::remove_dir_all(&staging).await {
        Ok(()) => placed,
        Err(e) if e.kind() == io::ErrorKind::NotFound => placed,
        Err(e) => {
            let left = Refusal::io(format!("remove the staging directory {}", staging.display()), e);
            Err(match placed {
                Ok(_) => left,
                Err(refused) => refused.and(left),
            })
        }
    }
}

async fn place(
    hub: &Hub,
    root: &Path,
    staging: &Path,
    declared: Declared,
    body: Body,
) -> Result<Artifact, Refusal> {
    let (sha256, size) = receive(&staging.join(BLOB), body).await?;
    let artifact = Artifact {
        sha256,
        size,
        uploaded_at: now_ms(),
        version: declared.version,
        os: declared.os,
        arch: declared.arch,
    };
    if let Some(stored) = load(root, &artifact.sha256).await? {
        return same_declaration(stored, &artifact, &root.join(&artifact.sha256));
    }
    let meta = staging.join(META);
    let mut file = create(&meta).await?;
    let record = serde_json::to_vec(&artifact).expect("an artifact record serializes to JSON");
    write(&mut file, &meta, &record).await?;
    finish(file, &meta).await?;
    let target = root.join(&artifact.sha256);
    tokio::fs::rename(staging, &target).await.map_err(|e| {
        Refusal::io(format!("rename {} to {}", staging.display(), target.display()), e)
    })?;
    tracing::info!(
        event = "artifact.stored",
        instance = %hub.instance(),
        sha256 = %artifact.sha256,
        size = artifact.size,
        version = %artifact.version,
        os = %artifact.os,
        arch = %artifact.arch,
    );
    Ok(artifact)
}

async fn create(path: &Path) -> Result<File, Refusal> {
    File::create(path)
        .await
        .map_err(|e| Refusal::io(format!("create {}", path.display()), e))
}

async fn write(file: &mut File, path: &Path, bytes: &[u8]) -> Result<(), Refusal> {
    file.write_all(bytes)
        .await
        .map_err(|e| Refusal::io(format!("write {}", path.display()), e))
}

async fn finish(mut file: File, path: &Path) -> Result<(), Refusal> {
    file.flush()
        .await
        .map_err(|e| Refusal::io(format!("write {}", path.display()), e))?;
    file.sync_all()
        .await
        .map_err(|e| Refusal::io(format!("sync {}", path.display()), e))
}

async fn receive(path: &Path, body: Body) -> Result<(String, u64), Refusal> {
    let mut file = create(path).await?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk
            .map_err(|e| Refusal::invalid(format!("the upload broke off after {size} bytes: {e}")))?;
        hash.update(&chunk);
        size += chunk.len() as u64;
        write(&mut file, path, &chunk).await?;
    }
    finish(file, path).await?;
    Ok((hex(&hash.finalize()), size))
}

async fn load(root: &Path, sha256: &str) -> Result<Option<Artifact>, Refusal> {
    let path = root.join(sha256).join(META);
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Refusal::io(format!("read {}", path.display()), e)),
    };
    let artifact: Artifact = serde_json::from_slice(&bytes)
        .map_err(|e| Refusal::io(format!("parse {}", path.display()), e))?;
    if artifact.sha256 != sha256 {
        return Err(Refusal::io(
            format!("check {}", path.display()),
            format!("it records the SHA-256 {}", artifact.sha256),
        ));
    }
    Ok(Some(artifact))
}

fn same_declaration(stored: Artifact, upload: &Artifact, dir: &Path) -> Result<Artifact, Refusal> {
    if stored.version == upload.version && stored.os == upload.os && stored.arch == upload.arch {
        return Ok(stored);
    }
    Err(Refusal::new(
        409,
        ARTIFACT_CONFLICT,
        format!(
            "{} is already stored as version {} for {}/{}, not {} for {}/{}; remove {} to declare it anew",
            stored.sha256,
            stored.version,
            stored.os,
            stored.arch,
            upload.version,
            upload.os,
            upload.arch,
            dir.display()
        ),
    ))
}

pub(crate) async fn list(
    State(api): State<Arc<ControlApi>>,
    page: Result<Query<Page>, QueryRejection>,
) -> Response {
    let limit = match page_limit(api.hub.instance(), LIST, page) {
        Ok(limit) => limit,
        Err(refused) => return refused,
    };
    match scan(&root(&api.hub)).await {
        Ok(mut items) => {
            items.truncate(limit as usize);
            Json(json!({ "items": items })).into_response()
        }
        Err(refused) => refused.into_response(),
    }
}

async fn scan(root: &Path) -> Result<Vec<Artifact>, Refusal> {
    let unreadable = |e: io::Error| Refusal::io(format!("read {}", root.display()), e);
    let mut entries = match tokio::fs::read_dir(root).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(unreadable(e)),
    };
    let mut artifacts = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(unreadable)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(STAGING) {
            continue;
        }
        if !is_sha256(&name) {
            return Err(Refusal::io(
                format!("read {}", root.display()),
                format!("{name} is not an artifact directory"),
            ));
        }
        let artifact = load(root, &name).await?.ok_or_else(|| {
            Refusal::io(
                format!("read {}", entry.path().display()),
                format!("it has no {META}"),
            )
        })?;
        artifacts.push(artifact);
    }
    artifacts.sort_by(|a, b| {
        b.uploaded_at
            .cmp(&a.uploaded_at)
            .then_with(|| a.sha256.cmp(&b.sha256))
    });
    Ok(artifacts)
}

pub(crate) async fn download(
    State(hub): State<Arc<Hub>>,
    Extension(JoinedClient(client)): Extension<JoinedClient>,
    RoutePath(sha256): RoutePath<String>,
) -> Response {
    let client = client.expect("the certificate guard admits only joined clients here");
    match open(&hub, &sha256).await {
        Ok((file, size)) => {
            tracing::info!(
                event = "artifact.served",
                instance = %hub.instance(),
                client = %client,
                sha256 = %sha256,
                size,
            );
            let headers = [
                (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                (header::CONTENT_LENGTH, size.to_string()),
            ];
            let body = Body::from_stream(ReaderStream::with_capacity(file, STREAM_CHUNK));
            (headers, body).into_response()
        }
        Err(refused) => {
            tracing::warn!(
                event = "artifact.download_refused",
                instance = %hub.instance(),
                client = %client,
                sha256 = %sha256,
                code = %refused.body.code,
                reason = %refused.body.message,
            );
            refused.into_response()
        }
    }
}

fn checked(sha256: &str) -> Result<(), Refusal> {
    match is_sha256(sha256) {
        true => Ok(()),
        false => Err(Refusal::invalid(format!(
            "{sha256:?} is not a SHA-256 of {SHA256_HEX} lowercase hex digits"
        ))),
    }
}

fn unknown(sha256: &str) -> Refusal {
    Refusal::new(
        404,
        NOT_FOUND,
        format!("no artifact {sha256} is stored"),
    )
}

pub(super) async fn version_of(hub: &Hub, sha256: &str) -> Result<String, Refusal> {
    checked(sha256)?;
    match load(&root(hub), sha256).await? {
        Some(artifact) => Ok(artifact.version),
        None => Err(unknown(sha256)),
    }
}

async fn open(hub: &Hub, sha256: &str) -> Result<(File, u64), Refusal> {
    checked(sha256)?;
    let path = root(hub).join(sha256).join(BLOB);
    let file = match File::open(&path).await {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(unknown(sha256)),
        Err(e) => return Err(Refusal::io(format!("open {}", path.display()), e)),
    };
    let size = file
        .metadata()
        .await
        .map_err(|e| Refusal::io(format!("read the size of {}", path.display()), e))?
        .len();
    Ok((file, size))
}
