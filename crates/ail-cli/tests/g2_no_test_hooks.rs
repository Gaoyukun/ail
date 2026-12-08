use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ail_testkit::repo_root;
use regex::Regex;
use serde_json::Value;

fn crate_dirs() -> Vec<PathBuf> {
    let crates = repo_root().join("crates");
    let mut dirs: Vec<PathBuf> = fs::read_dir(&crates)
        .unwrap_or_else(|e| panic!("list {}: {e}", crates.display()))
        .map(|entry| entry.expect("crate entry").path())
        .filter(|path| path.join("Cargo.toml").is_file())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "no crates under {}", crates.display());
    dirs
}

fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("list {}: {e}", dir.display())) {
        let path = entry.expect("source entry").path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

fn cfg_bodies(compact: &str) -> Vec<String> {
    let mut bodies = Vec::new();
    for opener in ["cfg(", "cfg_attr("] {
        for (start, _) in compact.match_indices(opener) {
            let mut depth = 1;
            let body_start = start + opener.len();
            for (offset, ch) in compact[body_start..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            bodies.push(compact[body_start..body_start + offset].to_string());
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    bodies
}

#[test]
fn g2_product_sources_have_no_test_hooks() {
    let test_word = Regex::new(r"\btest\b").expect("regex");
    let test_feature = Regex::new(r#"feature="[^"]*test[^"]*""#).expect("regex");
    let mut findings = Vec::new();
    for dir in crate_dirs() {
        let mut files = Vec::new();
        rust_files(&dir.join("src"), &mut files);
        for file in files {
            let text =
                fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
            let mut found = Vec::new();
            if compact.contains("test_hook") {
                found.push("test_hook".to_string());
            }
            if compact.contains("#[test]") || compact.contains("#[tokio::test") {
                found.push("test function".to_string());
            }
            for body in cfg_bodies(&compact) {
                if test_word.is_match(&body)
                    || body.contains("debug_assertions")
                    || test_feature.is_match(&body)
                {
                    found.push(format!("cfg({body})"));
                }
            }
            for item in found {
                findings.push(format!("{}: {item}", file.display()));
            }
        }
    }
    assert!(
        findings.is_empty(),
        "test hooks in product code:\n{}",
        findings.join("\n")
    );
}

#[test]
fn g2_manifests_declare_no_test_features() {
    let mut manifests = vec![repo_root().join("Cargo.toml")];
    manifests.extend(crate_dirs().into_iter().map(|dir| dir.join("Cargo.toml")));
    let mut findings = Vec::new();
    for manifest in manifests {
        let text =
            fs::read_to_string(&manifest).unwrap_or_else(|e| panic!("{}: {e}", manifest.display()));
        if text.contains("test_hook") {
            findings.push(format!("{}: test_hook", manifest.display()));
        }
        let parsed: toml::Table =
            toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", manifest.display()));
        if let Some(features) = parsed.get("features").and_then(toml::Value::as_table) {
            for name in features
                .keys()
                .filter(|name| name.to_ascii_lowercase().contains("test"))
            {
                findings.push(format!("{}: feature {name}", manifest.display()));
            }
        }
    }
    assert!(
        findings.is_empty(),
        "test switches in manifests:\n{}",
        findings.join("\n")
    );
}

#[test]
fn g2_testkit_is_only_a_dev_dependency() {
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(repo_root())
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).expect("metadata JSON");
    let mut dev_users = Vec::new();
    let mut findings = Vec::new();
    for package in metadata["packages"].as_array().expect("packages") {
        let name = package["name"].as_str().expect("package name");
        for dependency in package["dependencies"].as_array().expect("dependencies") {
            if dependency["name"] != "ail-testkit" {
                continue;
            }
            match dependency["kind"].as_str() {
                Some("dev") => dev_users.push(name.to_string()),
                kind => findings.push(format!("{name} depends on ail-testkit as {kind:?}")),
            }
        }
    }
    assert!(findings.is_empty(), "{}", findings.join("\n"));
    assert!(
        dev_users.contains(&"ail-store".to_string()),
        "testkit users: {dev_users:?}"
    );
}
