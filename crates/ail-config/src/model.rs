use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;
use serde_json::Value;

use crate::permission::{Column, Permission};

pub const OFFICIAL: &str = "official";
pub const SCRIPT_ENGINE: &str = "script-engine";
pub const TERMINAL_PTY: &str = "core:terminal-pty";
pub const TERMINAL_PTY_CAPACITY: u32 = 16;
pub const DEFAULT_BRANCH: &str = "main";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct TemplateRef {
    pub owner: String,
    pub name: String,
}

impl TemplateRef {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> TemplateRef {
        TemplateRef {
            owner: owner.into(),
            name: name.into(),
        }
    }

    pub fn parse(text: &str) -> Option<TemplateRef> {
        let (owner, name) = text.split_once('/')?;
        (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
            .then(|| TemplateRef::new(owner, name))
    }
}

impl fmt::Display for TemplateRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Main,
    Repo,
    Plugin,
}

impl ProjectKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Repo => "repo",
            Self::Plugin => "plugin",
        }
    }

    pub fn parse(name: &str) -> Option<ProjectKind> {
        match name {
            "main" => Some(Self::Main),
            "repo" => Some(Self::Repo),
            "plugin" => Some(Self::Plugin),
            _ => None,
        }
    }

    pub fn main_locked(self) -> bool {
        matches!(self, Self::Main | Self::Plugin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Project {
    pub name: String,
    pub kind: ProjectKind,
    pub client: String,
    pub remote: Option<String>,
    pub branch: String,
    pub meta: Option<String>,
    pub archived: bool,
    pub intents: BTreeMap<String, TemplateRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shortcut {
    pub name: String,
    pub project: String,
    pub argv: Vec<String>,
    pub timeout_s: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptMode {
    ExitCode,
    ReportFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "executor", rename_all = "snake_case")]
pub enum Executor {
    Llm { prompt: String, tier: Option<String> },
    Script { mode: ScriptMode, argv: Vec<String>, timeout_s: u64 },
    Http { url: String, timeout_s: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Role {
    pub owner: String,
    pub name: String,
    pub permissions: Vec<Permission>,
    pub executor: Executor,
}

impl Role {
    pub fn reference(&self) -> TemplateRef {
        TemplateRef::new(&self.owner, &self.name)
    }

    pub fn is_llm(&self) -> bool {
        matches!(self.executor, Executor::Llm { .. })
    }

    pub fn tier(&self) -> Option<&str> {
        match &self.executor {
            Executor::Llm { tier, .. } => tier.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleClass {
    Worker,
    ModuleOwner,
    Architect,
}

impl RoleClass {
    pub fn parse(name: &str) -> Option<RoleClass> {
        match name {
            "worker" => Some(Self::Worker),
            "module_owner" => Some(Self::ModuleOwner),
            "architect" => Some(Self::Architect),
            _ => None,
        }
    }

    pub fn column(self) -> Column {
        match self {
            Self::Worker => Column::Worker,
            Self::ModuleOwner => Column::ModuleOwner,
            Self::Architect => Column::Architect,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Graph {
    Explore,
    Execute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosingMode {
    GitArchive,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChainNode {
    pub node: String,
    pub role: TemplateRef,
    pub rollback_to: Option<String>,
    pub max_rounds: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkflowTemplate {
    pub owner: String,
    pub name: String,
    pub role_class: RoleClass,
    pub graph: Graph,
    pub closing_mode: ClosingMode,
    pub budget_exempt: bool,
    pub chain: Vec<ChainNode>,
}

impl WorkflowTemplate {
    pub fn reference(&self) -> TemplateRef {
        TemplateRef::new(&self.owner, &self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalNode {
    pub id: String,
    pub workflow: TemplateRef,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GoalTemplate {
    pub owner: String,
    pub name: String,
    pub input_schema: Value,
    pub nodes: Vec<GoalNode>,
}

impl GoalTemplate {
    pub fn reference(&self) -> TemplateRef {
        TemplateRef::new(&self.owner, &self.name)
    }

    pub fn check_input(&self, input: &Value) -> Result<(), String> {
        crate::schema::validate(&self.input_schema, input, "")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resource {
    pub owner: String,
    pub name: String,
    pub matches: Vec<String>,
    pub capacity: u64,
}

impl Resource {
    pub fn key(&self) -> String {
        format!("plugin:{}:{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UiDecl {
    pub plugin: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeMethod {
    ResumeSession,
    LoadSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageCostMode {
    CumulativeSessionUsd,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrepStep {
    pub step: String,
    pub note: String,
    pub params: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PromptErrorResume {
    pub code: i64,
    pub error_data: serde_json::Map<String, Value>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HarnessDef {
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub env_json: BTreeMap<String, Value>,
    pub config_ids: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_new_meta: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reject_option_id_preference: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reject_permission_may_cancel_turn: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_question_tool_names: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_method: Option<ResumeMethod>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_cost_mode: Option<UsageCostMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens_exposed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancel_grace_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity: Option<u64>,
    pub session_files: Vec<SessionFile>,
    pub git_init_cwd: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_read_tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_error_resume: Option<PromptErrorResume>,
    pub prep: Vec<PrepStep>,
}
