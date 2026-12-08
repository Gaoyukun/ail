use std::collections::BTreeMap;

use ail_config::ConfigSnapshot;
use ail_store::StoreError;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::EngineError;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    main_project: String,
    main_client: String,
    commits: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
}

pub(crate) struct Encoded {
    pub(crate) digest: String,
    pub(crate) content: String,
}

fn corrupt(id: i64, why: impl std::fmt::Display) -> EngineError {
    StoreError::Io {
        context: format!("config_snapshots row {id}"),
        message: why.to_string(),
    }
    .into()
}

pub(crate) fn encode(snapshot: &ConfigSnapshot) -> Encoded {
    let stored = Stored {
        main_project: snapshot.main_project.clone(),
        main_client: snapshot.main_client.clone(),
        commits: snapshot.commits.clone(),
        files: snapshot
            .files
            .iter()
            .map(|(path, bytes)| (path.clone(), STANDARD.encode(bytes)))
            .collect(),
    };
    let content = serde_json::to_string(&stored).expect("a snapshot of strings encodes as JSON");
    let digest = Sha256::digest(content.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Encoded { digest, content }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub main_project: String,
    pub commits: BTreeMap<String, String>,
    pub files: Vec<String>,
}

pub fn describe_snapshot(id: i64, content: &str) -> Result<SnapshotInfo, EngineError> {
    let stored: Stored = serde_json::from_str(content).map_err(|e| corrupt(id, e))?;
    Ok(SnapshotInfo {
        main_project: stored.main_project,
        commits: stored.commits,
        files: stored.files.into_keys().collect(),
    })
}

pub(crate) fn decode(id: i64, content: &str) -> Result<ConfigSnapshot, EngineError> {
    let stored: Stored = serde_json::from_str(content).map_err(|e| corrupt(id, e))?;
    let mut files = BTreeMap::new();
    for (path, text) in stored.files {
        let bytes = STANDARD
            .decode(text.as_bytes())
            .map_err(|e| corrupt(id, format!("{path} is not base64: {e}")))?;
        files.insert(path, bytes);
    }
    Ok(ConfigSnapshot {
        main_project: stored.main_project,
        main_client: stored.main_client,
        commits: stored.commits,
        files,
    })
}
