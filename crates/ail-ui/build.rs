#[path = "check.rs"]
mod check;
#[path = "contract.rs"]
mod contract;

use std::fs;
use std::path::{Path, PathBuf};

const SHELL_META: &str = "shell.json";
const BUILD_HINT: &str = "run `npm --prefix web ci` and `npm --prefix web run build` first";

fn files(root: &Path, prefix: &str, out: &mut Vec<String>) {
    let dir = root.join(prefix);
    let entries = fs::read_dir(&dir).unwrap_or_else(|e| panic!("{} cannot be read ({e}): {BUILD_HINT}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("{} cannot be listed ({e})", dir.display()));
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let kind = entry
            .file_type()
            .unwrap_or_else(|e| panic!("{} has no file type ({e})", entry.path().display()));
        if kind.is_dir() {
            files(root, &format!("{path}/"), out);
        } else {
            out.push(path);
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let dist = manifest_dir.join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    assert!(dist.is_dir(), "{} does not exist: {BUILD_HINT}", dist.display());
    let mut paths = Vec::new();
    files(&dist, "", &mut paths);
    let index = dist.join(check::INDEX);
    let html = index
        .is_file()
        .then(|| fs::read(&index).unwrap_or_else(|e| panic!("read {}: {e}", index.display())));
    let listed: Vec<&str> = paths.iter().map(String::as_str).collect();
    if let Err(reason) = check::check_shell(&listed, html.as_deref()) {
        panic!("{} is not a web shell build: {reason}; {BUILD_HINT}", dist.display());
    }
    let repo = manifest_dir.join("../..");
    for source in contract::CONTRACT_SOURCES {
        println!("cargo:rerun-if-changed={}", repo.join(source).display());
    }
    let expected = contract::api_contract_at(&repo).unwrap_or_else(|e| panic!("the desk API contract: {e}"));
    let meta_path = dist.join(SHELL_META);
    let meta = fs::read(&meta_path).unwrap_or_else(|e| panic!("read {} ({e}): {BUILD_HINT}", meta_path.display()));
    let meta: serde_json::Value =
        serde_json::from_slice(&meta).unwrap_or_else(|e| panic!("{} is not JSON: {e}", meta_path.display()));
    let built = meta["apiContract"].as_str().unwrap_or_else(|| panic!("{} has no apiContract", meta_path.display()));
    assert_eq!(
        built,
        expected,
        "{} was built against API contract {built}, but spec/contracts/api is now {expected}: {BUILD_HINT}",
        meta_path.display()
    );
}
