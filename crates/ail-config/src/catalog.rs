use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::cfg::{self, Binding, CfgRecords, HARNESS_RESOURCE_PREFIX};
use crate::closure::{self, Closed, Scope};
use crate::error::{
    CFG_FILE, CONFIG_MISSING, CONFIG_PARSE, CONFIG_SCHEMA, ConfigError, MAIN_LOCK_VIOLATION, META_DEPTH,
    UNBOUND_HARNESS, UNKNOWN_CLIENT, UNKNOWN_PROJECT, UNKNOWN_ROLE, UNKNOWN_TEMPLATE,
};
use crate::model::{
    DEFAULT_BRANCH, Executor, GoalTemplate, HarnessDef, OFFICIAL, Project, ProjectKind, Resource,
    Role, SCRIPT_ENGINE, Shortcut, TERMINAL_PTY, TemplateRef, UiDecl,
    WorkflowTemplate,
};
use crate::official::Official;
use crate::parse::{self, RawMain, RawPlugin};
use crate::yaml::{Report, join};

pub const MAIN_FILE: &str = ".ail/main.yaml";
pub const MAIN_HOSTS_FILE: &str = ".ail/hosts.md";
pub const PLUGIN_FILE: &str = ".ail/plugin.yaml";
const PLUGIN_DIRS: [&str; 2] = [".ail/prompts/", ".ail/scripts/"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSnapshot {
    pub main_project: String,
    pub main_client: String,
    pub commits: BTreeMap<String, String>,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl ConfigSnapshot {
    pub fn main_file(&self) -> String {
        format!("{}/{MAIN_FILE}", self.main_project)
    }
}

pub fn is_config_path(path: &str) -> bool {
    let Some((_, rest)) = path.split_once('/') else {
        return false;
    };
    rest == MAIN_FILE || rest == MAIN_HOSTS_FILE || is_plugin_path(rest)
}

fn is_plugin_path(rest: &str) -> bool {
    rest == PLUGIN_FILE
        || PLUGIN_DIRS
            .iter()
            .any(|dir| rest.strip_prefix(dir).is_some_and(parse::clean_relative))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextInjection {
    pub official: &'static [&'static str],
    pub main: &'static [&'static str],
    pub project: &'static [&'static str],
    pub file_limit: u64,
    pub total_limit: u64,
}

const CONTEXT_INJECTION: ContextInjection = ContextInjection {
    official: &["docs/glossary.md"],
    main: &[MAIN_HOSTS_FILE],
    project: &[
        ".ail/spec/glossary.md",
        "REVIEW.md",
        ".ail/spec/review.md",
        "HOSTS.md",
        ".ail/spec/hosts.md",
        "README.md",
        ".ail/spec/index.md",
    ],
    file_limit: 16 * 1024,
    total_limit: 48 * 1024,
};

#[derive(Debug, Clone)]
pub struct Catalog {
    official: Official,
    main_project: String,
    main_client: String,
    commits: BTreeMap<String, String>,
    files: BTreeMap<String, Vec<u8>>,
    projects: Vec<Project>,
    intents: BTreeMap<String, TemplateRef>,
    shortcuts: Vec<Shortcut>,
    plugins: BTreeMap<String, Closed>,
    cfg: CfgRecords,
}

fn plugin_files(files: &BTreeMap<String, Vec<u8>>, plugin: &str) -> BTreeMap<String, Vec<u8>> {
    let prefix = format!("{plugin}/.ail/");
    files
        .iter()
        .filter_map(|(path, bytes)| {
            path.strip_prefix(&prefix)
                .map(|rest| (rest.to_string(), bytes.clone()))
        })
        .collect()
}

struct Stage1 {
    main: RawMain,
    plugins: Vec<RawPlugin>,
}

fn stage1(snapshot: &ConfigSnapshot, errors: &mut Vec<ConfigError>) -> Option<Stage1> {
    let main_file = snapshot.main_file();
    let Some(bytes) = snapshot.files.get(&main_file) else {
        errors.push(ConfigError::new(
            &main_file,
            "",
            CONFIG_MISSING,
            "the main repository has no committed .ail/main.yaml",
        ));
        return None;
    };
    let main = parse::parse_main(
        &mut Report {
            file: main_file.clone(),
            errors,
        },
        bytes,
    )?;
    let mut plugins = Vec::new();
    let mut plugin_names = BTreeSet::new();
    for project in main.projects.iter().filter(|p| p.kind == ProjectKind::Plugin) {
        plugin_names.insert(project.name.clone());
        let file = format!("{}/{PLUGIN_FILE}", project.name);
        let mut report = Report {
            file: file.clone(),
            errors,
        };
        match snapshot.files.get(&file) {
            None => report.err("", CONFIG_MISSING, format!("plugin {} has no committed {PLUGIN_FILE}", project.name)),
            Some(bytes) => {
                if let Some(plugin) = parse::parse_plugin(&mut report, &project.name, bytes) {
                    plugins.push(plugin);
                }
            }
        }
    }
    let main_hosts = format!("{}/{MAIN_HOSTS_FILE}", snapshot.main_project);
    for path in snapshot.files.keys() {
        let expected = *path == main_file
            || *path == main_hosts
            || path
                .split_once('/')
                .is_some_and(|(owner, rest)| plugin_names.contains(owner) && is_plugin_path(rest));
        if !expected {
            errors.push(ConfigError::new(
                path,
                "",
                CONFIG_SCHEMA,
                "only the main repository's .ail/main.yaml and optional .ail/hosts.md, and each plugin's .ail/plugin.yaml, prompts/ and scripts/ are configuration",
            ));
        }
    }
    if let Some(bytes) = snapshot.files.get(&main_hosts)
        && let Err(e) = std::str::from_utf8(bytes)
    {
        errors.push(ConfigError::new(&main_hosts, "", CONFIG_PARSE, format!("not UTF-8: {e}")));
    }
    errors.is_empty().then_some(Stage1 { main, plugins })
}

fn resolve_workflow_ref(
    text: &str,
    official: &Official,
    plugins: &BTreeMap<String, Closed>,
) -> Option<TemplateRef> {
    let target = TemplateRef::parse(text)?;
    let exists = if target.owner == OFFICIAL {
        official.closed().workflows.contains_key(&target.name)
    } else {
        plugins
            .get(&target.owner)
            .is_some_and(|p| p.workflows.contains_key(&target.name))
    };
    exists.then_some(target)
}

impl Catalog {
    pub fn build(
        official: &Official,
        snapshot: ConfigSnapshot,
        cfg: CfgRecords,
        clients: &[String],
    ) -> Result<Catalog, Vec<ConfigError>> {
        let mut errors = Vec::new();
        let Some(Stage1 { main, plugins: raws }) = stage1(&snapshot, &mut errors) else {
            return Err(errors);
        };
        let main_file = snapshot.main_file();
        let plugin_names: BTreeSet<String> = raws.iter().map(|p| p.owner.clone()).collect();
        let mut plugins = BTreeMap::new();
        for raw in &raws {
            let files = plugin_files(&snapshot.files, &raw.owner);
            let closed = closure::close(
                &mut Report {
                    file: raw.file.clone(),
                    errors: &mut errors,
                },
                raw,
                &files,
                &Scope {
                    official: Some(official.closed()),
                    plugins: &plugin_names,
                },
            );
            if let Some(closed) = closed {
                plugins.insert(raw.owner.clone(), closed);
            }
        }
        let mut report = Report {
            file: main_file.clone(),
            errors: &mut errors,
        };
        let names: BTreeMap<&str, &parse::RawProject> =
            main.projects.iter().map(|p| (p.name.as_str(), p)).collect();
        let mut projects = Vec::new();
        for raw in &main.projects {
            if raw.kind == ProjectKind::Main && raw.name != snapshot.main_project {
                report.schema(
                    &join(&raw.path, "name"),
                    format!("the main repository is registered as {}", snapshot.main_project),
                );
            }
            let client = match (raw.kind, &raw.client) {
                (ProjectKind::Repo, Some(client)) => {
                    if !clients.contains(client) {
                        report.err(&join(&raw.path, "client"), UNKNOWN_CLIENT, format!("no client named {client:?} has joined"));
                    }
                    client.clone()
                }
                (_, Some(client)) if *client != snapshot.main_client => {
                    report.err(
                        &join(&raw.path, "client"),
                        MAIN_LOCK_VIOLATION,
                        format!(
                            "a {} project stays on the main repo client {}",
                            raw.kind.name(),
                            snapshot.main_client
                        ),
                    );
                    client.clone()
                }
                _ => snapshot.main_client.clone(),
            };
            if let Some(meta) = &raw.meta {
                let key = join(&raw.path, "meta");
                match names.get(meta.as_str()) {
                    None => report.err(&key, UNKNOWN_PROJECT, format!("no project named {meta:?}")),
                    Some(target) if target.name == raw.name || target.meta.is_some() => report.err(
                        &key,
                        META_DEPTH,
                        format!("{meta} is itself related to a meta project; meta goes one level only"),
                    ),
                    Some(_) => {}
                }
            }
            let mut intents = BTreeMap::new();
            for (name, target, key) in &raw.intents {
                match resolve_workflow_ref(target, official, &plugins) {
                    Some(target) => {
                        intents.insert(name.clone(), target);
                    }
                    None => report.err(key, UNKNOWN_TEMPLATE, format!("no workflow template {target:?}")),
                }
            }
            projects.push(Project {
                name: raw.name.clone(),
                kind: raw.kind,
                client,
                remote: raw.remote.clone(),
                branch: raw
                    .branch
                    .clone()
                    .unwrap_or_else(|| DEFAULT_BRANCH.to_string()),
                meta: raw.meta.clone(),
                archived: raw.archived,
                intents,
            });
        }
        let mut intents = BTreeMap::new();
        for (name, target, key) in &main.intents {
            match resolve_workflow_ref(target, official, &plugins) {
                Some(target) => {
                    intents.insert(name.clone(), target);
                }
                None => report.err(key, UNKNOWN_TEMPLATE, format!("no workflow template {target:?}")),
            }
        }
        let mut shortcuts = Vec::new();
        for (shortcut, path) in &main.shortcuts {
            if !names.contains_key(shortcut.project.as_str()) {
                report.err(
                    &join(path, "project"),
                    UNKNOWN_PROJECT,
                    format!("no project named {:?}", shortcut.project),
                );
            }
            shortcuts.push(shortcut.clone());
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let cfg_errors = cfg::check_cfg(official, &cfg, clients, &projects);
        if !cfg_errors.is_empty() {
            return Err(cfg_errors);
        }
        for (owner, closed) in plugins.iter_mut() {
            let Some(envelope) = cfg.envelopes.iter().find(|e| e.project == *owner) else {
                continue;
            };
            for role in closed.roles.values_mut() {
                role.permissions.retain(|permission| envelope.allows(*permission));
            }
        }
        let catalog = Catalog {
            official: official.clone(),
            main_project: snapshot.main_project,
            main_client: snapshot.main_client,
            commits: snapshot.commits,
            files: snapshot.files,
            projects,
            intents,
            shortcuts,
            plugins,
            cfg,
        };
        let unbound: Vec<ConfigError> = catalog
            .roles()
            .filter(|role| role.is_llm())
            .filter(|role| {
                !cfg::bound_somewhere(&catalog.cfg.bindings, &role.reference().to_string(), role.tier())
            })
            .map(|role| {
                ConfigError::new(
                    CFG_FILE,
                    role.reference().to_string(),
                    UNBOUND_HARNESS,
                    format!(
                        "role {} has no binding: add a role, tier{} or tier:default binding",
                        role.reference(),
                        role.tier().map_or(String::new(), |tier| format!(" {tier}"))
                    ),
                )
            })
            .collect();
        if unbound.is_empty() {
            Ok(catalog)
        } else {
            Err(unbound)
        }
    }

    pub fn context_injection() -> &'static ContextInjection {
        &CONTEXT_INJECTION
    }

    pub fn official(&self) -> &Official {
        &self.official
    }

    pub fn main_project(&self) -> &str {
        &self.main_project
    }

    pub fn main_client(&self) -> &str {
        &self.main_client
    }

    pub fn commits(&self) -> &BTreeMap<String, String> {
        &self.commits
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn project(&self, name: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.name == name)
    }

    pub fn cfg(&self) -> &CfgRecords {
        &self.cfg
    }

    fn owner(&self, owner: &str) -> Option<&Closed> {
        if owner == OFFICIAL {
            Some(self.official.closed())
        } else {
            self.plugins.get(owner)
        }
    }

    fn owners(&self) -> impl Iterator<Item = &Closed> {
        std::iter::once(self.official.closed()).chain(self.plugins.values())
    }

    pub fn role(&self, role: &TemplateRef) -> Option<&Role> {
        self.owner(&role.owner)?.roles.get(&role.name)
    }

    pub fn roles(&self) -> impl Iterator<Item = &Role> {
        self.owners().flat_map(|closed| closed.roles.values())
    }

    pub fn workflow(&self, template: &TemplateRef) -> Option<&WorkflowTemplate> {
        self.owner(&template.owner)?.workflows.get(&template.name)
    }

    pub fn workflows(&self) -> impl Iterator<Item = &WorkflowTemplate> {
        self.owners().flat_map(|closed| closed.workflows.values())
    }

    pub fn goal(&self, template: &TemplateRef) -> Option<&GoalTemplate> {
        self.owner(&template.owner)?.goals.get(&template.name)
    }

    pub fn goals(&self) -> impl Iterator<Item = &GoalTemplate> {
        self.owners().flat_map(|closed| closed.goals.values())
    }

    pub fn harness(&self, name: &str) -> Option<&HarnessDef> {
        self.official.harness(name)
    }

    pub fn harnesses(&self) -> impl Iterator<Item = &HarnessDef> {
        self.official.harnesses()
    }

    pub fn shortcuts(&self) -> &[Shortcut] {
        &self.shortcuts
    }

    pub fn ui_plugins(&self) -> Vec<&UiDecl> {
        self.plugins.values().filter_map(|p| p.ui.as_ref()).collect()
    }

    pub fn intents(&self) -> BTreeMap<&str, &TemplateRef> {
        let mut out: BTreeMap<&str, &TemplateRef> = self
            .official
            .intents()
            .iter()
            .map(|(name, target)| (name.as_str(), target))
            .collect();
        for (name, target) in &self.intents {
            out.insert(name, target);
        }
        out
    }

    pub fn resolve_intent(&self, project: &str, name: &str) -> Result<&WorkflowTemplate, ConfigError> {
        let main_file = format!("{}/{MAIN_FILE}", self.main_project);
        let Some(project_entry) = self.project(project) else {
            return Err(ConfigError::new(main_file, "projects", UNKNOWN_PROJECT, format!("no project named {project:?}")));
        };
        let target = if name.contains('/') {
            TemplateRef::parse(name)
        } else {
            project_entry
                .intents
                .get(name)
                .or_else(|| self.intents.get(name))
                .or_else(|| self.official.intents().get(name))
                .cloned()
        };
        target
            .as_ref()
            .and_then(|target| self.workflow(target))
            .ok_or_else(|| {
                ConfigError::new(
                    main_file,
                    format!("intents.{name}"),
                    UNKNOWN_TEMPLATE,
                    format!("{name:?} resolves to no workflow template for project {project}"),
                )
            })
    }

    pub fn resolve_binding(&self, project: &str, role: &TemplateRef) -> Result<Binding, ConfigError> {
        let Some(found) = self.role(role) else {
            return Err(ConfigError::new(CFG_FILE, role.to_string(), UNKNOWN_ROLE, format!("no role {role}")));
        };
        match &found.executor {
            Executor::Llm { tier, .. } => {
                cfg::resolve_binding(&self.cfg.bindings, project, &role.to_string(), tier.as_deref())
            }
            Executor::Script { .. } | Executor::Http { .. } => Ok(Binding::script_engine()),
        }
    }

    pub fn resource_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .official
            .harnesses()
            .map(|def| format!("{HARNESS_RESOURCE_PREFIX}{}", def.name))
            .collect();
        keys.push(format!("{HARNESS_RESOURCE_PREFIX}{SCRIPT_ENGINE}"));
        keys.push(TERMINAL_PTY.to_string());
        keys.extend(
            self.owners()
                .flat_map(|closed| closed.resources.iter().map(|r| r.key())),
        );
        keys
    }

    pub fn capacity(&self, resource: &str, client: &str) -> Option<u64> {
        cfg::builtin_capacity(&self.official, &self.cfg, resource, client).or_else(|| {
            self.owners()
                .flat_map(|closed| closed.resources.iter())
                .find(|r| r.key() == resource)
                .map(|r| r.capacity)
        })
    }

    pub fn plugin_resources(&self) -> impl Iterator<Item = &Resource> {
        self.owners().flat_map(|closed| closed.resources.iter())
    }

    pub fn capacities(&self, client: &str) -> BTreeMap<String, u64> {
        self.resource_keys()
            .into_iter()
            .filter_map(|key| self.capacity(&key, client).map(|capacity| (key, capacity)))
            .collect()
    }

    pub fn plugin_files(&self, plugin: &str) -> BTreeMap<String, Vec<u8>> {
        if plugin == OFFICIAL {
            return self.official.files().clone();
        }
        plugin_files(&self.files, plugin)
    }

    pub fn main_file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(&format!("{}/{path}", self.main_project)).map(Vec::as_slice)
    }

    pub fn plugin_file(&self, plugin: &str, path: &str) -> Option<&[u8]> {
        if plugin == OFFICIAL {
            return self.official.files().get(path).map(Vec::as_slice);
        }
        self.files.get(&format!("{plugin}/.ail/{path}")).map(Vec::as_slice)
    }
}
