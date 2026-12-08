use std::fs;
use std::path::{Path, PathBuf};

use ail_testkit::{contract_yaml, repo_root};

const CONTRACT_LOOP: [&str; 2] = ["logs/events.yaml", "assert_event_contract"];
const PREFIX_FILTER: &str = "starts_with(\"";

fn sources(dir: &Path, found: &mut Vec<(PathBuf, String)>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("list {}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            found.push((path, text));
        }
    }
}

fn test_sources() -> Vec<(PathBuf, String)> {
    let crates = repo_root().join("crates");
    let mut found = Vec::new();
    for entry in fs::read_dir(&crates).unwrap_or_else(|e| panic!("list {}: {e}", crates.display())) {
        let tests = entry.expect("a crate").path().join("tests");
        if tests.is_dir() {
            sources(&tests, &mut found);
        }
    }
    assert!(!found.is_empty(), "no test sources under {}", crates.display());
    found
}

fn asserts(text: &str, event: &str) -> bool {
    if text.contains(&format!("\"{event}\"")) {
        return true;
    }
    CONTRACT_LOOP.iter().all(|needle| text.contains(needle))
        && text
            .split(PREFIX_FILTER)
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .any(|prefix| !prefix.is_empty() && event.starts_with(prefix))
}

#[test]
fn x_2_every_m1_event_is_asserted_by_some_test() {
    let events: Vec<String> = contract_yaml("logs/events.yaml")["events"]
        .as_sequence()
        .expect("events list")
        .iter()
        .filter(|entry| entry["stage"].as_str() == Some("m1"))
        .map(|entry| entry["event"].as_str().expect("event name").to_string())
        .collect();
    assert!(!events.is_empty(), "events.yaml lists m1 events");
    let sources = test_sources();
    let missing: Vec<&String> = events
        .iter()
        .filter(|event| !sources.iter().any(|(_, text)| asserts(text, event)))
        .collect();
    assert!(missing.is_empty(), "m1 events no test under crates/*/tests asserts: {missing:?}");
}
