use std::collections::{BTreeMap, BTreeSet};

use crate::closure::{self, Closed, Scope};
use crate::error::{CONFIG_MISSING, ConfigError, UNKNOWN_TEMPLATE};
use crate::model::{GoalTemplate, HarnessDef, OFFICIAL, Role, TemplateRef, WorkflowTemplate};
use crate::parse::{self, valid_name};
use crate::yaml::Report;

include!(concat!(env!("OUT_DIR"), "/official_files.rs"));

const PLUGIN_FILE: &str = "plugin.yaml";
const META_FILE: &str = "official.yaml";
const HARNESS_DIR: &str = "harnesses/";

#[derive(Debug, Clone)]
pub struct Official {
    files: BTreeMap<String, Vec<u8>>,
    parallel: u64,
    intents: BTreeMap<String, TemplateRef>,
    closed: Closed,
    harnesses: BTreeMap<String, HarnessDef>,
    idle_close_minutes: u64,
    quota_rules: Vec<String>,
    policy_refusal_rules: Vec<String>,
}

pub(crate) fn error_file(relative: &str) -> String {
    format!("{OFFICIAL}/{relative}")
}

impl Official {
    pub fn embedded() -> Result<Official, Vec<ConfigError>> {
        Official::from_files(
            OFFICIAL_FILES
                .iter()
                .map(|(path, bytes)| ((*path).to_string(), bytes.to_vec()))
                .collect(),
        )
    }

    pub fn from_files(files: BTreeMap<String, Vec<u8>>) -> Result<Official, Vec<ConfigError>> {
        let mut errors = Vec::new();
        let required = |name: &str, errors: &mut Vec<ConfigError>| {
            let bytes = files.get(name);
            if bytes.is_none() {
                errors.push(ConfigError::new(error_file(name), "", CONFIG_MISSING, "the embedded official preset lacks this file"));
            }
            bytes
        };
        let meta = required(META_FILE, &mut errors).and_then(|bytes| {
            parse::parse_official_meta(
                &mut Report {
                    file: error_file(META_FILE),
                    errors: &mut errors,
                },
                bytes,
            )
        });
        let raw = required(PLUGIN_FILE, &mut errors).and_then(|bytes| {
            parse::parse_plugin(
                &mut Report {
                    file: error_file(PLUGIN_FILE),
                    errors: &mut errors,
                },
                OFFICIAL,
                bytes,
            )
        });
        let mut harnesses = BTreeMap::new();
        for (path, bytes) in &files {
            let Some(file) = path.strip_prefix(HARNESS_DIR) else {
                continue;
            };
            let mut report = Report {
                file: error_file(path),
                errors: &mut errors,
            };
            let Some(name) = file.strip_suffix(".yaml").filter(|name| valid_name(name)) else {
                report.schema("", "a Harness definition is harnesses/<name>.yaml");
                continue;
            };
            if let Some(def) = parse::parse_harness(&mut report, name, bytes) {
                harnesses.insert(name.to_string(), def);
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let (Some(meta), Some(raw)) = (meta, raw) else {
            return Err(errors);
        };
        let plugins = BTreeSet::new();
        let closed = closure::close(
            &mut Report {
                file: error_file(PLUGIN_FILE),
                errors: &mut errors,
            },
            &raw,
            &files,
            &Scope {
                official: None,
                plugins: &plugins,
            },
        );
        let mut intents = BTreeMap::new();
        if let Some(closed) = &closed {
            for (name, target, key) in &meta.intents {
                let template = target
                    .strip_prefix("official/")
                    .unwrap_or(target)
                    .to_string();
                if closed.workflows.contains_key(&template) {
                    intents.insert(name.clone(), TemplateRef::new(OFFICIAL, template));
                } else {
                    errors.push(ConfigError::new(
                        error_file(META_FILE),
                        key.clone(),
                        UNKNOWN_TEMPLATE,
                        format!("official has no workflow template {target:?}"),
                    ));
                }
            }
        }
        match closed {
            Some(closed) if errors.is_empty() => Ok(Official {
                files,
                parallel: meta.parallel,
                intents,
                closed,
                harnesses,
                idle_close_minutes: meta.idle_close_minutes,
                quota_rules: meta.quota_rules,
                policy_refusal_rules: meta.policy_refusal_rules,
            }),
            _ => Err(errors),
        }
    }

    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    pub fn parallel(&self) -> u64 {
        self.parallel
    }

    pub fn intents(&self) -> &BTreeMap<String, TemplateRef> {
        &self.intents
    }

    pub fn harness(&self, name: &str) -> Option<&HarnessDef> {
        self.harnesses.get(name)
    }

    pub fn harnesses(&self) -> impl Iterator<Item = &HarnessDef> {
        self.harnesses.values()
    }

    pub fn idle_close_minutes(&self) -> u64 {
        self.idle_close_minutes
    }

    pub fn quota_rules(&self) -> &[String] {
        &self.quota_rules
    }

    pub fn policy_refusal_rules(&self) -> &[String] {
        &self.policy_refusal_rules
    }

    pub fn roles(&self) -> impl Iterator<Item = &Role> {
        self.closed.roles.values()
    }

    pub fn workflows(&self) -> impl Iterator<Item = &WorkflowTemplate> {
        self.closed.workflows.values()
    }

    pub fn goals(&self) -> impl Iterator<Item = &GoalTemplate> {
        self.closed.goals.values()
    }

    pub(crate) fn closed(&self) -> &Closed {
        &self.closed
    }
}
