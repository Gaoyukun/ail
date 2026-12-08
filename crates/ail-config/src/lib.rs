mod catalog;
mod cfg;
mod closure;
mod error;
mod model;
mod official;
mod parse;
mod permission;
mod schema;
mod yaml;

pub use catalog::{
    Catalog, ConfigSnapshot, ContextInjection, MAIN_FILE, MAIN_HOSTS_FILE, PLUGIN_FILE, is_config_path,
};
pub use cfg::{
    Binding, BindingScope, CapacityOverride, CfgRecords, DEFAULT_TIER, HARNESS_BINDINGS,
    HARNESS_RESOURCE_PREFIX, HarnessBinding, PLUGIN_ENVELOPES, PluginEnvelope, RESOURCE_CAPACITY,
    builtin_capacity, check_cfg, resolve_binding,
};
pub use error::{
    CFG_FILE, CONFIG_INVALID, CONFIG_MISSING, CONFIG_PARSE, CONFIG_SCHEMA, ConfigError, DUPLICATE_NAME,
    INVALID_GOAL_TEMPLATE, INVALID_TEMPLATE, MAIN_LOCK_VIOLATION, META_DEPTH, PERMISSION_FORBIDDEN,
    PLUGIN_CROSS_REFERENCE, PLUGIN_ENV_COUPLING_FORBIDDEN, PROJECT_BUSY, UNBOUND_HARNESS,
    UNKNOWN_CLIENT, UNKNOWN_HARNESS, UNKNOWN_PROJECT, UNKNOWN_ROLE, UNKNOWN_TEMPLATE,
};
pub use model::{
    ChainNode, ClosingMode, DEFAULT_BRANCH, Executor, GoalNode, GoalTemplate, Graph, HarnessDef,
    OFFICIAL, PrepStep, Project, ProjectKind, PromptErrorResume, Resource, ResumeMethod, Role,
    RoleClass, SCRIPT_ENGINE, ScriptMode, SessionFile, Shortcut, TERMINAL_PTY, TERMINAL_PTY_CAPACITY, TemplateRef, UiDecl,
    UsageCostMode, WorkflowTemplate,
};
pub use official::Official;
pub use parse::valid_name;
pub use permission::{Column, Permission};
