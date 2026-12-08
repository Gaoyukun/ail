use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use ail_proto::fam::session::{ChatBlock, ContextUsage, StopReason, ToolSpan, Usage};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::HarnessError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterKind {
    Script,
    Acp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessDef {
    pub kind: AdapterKind,
    pub name: String,
    pub spec: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigKnob {
    Mode,
    Model,
    Thinking,
}

impl ConfigKnob {
    pub const ORDER: [ConfigKnob; 3] = [ConfigKnob::Mode, ConfigKnob::Model, ConfigKnob::Thinking];

    pub fn name(self) -> &'static str {
        match self {
            Self::Mode => "mode",
            Self::Model => "model",
            Self::Thinking => "thinking",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionConfig {
    pub mode: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

impl SessionConfig {
    pub fn get(&self, knob: ConfigKnob) -> Option<&str> {
        match knob {
            ConfigKnob::Mode => self.mode.as_deref(),
            ConfigKnob::Model => self.model.as_deref(),
            ConfigKnob::Thinking => self.thinking.as_deref(),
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
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    pub knob: Option<ConfigKnob>,
    pub current: String,
    pub choices: Vec<ConfigChoice>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct McpLaunch {
    pub program: PathBuf,
    pub env: BTreeMap<String, String>,
}

impl fmt::Debug for McpLaunch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpLaunch")
            .field("program", &self.program)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSessionRequest {
    pub session_id: String,
    pub cwd: PathBuf,
    pub draft_dir: PathBuf,
    pub config: SessionConfig,
    pub resume: Option<String>,
    pub mcp: McpLaunch,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCapabilities {
    pub resume: bool,
    pub images: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputBlock {
    Text { text: String },
    Image { mime_type: String, data: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnInput {
    pub turn_id: String,
    pub human: bool,
    pub blocks: Vec<InputBlock>,
    pub script_input: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TurnEventKind {
    TextDelta {
        text: String,
    },
    ThoughtDelta {
        text: String,
    },
    ToolCallStarted {
        tool_call_id: String,
        title: String,
        raw: Value,
    },
    ToolCallUpdated {
        tool_call_id: String,
        raw: Value,
    },
    UsageUpdate {
        usage: Usage,
    },
    PermissionHandled {
        request: Value,
        option_id: Option<String>,
    },
    ElicitationRejected {
        request: Value,
    },
    ConfigOptionUpdated {
        options: Vec<ConfigOption>,
    },
    HistoryReplay {
        raw: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnEvent {
    pub at_ms: u64,
    pub event: TurnEventKind,
}

pub type TurnEvents = Box<dyn Fn(TurnEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnOutcome {
    pub stop_reason: StopReason,
    pub blocks: Vec<ChatBlock>,
    pub raw: String,
    pub usage: Option<Usage>,
    pub context: Option<ContextUsage>,
    pub tool_spans: Vec<ToolSpan>,
    pub report: Option<Value>,
    pub prompt_resumes: u32,
}

impl TurnOutcome {
    pub fn stopped(stop_reason: StopReason) -> TurnOutcome {
        TurnOutcome {
            stop_reason,
            blocks: Vec::new(),
            raw: String::new(),
            usage: None,
            context: None,
            tool_spans: Vec::new(),
            report: None,
            prompt_resumes: 0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseReport {
    pub killed_pids: Vec<u32>,
}

pub trait HarnessAdapter: Send + Sync {
    fn harness_id(&self) -> &str;

    fn interactive(&self) -> bool;

    fn open_session(
        &self,
        request: OpenSessionRequest,
    ) -> BoxFuture<'_, Result<Box<dyn HarnessSession>, HarnessError>>;
}

pub trait HarnessSession: Send + Sync {
    fn external_session_id(&self) -> &str;

    fn capabilities(&self) -> SessionCapabilities;

    fn boot_duration_ms(&self) -> u64;

    fn process_alive(&self) -> bool;

    fn process_tree_pids(&self) -> Vec<u32>;

    fn current_config(&self) -> Vec<ConfigOption>;

    fn set_config(
        &self,
        knob: ConfigKnob,
        value: String,
    ) -> BoxFuture<'_, Result<Vec<ConfigOption>, HarnessError>>;

    fn run_turn(
        &self,
        input: TurnInput,
        events: TurnEvents,
    ) -> BoxFuture<'_, Result<TurnOutcome, HarnessError>>;

    fn cancel_turn(&self) -> BoxFuture<'_, Result<(), HarnessError>>;

    fn close(&self) -> BoxFuture<'_, Result<CloseReport, HarnessError>>;
}
