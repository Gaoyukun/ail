use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::{
    CFG_FILE, CONFIG_SCHEMA, ConfigError, DUPLICATE_NAME, UNBOUND_HARNESS, UNKNOWN_CLIENT,
    UNKNOWN_HARNESS, UNKNOWN_PROJECT,
};
use crate::model::{Project, ProjectKind, SCRIPT_ENGINE, TERMINAL_PTY, TERMINAL_PTY_CAPACITY};
use crate::official::Official;
use crate::permission::Permission;

pub const DEFAULT_TIER: &str = "default";
pub const HARNESS_BINDINGS: &str = "harness_bindings";
pub const RESOURCE_CAPACITY: &str = "resource_capacity";
pub const PLUGIN_ENVELOPES: &str = "plugin_envelopes";
pub const HARNESS_RESOURCE_PREFIX: &str = "core:harness:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingScope {
    ProjectRole,
    Role,
    Tier,
}

impl BindingScope {
    pub fn name(self) -> &'static str {
        match self {
            Self::ProjectRole => "project_role",
            Self::Role => "role",
            Self::Tier => "tier",
        }
    }

    pub fn parse(name: &str) -> Option<BindingScope> {
        match name {
            "project_role" => Some(Self::ProjectRole),
            "role" => Some(Self::Role),
            "tier" => Some(Self::Tier),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessBinding {
    pub scope: BindingScope,
    pub key: String,
    pub harness: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub client_name: Option<String>,
}

impl HarnessBinding {
    pub fn label(&self) -> String {
        format!("{}:{}", self.scope.name(), self.key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapacityOverride {
    pub resource: String,
    pub client_name: String,
    pub capacity: i64,
}

impl CapacityOverride {
    pub fn label(&self) -> String {
        format!("{}@{}", self.resource, self.client_name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEnvelope {
    pub project: String,
    pub permissions: Vec<String>,
}

impl PluginEnvelope {
    pub fn label(&self) -> String {
        self.project.clone()
    }

    pub fn allows(&self, permission: Permission) -> bool {
        self.permissions.iter().any(|name| name == permission.name())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgRecords {
    pub bindings: Vec<HarnessBinding>,
    pub capacities: Vec<CapacityOverride>,
    pub envelopes: Vec<PluginEnvelope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Binding {
    pub harness: String,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub client_name: Option<String>,
}

impl Binding {
    fn of(binding: &HarnessBinding) -> Binding {
        Binding {
            harness: binding.harness.clone(),
            model: binding.model.clone(),
            thinking: binding.thinking.clone(),
            client_name: binding.client_name.clone(),
        }
    }

    pub fn script_engine() -> Binding {
        Binding {
            harness: SCRIPT_ENGINE.to_string(),
            model: None,
            thinking: None,
            client_name: None,
        }
    }
}

fn binding_key(binding: &HarnessBinding, field: &str) -> String {
    format!("{HARNESS_BINDINGS}[{}].{field}", binding.label())
}

fn capacity_key(row: &CapacityOverride, field: &str) -> String {
    format!("{RESOURCE_CAPACITY}[{}].{field}", row.label())
}

fn envelope_key(envelope: &PluginEnvelope, field: &str) -> String {
    format!("{PLUGIN_ENVELOPES}[{}].{field}", envelope.label())
}

fn cfg_error(key: String, code: &str, message: impl Into<String>) -> ConfigError {
    ConfigError::new(CFG_FILE, key, code, message)
}

pub(crate) fn known_harness(official: &Official, name: &str) -> bool {
    name == SCRIPT_ENGINE || official.harness(name).is_some()
}

pub fn builtin_capacity(official: &Official, cfg: &CfgRecords, resource: &str, client: &str) -> Option<u64> {
    let overridden = cfg
        .capacities
        .iter()
        .find(|row| row.resource == resource && row.client_name == client)
        .map(|row| row.capacity.unsigned_abs());
    if overridden.is_some() {
        return overridden;
    }
    if resource == TERMINAL_PTY {
        return Some(u64::from(TERMINAL_PTY_CAPACITY));
    }
    let harness = resource.strip_prefix(HARNESS_RESOURCE_PREFIX)?;
    if harness == SCRIPT_ENGINE {
        return Some(official.parallel());
    }
    official
        .harness(harness)
        .map(|def| def.capacity.unwrap_or(official.parallel()))
}

pub fn check_cfg(
    official: &Official,
    cfg: &CfgRecords,
    clients: &[String],
    projects: &[Project],
) -> Vec<ConfigError> {
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    for binding in &cfg.bindings {
        if !seen.insert((binding.scope, binding.key.as_str())) {
            errors.push(cfg_error(
                format!("{HARNESS_BINDINGS}[{}]", binding.label()),
                DUPLICATE_NAME,
                "the binding is listed more than once",
            ));
        }
        let key_ok = match binding.scope {
            BindingScope::ProjectRole => binding
                .key
                .split_once(':')
                .is_some_and(|(project, role)| !project.is_empty() && !role.is_empty()),
            BindingScope::Role | BindingScope::Tier => {
                !binding.key.is_empty() && !binding.key.contains(':')
            }
        };
        if !key_ok {
            errors.push(cfg_error(
                binding_key(binding, "key"),
                CONFIG_SCHEMA,
                match binding.scope {
                    BindingScope::ProjectRole => "a project_role key is <project>:<role>",
                    _ => "a role or tier key is non-empty and has no ':'",
                },
            ));
        }
        if !known_harness(official, &binding.harness) {
            errors.push(cfg_error(
                binding_key(binding, "harness"),
                UNKNOWN_HARNESS,
                format!("no Harness definition named {:?}", binding.harness),
            ));
        }
        if binding.harness == SCRIPT_ENGINE {
            for (field, value) in [("model", &binding.model), ("thinking", &binding.thinking)] {
                if value.is_some() {
                    errors.push(cfg_error(
                        binding_key(binding, field),
                        CONFIG_SCHEMA,
                        "script-engine takes no model or thinking",
                    ));
                }
            }
        }
        if let Some(client) = &binding.client_name
            && !clients.contains(client)
        {
            errors.push(cfg_error(
                binding_key(binding, "client_name"),
                UNKNOWN_CLIENT,
                format!("no client named {client:?} has joined"),
            ));
        }
    }
    let mut seen = BTreeSet::new();
    for row in &cfg.capacities {
        if !seen.insert((row.resource.as_str(), row.client_name.as_str())) {
            errors.push(cfg_error(
                format!("{RESOURCE_CAPACITY}[{}]", row.label()),
                DUPLICATE_NAME,
                "the override is listed more than once",
            ));
        }
        if let Some(harness) = row.resource.strip_prefix(HARNESS_RESOURCE_PREFIX) {
            if !known_harness(official, harness) {
                errors.push(cfg_error(
                    capacity_key(row, "resource"),
                    UNKNOWN_HARNESS,
                    format!("no Harness definition named {harness:?}"),
                ));
            }
        } else if row.resource != TERMINAL_PTY {
            let plugin_ok = row
                .resource
                .strip_prefix("plugin:")
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(plugin, name)| {
                    !plugin.is_empty() && !name.is_empty() && !name.contains(':')
                });
            if !plugin_ok {
                errors.push(cfg_error(
                    capacity_key(row, "resource"),
                    CONFIG_SCHEMA,
                    "a resource is core:harness:<harness>, core:terminal-pty or plugin:<plugin>:<resource>",
                ));
            }
        }
        if !clients.contains(&row.client_name) {
            errors.push(cfg_error(
                capacity_key(row, "client_name"),
                UNKNOWN_CLIENT,
                format!("no client named {:?} has joined", row.client_name),
            ));
        }
        if row.capacity < 0 {
            errors.push(cfg_error(
                capacity_key(row, "capacity"),
                CONFIG_SCHEMA,
                format!("must be 0 or more, not {}", row.capacity),
            ));
        }
    }
    let mut seen = BTreeSet::new();
    for envelope in &cfg.envelopes {
        if !seen.insert(envelope.project.as_str()) {
            errors.push(cfg_error(
                format!("{PLUGIN_ENVELOPES}[{}]", envelope.label()),
                DUPLICATE_NAME,
                "the envelope is listed more than once",
            ));
        }
        match projects.iter().find(|p| p.name == envelope.project) {
            None => errors.push(cfg_error(
                envelope_key(envelope, "project"),
                UNKNOWN_PROJECT,
                format!("no project named {:?} is registered", envelope.project),
            )),
            Some(project) if project.kind != ProjectKind::Plugin => errors.push(cfg_error(
                envelope_key(envelope, "project"),
                CONFIG_SCHEMA,
                format!(
                    "{} is a {} project; only plugin projects take an envelope",
                    project.name,
                    project.kind.name()
                ),
            )),
            Some(_) => {}
        }
        for (i, name) in envelope.permissions.iter().enumerate() {
            if Permission::parse(name).is_none() {
                errors.push(cfg_error(
                    envelope_key(envelope, &format!("permissions[{i}]")),
                    CONFIG_SCHEMA,
                    format!("{name:?} is not a permission"),
                ));
            }
        }
    }
    errors
}

fn find<'a>(bindings: &'a [HarnessBinding], scope: BindingScope, key: &str) -> Option<&'a HarnessBinding> {
    bindings.iter().find(|b| b.scope == scope && b.key == key)
}

pub(crate) fn bound_somewhere(bindings: &[HarnessBinding], role: &str, tier: Option<&str>) -> bool {
    find(bindings, BindingScope::Role, role).is_some()
        || tier.is_some_and(|tier| find(bindings, BindingScope::Tier, tier).is_some())
        || find(bindings, BindingScope::Tier, DEFAULT_TIER).is_some()
}

pub fn resolve_binding(
    bindings: &[HarnessBinding],
    project: &str,
    role: &str,
    tier: Option<&str>,
) -> Result<Binding, ConfigError> {
    let exact = format!("{project}:{role}");
    let found = find(bindings, BindingScope::ProjectRole, &exact)
        .or_else(|| find(bindings, BindingScope::Role, role))
        .or_else(|| tier.and_then(|tier| find(bindings, BindingScope::Tier, tier)))
        .or_else(|| find(bindings, BindingScope::Tier, DEFAULT_TIER));
    if let Some(binding) = found {
        return Ok(Binding::of(binding));
    }
    let tiers = match tier {
        Some(tier) => format!("tier {tier}, tier {DEFAULT_TIER}"),
        None => format!("tier {DEFAULT_TIER}"),
    };
    Err(cfg_error(
        role.to_string(),
        UNBOUND_HARNESS,
        format!("no binding for role {role} in project {project}: none of project_role {exact}, role {role}, {tiers}"),
    ))
}
