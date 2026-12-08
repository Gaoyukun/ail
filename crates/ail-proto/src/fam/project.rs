use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use crate::error::{PROTO_DECODE_ERROR, ProtoError};
use crate::registry::{DOWN, MsgType, REQ, RES, UP, ty};

pub(crate) static TYPES: [MsgType; 9] = [
    ty("project", "checkout", DOWN, REQ).reply("ok").effect().cap("git"),
    ty("project", "worktree_add", DOWN, REQ).reply("worktree").effect().cap("git"),
    ty("project", "worktree", UP, RES),
    ty("project", "inspect", DOWN, REQ).reply("inspected").effect().cap("git"),
    ty("project", "inspected", UP, RES),
    ty("project", "land", DOWN, REQ).reply("landed").effect().cap("git"),
    ty("project", "landed", UP, RES),
    ty("project", "discard", DOWN, REQ).reply("ok").effect().cap("git"),
    ty("project", "config_push", UP, REQ).reply("ok"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub name: String,
    pub kind: String,
    pub branch: Option<String>,
    pub remote: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkout {
    pub effect_id: String,
    pub project: String,
    pub kind: String,
    pub branch: Option<String>,
    pub remote: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeAdd {
    pub effect_id: String,
    pub project: String,
    pub name: String,
    pub base: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeAdded {
    pub path: String,
    pub branch: String,
    pub base: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeInspect {
    pub effect_id: String,
    pub project: String,
    pub name: String,
    pub base: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeInspected {
    pub head: String,
    pub clean: bool,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeLand {
    pub effect_id: String,
    pub project: String,
    pub name: String,
    pub worktree_id: String,
    pub target: String,
    pub expected_head: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeLanded {
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeDiscard {
    pub effect_id: String,
    pub project: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    pub projects: Vec<Placement>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigPush {
    pub commits: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
}

impl ConfigPush {
    pub fn new(commits: BTreeMap<String, String>, files: &BTreeMap<String, Vec<u8>>) -> ConfigPush {
        ConfigPush {
            commits,
            files: files
                .iter()
                .map(|(path, bytes)| (path.clone(), STANDARD.encode(bytes)))
                .collect(),
        }
    }

    pub fn decode_files(&self) -> Result<BTreeMap<String, Vec<u8>>, ProtoError> {
        self.files
            .iter()
            .map(|(path, text)| {
                STANDARD
                    .decode(text.as_bytes())
                    .map(|bytes| (path.clone(), bytes))
                    .map_err(|e| {
                        ProtoError::new(PROTO_DECODE_ERROR, format!("file {path} is not base64: {e}"))
                            .at("project", "config_push")
                    })
            })
            .collect()
    }
}
