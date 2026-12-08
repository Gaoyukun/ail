use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{PROTO_DECODE_ERROR, ProtoError};
use crate::fam::tool::{MachineDir, ResourceRule};
use crate::registry::{DOWN, MsgType, ONE, REQ, RES, UP, ty};

pub(crate) static TYPES: [MsgType; 10] = [
    ty("session", "open", DOWN, REQ).reply("opened").effect(),
    ty("session", "opened", UP, RES),
    ty("session", "turn", DOWN, REQ)
        .reply("turn_end")
        .effect()
        .long(),
    ty("session", "delta", UP, ONE),
    ty("session", "turn_end", UP, RES),
    ty("session", "cancel", DOWN, REQ).reply("ok").effect(),
    ty("session", "configure", DOWN, REQ).reply("ok").effect(),
    ty("session", "close", DOWN, REQ).reply("closed").effect(),
    ty("session", "closed", UP, RES),
    ty("session", "exited", UP, ONE),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatBlockKind {
    UserMessage,
    AssistantMessage,
    ContextInjection,
    EventEnvelope,
    SystemInfo,
}

impl ChatBlockKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::UserMessage => "user_message",
            Self::AssistantMessage => "assistant_message",
            Self::ContextInjection => "context_injection",
            Self::EventEnvelope => "event_envelope",
            Self::SystemInfo => "system_info",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatBlock {
    pub kind: ChatBlockKind,
    pub summary: String,
    pub content: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cost_microusd: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextUsage {
    pub used: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    PermissionRejected,
}

impl StopReason {
    pub fn name(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::PermissionRejected => "permission_rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanOutcome {
    Ok,
    Error,
    Cancelled,
    Timeout,
}

impl SpanOutcome {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSpan {
    pub call_id: String,
    pub name: String,
    pub start_ms: u64,
    pub duration_ms: u64,
    pub outcome: SpanOutcome,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSettings {
    pub mode: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginFiles {
    pub plugin: String,
    pub snapshot: String,
    pub files: BTreeMap<String, String>,
}

impl PluginFiles {
    pub fn new(plugin: String, snapshot: String, files: &BTreeMap<String, Vec<u8>>) -> PluginFiles {
        PluginFiles {
            plugin,
            snapshot,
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
                        ProtoError::new(
                            PROTO_DECODE_ERROR,
                            format!("plugin file {path} is not base64: {e}"),
                        )
                        .at("session", "open")
                    })
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub effect_id: String,
    pub session_id: String,
    pub harness: Value,
    pub settings: SessionSettings,
    pub project: Option<String>,
    pub cwd: Option<String>,
    pub permissions: Vec<String>,
    pub machines: Vec<MachineDir>,
    pub resume: Option<String>,
    pub plugin: Option<PluginFiles>,
    pub resources: Vec<ResourceRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigCategory {
    Mode,
    Model,
    ThoughtLevel,
}

impl ConfigCategory {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mode => "mode",
            Self::Model => "model",
            Self::ThoughtLevel => "thought_level",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigChoice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigEntry {
    pub id: String,
    pub name: String,
    pub category: ConfigCategory,
    pub current: String,
    pub options: Vec<ConfigChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opened {
    pub external_session_id: String,
    pub cwd: String,
    pub interactive: bool,
    pub resume: bool,
    pub images: bool,
    pub boot_duration_ms: u64,
    pub settings: SessionSettings,
    pub configs: Vec<ConfigEntry>,
    pub process_alive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configure {
    pub effect_id: String,
    pub session_id: String,
    pub config_id: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configured {
    pub configs: Vec<ConfigEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputBlock {
    pub kind: ChatBlockKind,
    pub origin_kind: String,
    pub summary: String,
    pub content: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InjectFile {
    pub path: String,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InjectItem {
    pub name: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inject {
    pub files: Vec<InjectFile>,
    pub items: Vec<InjectItem>,
    pub file_limit: u64,
    pub total_limit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub effect_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub blocks: Vec<InputBlock>,
    pub script_input: Option<Value>,
    pub inject: Option<Inject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnEnd {
    pub stop_reason: StopReason,
    pub blocks: Vec<ChatBlock>,
    pub raw: String,
    pub usage: Option<Usage>,
    pub context: Option<ContextUsage>,
    pub tool_spans: Vec<ToolSpan>,
    pub report: Option<Value>,
    pub prompt_resumes: u32,
    pub duration_ms: u64,
    pub ttft_ms: Option<u64>,
    pub process_alive: bool,
    pub injection: Option<ChatBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnFailure {
    pub reason: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub output_tail: String,
    pub duration_ms: u64,
    pub process_alive: bool,
    pub injection: Option<ChatBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaKind {
    Text,
    Thought,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delta {
    pub session_id: String,
    pub turn_id: String,
    pub kind: DeltaKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cancel {
    pub effect_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Close {
    pub effect_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Closed {
    pub killed_pids: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exited {
    pub session_id: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub output_tail: String,
    pub surviving_pids: Vec<u32>,
}
