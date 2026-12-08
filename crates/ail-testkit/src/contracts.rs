use std::fs;
use std::path::{Path, PathBuf};

use serde_yaml::Value;

pub fn repo_root() -> PathBuf {
    let start = Path::new(env!("CARGO_MANIFEST_DIR"));
    start
        .ancestors()
        .find(|dir| dir.join("spec").join("contracts").is_dir() && dir.join("Cargo.toml").is_file())
        .unwrap_or_else(|| {
            panic!(
                "no repository root with spec/contracts above {}",
                start.display()
            )
        })
        .to_path_buf()
}

pub fn contract_path(relative: &str) -> PathBuf {
    repo_root().join("spec").join("contracts").join(relative)
}

pub fn contract_text(relative: &str) -> String {
    let path = contract_path(relative);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read contract {}: {e}", path.display()))
}

pub fn contract_yaml(relative: &str) -> Value {
    let path = contract_path(relative);
    serde_yaml::from_str(&contract_text(relative))
        .unwrap_or_else(|e| panic!("parse contract {}: {e}", path.display()))
}

#[derive(Debug, Clone)]
pub struct RouteContract {
    pub method: String,
    pub path: String,
    pub planes: Vec<String>,
    pub write: bool,
}

impl RouteContract {
    pub fn on(&self, plane: &str) -> bool {
        self.planes.iter().any(|declared| declared == plane)
    }

    pub fn sample_path(&self) -> String {
        self.path
            .split('/')
            .map(
                |segment| match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                    Some(name) => format!("sample-{name}"),
                    None => segment.to_string(),
                },
            )
            .collect::<Vec<_>>()
            .join("/")
    }
}

impl std::fmt::Display for RouteContract {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.method, self.path)
    }
}

pub fn route_contracts() -> Vec<RouteContract> {
    let doc = contract_yaml("api/routes.yaml");
    doc["routes"]
        .as_sequence()
        .expect("api/routes.yaml has a routes list")
        .iter()
        .map(|route| {
            let text = |key: &str| {
                route[key]
                    .as_str()
                    .unwrap_or_else(|| panic!("route {route:?} has no {key}"))
                    .to_string()
            };
            RouteContract {
                method: text("method"),
                path: text("path"),
                planes: route["planes"]
                    .as_sequence()
                    .unwrap_or_else(|| panic!("route {route:?} has no planes"))
                    .iter()
                    .map(|plane| plane.as_str().expect("plane names are text").to_string())
                    .collect(),
                write: route["write"].as_bool() == Some(true),
            }
        })
        .collect()
}

pub fn event_contract(name: &str) -> (String, Vec<String>) {
    let doc = contract_yaml("logs/events.yaml");
    let events = doc["events"]
        .as_sequence()
        .expect("logs/events.yaml has an events list");
    let entry = events
        .iter()
        .find(|entry| entry["event"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("logs/events.yaml has no event {name}"));
    let level = entry["level"]
        .as_str()
        .unwrap_or_else(|| panic!("event {name} has no level"))
        .to_string();
    let fields = entry["fields"]
        .as_sequence()
        .unwrap_or_else(|| panic!("event {name} has no fields"))
        .iter()
        .map(|field| {
            field
                .as_str()
                .unwrap_or_else(|| panic!("event {name} has a non-string field"))
                .to_string()
        })
        .collect();
    (level, fields)
}
