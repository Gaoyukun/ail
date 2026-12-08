use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ail_proto::{ErrBody, JsonResponse, get_json, post_json, put_bytes};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;

use crate::runner;

const SHELL_PATH: &str = "/api/ui/shell";
const ACTIVATE_PATH: &str = "/api/ui/shell/activate";

fn read_tree(root: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let dir = root.join(prefix);
    let entries = fs::read_dir(&dir).map_err(|e| format!("IO: list {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("IO: list {}: {e}", dir.display()))?;
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let kind = entry
            .file_type()
            .map_err(|e| format!("IO: {}: {e}", entry.path().display()))?;
        if kind.is_dir() {
            read_tree(root, &format!("{path}/"), files)?;
        } else if kind.is_file() {
            let bytes = fs::read(entry.path()).map_err(|e| format!("IO: read {}: {e}", entry.path().display()))?;
            files.insert(path, bytes);
        } else {
            return Err(format!("IO: {} is neither a file nor a directory", entry.path().display()));
        }
    }
    Ok(())
}

fn pack(dir: &Path) -> Result<Vec<u8>, String> {
    let mut files = BTreeMap::new();
    read_tree(dir, "", &mut files)?;
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    for (path, bytes) in &files {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_size(bytes.len() as u64);
        builder
            .append_data(&mut header, path, bytes.as_slice())
            .map_err(|e| format!("IO: pack {path}: {e}"))?;
    }
    builder
        .into_inner()
        .and_then(|gz| gz.finish())
        .map_err(|e| format!("IO: pack {}: {e}", dir.display()))
}

fn answer(what: &str, response: JsonResponse) -> Result<Value, String> {
    if response.status == 200 {
        return Ok(response.body);
    }
    let err: ErrBody = serde_json::from_value(response.body.clone()).map_err(|e| {
        format!("IO: {what} answered HTTP {} with an unexpected body ({e}): {}", response.status, response.body)
    })?;
    Err(format!("{}: {}", err.code, err.message))
}

async fn connect(control: &str) -> Result<TcpStream, String> {
    TcpStream::connect(control)
        .await
        .map_err(|e| format!("IO: connect to the control plane {control}: {e}"))
}

fn print(value: &Value) -> Result<(), String> {
    println!("{}", serde_json::to_string_pretty(value).map_err(|e| format!("IO: {e}"))?);
    Ok(())
}

pub(crate) fn push(control: String, dir: PathBuf) -> ExitCode {
    runner::run(|_, runtime| {
        let archive = pack(&dir)?;
        let sha256: String = Sha256::digest(&archive).iter().map(|byte| format!("{byte:02x}")).collect();
        let reply = runtime.block_on(async {
            let tcp = connect(&control).await?;
            let path = format!("{SHELL_PATH}?sha256={sha256}");
            let response = put_bytes(tcp, &control, &path, &[], archive)
                .await
                .map_err(|e| format!("IO: {e}"))?;
            answer(&format!("PUT {SHELL_PATH}"), response)
        })?;
        print(&reply)
    })
}

pub(crate) fn activate(control: String, build: String) -> ExitCode {
    runner::run(|_, runtime| {
        let reply = runtime.block_on(async {
            let tcp = connect(&control).await?;
            let response = post_json(tcp, &control, ACTIVATE_PATH, &json!({ "build": build }))
                .await
                .map_err(|e| format!("IO: {e}"))?;
            answer(&format!("POST {ACTIVATE_PATH}"), response)
        })?;
        print(&reply)
    })
}

pub(crate) fn status(control: String) -> ExitCode {
    runner::run(|_, runtime| {
        let reply = runtime.block_on(async {
            let tcp = connect(&control).await?;
            let response = get_json(tcp, &control, SHELL_PATH).await.map_err(|e| format!("IO: {e}"))?;
            answer(&format!("GET {SHELL_PATH}"), response)
        })?;
        print(&reply)
    })
}
