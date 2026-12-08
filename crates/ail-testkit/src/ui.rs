use std::collections::BTreeMap;

use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::contracts::repo_root;

#[path = "../../ail-ui/contract.rs"]
mod contract;

pub const UI_MANIFEST: &str = "manifest.json";
pub const SHELL_META: &str = "shell.json";

pub fn api_contract() -> String {
    contract::api_contract_at(&repo_root()).unwrap_or_else(|e| panic!("the desk API contract: {e}"))
}

pub fn shell_meta(api_contract: &str, commit: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schemaVersion": 1,
        "hostApiVersion": "1.1.0",
        "apiContract": api_contract,
        "commit": commit,
    }))
    .expect("encode shell.json")
}

pub enum TarEntry<'a> {
    File(&'a str, &'a [u8]),
    UncheckedPath(&'a str, &'a [u8]),
    Symlink(&'a str, &'a str),
}

pub fn ui_file_listing(files: &BTreeMap<String, Vec<u8>>) -> Value {
    Value::Object(
        files
            .iter()
            .filter(|(path, _)| path.as_str() != UI_MANIFEST)
            .map(|(path, bytes)| {
                let sha256: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
                (path.clone(), json!({ "sha256": sha256, "bytes": bytes.len() }))
            })
            .collect(),
    )
}

pub fn ui_source_manifest(id: &str) -> Value {
    json!({
        "schemaVersion": 1,
        "id": id,
        "name": "Demo",
        "version": "1.0.0",
        "hostApiVersion": "^1.0.0",
        "contributes": { "views": [{ "id": "main", "title": { "zh": "主视图", "en": "Main" } }] },
    })
}

pub fn ui_manifest(id: &str, overrides: &Value, files: &BTreeMap<String, Vec<u8>>) -> Value {
    let mut manifest = ui_source_manifest(id);
    manifest["entry"] = json!("entry.js");
    manifest["files"] = ui_file_listing(files);
    if let Some(fields) = overrides.as_object() {
        for (key, value) in fields {
            manifest[key] = value.clone();
        }
    }
    manifest
}

pub fn tar_gz(entries: &[TarEntry<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for entry in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_mtime(0);
        match entry {
            TarEntry::File(path, bytes) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(bytes.len() as u64);
                builder
                    .append_data(&mut header, path, *bytes)
                    .unwrap_or_else(|e| panic!("add {path} to the archive: {e}"));
            }
            TarEntry::UncheckedPath(path, bytes) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(bytes.len() as u64);
                let name = &mut header.as_old_mut().name;
                name[..path.len()].copy_from_slice(path.as_bytes());
                header.set_cksum();
                builder
                    .append(&header, *bytes)
                    .unwrap_or_else(|e| panic!("add {path} to the archive: {e}"));
            }
            TarEntry::Symlink(path, target) => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                header
                    .set_link_name(target)
                    .unwrap_or_else(|e| panic!("link {path} to {target}: {e}"));
                builder
                    .append_data(&mut header, path, &[][..])
                    .unwrap_or_else(|e| panic!("add {path} to the archive: {e}"));
            }
        }
    }
    builder
        .into_inner()
        .and_then(|gz| gz.finish())
        .expect("finish the archive")
}

pub fn ui_fixture_shell() -> BTreeMap<String, Vec<u8>> {
    let files = [
        (
            "index.html",
            "<!doctype html><html><head><title>t</title>\
             <script type=\"importmap\">{\"imports\":{\"react\":\"/assets/react.js\",\"react/jsx-runtime\":\"/assets/react-jsx-runtime.js\",\
             \"react-dom\":\"/assets/react-dom.js\",\"react-dom/client\":\"/assets/react-dom-client.js\",\"@ail/ui-sdk\":\"/assets/ail-ui-sdk.js\"}}</script>\
             <script type=\"module\" src=\"/assets/app.js\"></script></head><body></body></html>",
        ),
        ("assets/app.js", "export const app = 1;"),
        ("static/sdk.js", "export const sdk = 1;"),
    ];
    let mut shell: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
        .collect();
    shell.insert(SHELL_META.to_string(), shell_meta(&api_contract(), "fixture"));
    shell
}
