use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use ail_git::GitOps;
use ail_proto::{DialTarget, client_config, put_bytes, server_name};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::projects::project_dir;

const PLUGIN_FILE: &str = "/.ail/plugin.yaml";
pub(crate) const MANIFEST: &str = "manifest.json";
const SOURCE_MARK: &str = "package.json";
const SHA_HEADER: &str = "X-Bundle-Sha256";
const SOURCE_HEADER: &str = "X-Bundle-Source";
const AUTHORITY: &str = "ail-desk";

#[derive(Deserialize)]
struct PluginFile {
    #[serde(default)]
    ui: Option<UiDecl>,
}

#[derive(Deserialize)]
struct UiDecl {
    path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Prebuilt,
    ClientBuild,
}

impl Source {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Prebuilt => "prebuilt",
            Self::ClientBuild => "client_build",
        }
    }
}

pub(crate) struct Bundle {
    pub(crate) project: String,
    pub(crate) plugin: String,
    pub(crate) sha256: String,
    pub(crate) source: Source,
    archive: Vec<u8>,
}

pub(crate) enum Found {
    Bundle(Bundle),
    Source {
        project: String,
        path: String,
        files: BTreeMap<String, Vec<u8>>,
    },
    Problem {
        project: String,
        detail: String,
    },
}

pub(crate) struct UploadError {
    pub(crate) detail: String,
    pub(crate) retry: bool,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(text, "{byte:02x}").expect("writing to a String cannot fail");
    }
    text
}

pub(crate) fn bundles(git: &dyn GitOps, projects_dir: &Path, files: &BTreeMap<String, Vec<u8>>) -> Vec<Found> {
    files
        .iter()
        .filter_map(|(key, text)| Some((key.strip_suffix(PLUGIN_FILE)?, text)))
        .filter_map(|(project, text)| {
            let found = match serde_yaml::from_slice::<PluginFile>(text) {
                Ok(PluginFile { ui: None }) => return None,
                Ok(PluginFile { ui: Some(ui) }) => bundle(git, projects_dir, project, &ui.path),
                Err(e) => Err(format!("{project}{PLUGIN_FILE} is not readable YAML: {e}")),
            };
            Some(found.unwrap_or_else(|detail| Found::Problem {
                project: project.to_string(),
                detail,
            }))
        })
        .collect()
}

fn bundle(git: &dyn GitOps, projects_dir: &Path, project: &str, path: &str) -> Result<Found, String> {
    let dir = project_dir(projects_dir, project).map_err(|e| e.message)?;
    let committed = git
        .read_committed(&dir, &[path])
        .map_err(|e| format!("read ui.path {path} of {project}: {e}"))?;
    let prefix = format!("{}/", path.trim_end_matches('/'));
    let files: BTreeMap<String, Vec<u8>> = committed
        .files
        .into_iter()
        .filter_map(|(key, bytes)| Some((key.strip_prefix(&prefix)?.to_string(), bytes)))
        .collect();
    if files.is_empty() {
        return Err(format!("ui.path {path} of {project} has no committed files"));
    }
    if files.contains_key(SOURCE_MARK) {
        return Ok(Found::Source {
            project: project.to_string(),
            path: path.to_string(),
            files,
        });
    }
    pack(project, path, &files, Source::Prebuilt).map(Found::Bundle)
}

pub(crate) fn pack(
    project: &str,
    path: &str,
    files: &BTreeMap<String, Vec<u8>>,
    source: Source,
) -> Result<Bundle, String> {
    let manifest = files
        .get(MANIFEST)
        .ok_or_else(|| format!("ui.path {path} of {project} has no {MANIFEST} at its root"))?;
    let manifest: Value = serde_json::from_slice(manifest)
        .map_err(|e| format!("{project}/{path}/{MANIFEST} is not JSON: {e}"))?;
    let plugin = manifest["id"]
        .as_str()
        .ok_or_else(|| format!("{project}/{path}/{MANIFEST} has no id"))?
        .to_string();
    let archive = tar_gz(files).map_err(|e| format!("pack {project}/{path}: {e}"))?;
    Ok(Bundle {
        project: project.to_string(),
        plugin,
        sha256: hex(&Sha256::digest(&archive)),
        source,
        archive,
    })
}

fn tar_gz(files: &BTreeMap<String, Vec<u8>>) -> std::io::Result<Vec<u8>> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    for (path, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_size(bytes.len() as u64);
        builder.append_data(&mut header, path, bytes.as_slice())?;
    }
    builder.into_inner()?.finish()
}

pub(crate) async fn upload(target: &DialTarget, bundle: &Bundle) -> Result<String, UploadError> {
    let again = |detail: String| UploadError { detail, retry: true };
    let config = client_config(&target.identity).map_err(|e| UploadError {
        detail: format!("client TLS config: {e}"),
        retry: false,
    })?;
    let tcp = TcpStream::connect(&target.desk)
        .await
        .map_err(|e| again(format!("connect {}: {e}", target.desk)))?;
    let tls = TlsConnector::from(config)
        .connect(server_name(), tcp)
        .await
        .map_err(|e| again(format!("TLS to {}: {e}", target.desk)))?;
    let path = format!("/ui-bundles/{}", bundle.plugin);
    let response = put_bytes(
        tls,
        AUTHORITY,
        &path,
        &[(SHA_HEADER, &bundle.sha256), (SOURCE_HEADER, bundle.source.name())],
        bundle.archive.clone(),
    )
    .await
    .map_err(again)?;
    if response.status != 200 {
        return Err(UploadError {
            detail: format!("PUT {path} answered HTTP {}: {}", response.status, response.body),
            retry: response.status >= 500,
        });
    }
    response.body["build"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| UploadError {
            detail: format!("PUT {path} answered HTTP 200 without a build: {}", response.body),
            retry: false,
        })
}
