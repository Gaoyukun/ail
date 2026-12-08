use serde::{Deserialize, Serialize};

use crate::registry::{DOWN, MsgType, ONE, REQ, UP, ty};

pub(crate) static TYPES: [MsgType; 3] = [
    ty("version", "switch", DOWN, REQ).reply("ok").effect(),
    ty("version", "phase", UP, ONE),
    ty("version", "result", UP, ONE),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    pub effect_id: String,
    pub switch_id: String,
    pub version: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchPhase {
    Preflight,
    Draining,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Phase {
    pub switch_id: String,
    pub phase: SwitchPhase,
    pub at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchOutcome {
    Switched,
    RolledBack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchResult {
    pub switch_id: String,
    pub outcome: SwitchOutcome,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
