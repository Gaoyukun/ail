use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::adapter::{AdapterKind, ConfigKnob, HarnessDef};
use crate::error::HarnessError;

pub const SESSION_CWD: &str = "{{SESSION_CWD}}";
pub const ALLOW_READ_TOOL_ENV: &str = "AIL_ALLOW_READ_TOOL";
pub const ALLOW_READ_DIR_ENV: &str = "AIL_ALLOW_READ_DIR";
pub const ALLOW_MCP_SERVER_ENV: &str = "AIL_ALLOW_MCP_SERVER";
pub const ALLOW_TOOLS_ENV: &str = "AIL_ALLOW_TOOLS";
pub const MCP_ENDPOINT_ENV: &str = "AIL_MCP_ENDPOINT";
pub const SESSION_AUTH_ENV: &str = "AIL_SESSION_AUTH";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeMethod {
    #[default]
    ResumeSession,
    LoadSession,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageCostMode {
    CumulativeSessionUsd,
    #[default]
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptErrorResume {
    pub code: i64,
    pub error_data: Map<String, Value>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepStep {
    pub step: String,
    pub note: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

fn reject_preference() -> Vec<String> {
    vec!["reject_once".to_string(), "reject".to_string()]
}

fn reasoning_exposed() -> bool {
    true
}

fn cancel_grace() -> u64 {
    15_000
}

fn zombie_report_grace() -> u64 {
    30_000
}

fn turn_idle_timeout() -> u64 {
    600_000
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpHarnessDef {
    #[serde(default)]
    pub name: Option<String>,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub env_json: BTreeMap<String, Value>,
    #[serde(default)]
    pub config_ids: BTreeMap<ConfigKnob, String>,
    #[serde(default)]
    pub session_new_meta: Option<Map<String, Value>>,
    #[serde(default = "reject_preference")]
    pub reject_option_id_preference: Vec<String>,
    #[serde(default)]
    pub reject_permission_may_cancel_turn: bool,
    #[serde(default)]
    pub user_question_tool_names: Vec<String>,
    #[serde(default)]
    pub resume_method: ResumeMethod,
    #[serde(default)]
    pub usage_cost_mode: UsageCostMode,
    #[serde(default = "reasoning_exposed")]
    pub reasoning_tokens_exposed: bool,
    #[serde(default = "cancel_grace")]
    pub cancel_grace_ms: u64,
    #[serde(default = "zombie_report_grace")]
    pub zombie_report_grace_ms: u64,
    #[serde(default = "turn_idle_timeout")]
    pub turn_idle_timeout_ms: u64,
    #[serde(default)]
    pub capacity: Option<u64>,
    #[serde(default)]
    pub default_mode: Option<String>,
    #[serde(default)]
    pub session_files: Vec<SessionFile>,
    #[serde(default)]
    pub git_init_cwd: bool,
    #[serde(default)]
    pub media_read_tool: Option<String>,
    #[serde(default)]
    pub prompt_error_resume: Option<PromptErrorResume>,
    #[serde(default)]
    pub prep: Vec<PrepStep>,
}

impl AcpHarnessDef {
    pub fn parse(def: &HarnessDef) -> Result<AcpHarnessDef, HarnessError> {
        if def.kind != AdapterKind::Acp {
            return Err(HarnessError::BootFailed {
                reason: format!(
                    "harness {} is a {:?} definition, not an acp one",
                    def.name, def.kind
                ),
            });
        }
        serde_json::from_value(Value::Object(def.spec.clone())).map_err(|e| {
            HarnessError::BootFailed {
                reason: format!("harness {} has an invalid acp definition: {e}", def.name),
            }
        })
    }
}
