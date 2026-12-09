use std::collections::{BTreeMap, BTreeSet};

use regex::Regex;
use serde_yaml::Value;

use crate::error::{DUPLICATE_NAME, INVALID_GOAL_TEMPLATE};
use crate::model::{
    ClosingMode, Executor, Graph, HarnessDef, OFFICIAL, PrepStep, ProjectKind, PromptErrorResume,
    Resource, ResumeMethod, RoleClass, ScriptMode, SessionFile, Shortcut, UiDecl, UsageCostMode,
};
use crate::permission::Permission;
use crate::yaml::{self, Obj, Report, index, join, obj, parse_doc, seq, text};

pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn name_field(obj: &mut Obj<'_>, report: &mut Report<'_>, key: &str) -> Option<String> {
    let name = obj.req_str(report, key)?;
    if valid_name(&name) {
        Some(name)
    } else {
        report.schema(
            &obj.key(key),
            format!("{name:?} must be 1-64 letters, digits, '-', '_' or '.', not starting with '.'"),
        );
        None
    }
}

fn duplicates<'a>(report: &mut Report<'_>, names: impl Iterator<Item = (&'a str, String)>) {
    let mut seen = BTreeSet::new();
    for (name, path) in names {
        if !seen.insert(name) {
            report.err(&path, DUPLICATE_NAME, format!("{name:?} is defined more than once"));
        }
    }
}

pub(crate) fn clean_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub(crate) struct RawProject {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) kind: ProjectKind,
    pub(crate) client: Option<String>,
    pub(crate) remote: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) meta: Option<String>,
    pub(crate) archived: bool,
    pub(crate) intents: Vec<(String, String, String)>,
}

pub(crate) struct RawMain {
    pub(crate) projects: Vec<RawProject>,
    pub(crate) intents: Vec<(String, String, String)>,
    pub(crate) shortcuts: Vec<(Shortcut, String)>,
}

fn intents(report: &mut Report<'_>, value: Option<&Value>, path: &str) -> Vec<(String, String, String)> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(mut map) = obj(report, value, path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, target) in map.rest() {
        let key = join(path, name);
        if let Some(target) = text(report, target, &key) {
            out.push((name.to_string(), target, key));
        }
    }
    out
}

pub(crate) fn parse_main(report: &mut Report<'_>, bytes: &[u8]) -> Option<RawMain> {
    let before = report.errors.len();
    let doc = parse_doc(report, bytes)?;
    let mut root = obj(report, &doc, "")?;
    root.version(report);
    let mut projects = Vec::new();
    match root.get("projects") {
        None => report.schema("projects", "is required"),
        Some(list) => {
            if let Some(items) = seq(report, list, "projects") {
                for (i, item) in items.iter().enumerate() {
                    if let Some(project) = parse_project(report, item, &index("projects", i)) {
                        projects.push(project);
                    }
                }
            }
        }
    }
    let global = intents(report, root.get("intents"), "intents");
    let mut shortcuts = Vec::new();
    if let Some(list) = root.get("shortcuts")
        && let Some(items) = seq(report, list, "shortcuts")
    {
        for (i, item) in items.iter().enumerate() {
            let path = index("shortcuts", i);
            let Some(mut fields) = obj(report, item, &path) else {
                continue;
            };
            let name = name_field(&mut fields, report, "name");
            let project = fields.req_str(report, "project");
            let argv = fields.str_list(report, "argv", true);
            let timeout_s = fields.req_positive(report, "timeout_s");
            if argv.as_ref().is_some_and(Vec::is_empty) {
                report.schema(&join(&path, "argv"), "must not be empty");
            }
            fields.finish(report, false);
            if let (Some(name), Some(project), Some(argv), Some(timeout_s)) =
                (name, project, argv, timeout_s)
            {
                shortcuts.push((
                    Shortcut {
                        name,
                        project,
                        argv,
                        timeout_s,
                    },
                    path,
                ));
            }
        }
    }
    root.finish(report, false);
    let mains: Vec<&RawProject> = projects
        .iter()
        .filter(|p| p.kind == ProjectKind::Main)
        .collect();
    if mains.is_empty() && report.errors.len() == before {
        report.schema("projects", "must list exactly one project of kind main");
    }
    for extra in mains.iter().skip(1) {
        report.schema(
            &join(&extra.path, "kind"),
            "only one project may be of kind main",
        );
    }
    duplicates(
        report,
        projects
            .iter()
            .map(|p| (p.name.as_str(), join(&p.path, "name"))),
    );
    for project in &projects {
        if project.name == OFFICIAL {
            report.err(
                &join(&project.path, "name"),
                DUPLICATE_NAME,
                "official is the embedded preset and cannot name a project",
            );
        }
    }
    duplicates(
        report,
        shortcuts
            .iter()
            .map(|(s, path)| (s.name.as_str(), join(path, "name"))),
    );
    (report.errors.len() == before).then_some(RawMain {
        projects,
        intents: global,
        shortcuts,
    })
}

fn parse_project(report: &mut Report<'_>, value: &Value, path: &str) -> Option<RawProject> {
    let mut fields = obj(report, value, path)?;
    let name = name_field(&mut fields, report, "name");
    let kind = match fields.req_str(report, "kind") {
        Some(kind) => match ProjectKind::parse(&kind) {
            Some(kind) => Some(kind),
            None => {
                report.schema(&fields.key("kind"), format!("{kind:?} must be main, repo or plugin"));
                None
            }
        },
        None => None,
    };
    let client = fields.opt_str(report, "client");
    let remote = fields.opt_str(report, "remote");
    let branch = fields.opt_str(report, "branch");
    let meta = fields.opt_str(report, "meta");
    let archived = fields.opt_bool(report, "archived").unwrap_or(false);
    let project_intents = intents(report, fields.get("intents"), &join(path, "intents"));
    if kind == Some(ProjectKind::Repo) && client.is_none() && !fields.has("client") {
        report.schema(&join(path, "client"), "is required for a repo project");
    }
    fields.finish(report, false);
    Some(RawProject {
        path: path.to_string(),
        name: name?,
        kind: kind?,
        client,
        remote,
        branch,
        meta,
        archived,
        intents: project_intents,
    })
}

pub(crate) struct RawRole {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) permissions: Vec<Permission>,
    pub(crate) executor: Executor,
}

pub(crate) struct RawNode {
    pub(crate) path: String,
    pub(crate) node: String,
    pub(crate) role: String,
    pub(crate) rollback_to: Option<String>,
    pub(crate) max_rounds: Option<u64>,
}

pub(crate) struct RawWorkflow {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) role_class: RoleClass,
    pub(crate) graph: Graph,
    pub(crate) closing_mode: ClosingMode,
    pub(crate) budget_exempt: bool,
    pub(crate) chain: Vec<RawNode>,
}

pub(crate) struct RawGoalNode {
    pub(crate) path: String,
    pub(crate) id: String,
    pub(crate) workflow: String,
    pub(crate) depends_on: Vec<String>,
}

pub(crate) struct RawGoal {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) input_schema: serde_json::Value,
    pub(crate) nodes: Vec<RawGoalNode>,
}

pub(crate) struct RawPlugin {
    pub(crate) owner: String,
    pub(crate) file: String,
    pub(crate) roles: Vec<RawRole>,
    pub(crate) workflows: Vec<RawWorkflow>,
    pub(crate) goals: Vec<RawGoal>,
    pub(crate) resources: Vec<Resource>,
    pub(crate) ui: Option<UiDecl>,
}

fn list<'v>(root: &mut Obj<'v>, report: &mut Report<'_>, key: &str) -> &'v [Value] {
    match root.get(key) {
        Some(value) => seq(report, value, key).unwrap_or(&[]),
        None => &[],
    }
}

pub(crate) fn parse_plugin(
    report: &mut Report<'_>,
    owner: &str,
    bytes: &[u8],
) -> Option<RawPlugin> {
    let before = report.errors.len();
    let doc = parse_doc(report, bytes)?;
    let mut root = obj(report, &doc, "")?;
    root.version(report);
    let coupling = owner != OFFICIAL;
    let mut roles = Vec::new();
    for (i, item) in list(&mut root, report, "roles").iter().enumerate() {
        if let Some(role) = parse_role(report, item, &index("roles", i), coupling) {
            roles.push(role);
        }
    }
    let mut workflows = Vec::new();
    for (i, item) in list(&mut root, report, "workflows").iter().enumerate() {
        if let Some(workflow) = parse_workflow(report, item, &index("workflows", i), coupling) {
            workflows.push(workflow);
        }
    }
    let mut goals = Vec::new();
    for (i, item) in list(&mut root, report, "goals").iter().enumerate() {
        if let Some(goal) = parse_goal(report, item, &index("goals", i), coupling) {
            goals.push(goal);
        }
    }
    let mut resources = Vec::new();
    for (i, item) in list(&mut root, report, "resources").iter().enumerate() {
        if let Some(resource) = parse_resource(report, item, &index("resources", i), owner) {
            resources.push(resource);
        }
    }
    let ui = match root.get("ui") {
        Some(value) => parse_ui(report, value, owner),
        None => None,
    };
    root.finish(report, coupling);
    duplicates(
        report,
        roles.iter().map(|r| (r.name.as_str(), join(&r.path, "name"))),
    );
    duplicates(
        report,
        workflows
            .iter()
            .map(|w| (w.name.as_str(), join(&w.path, "name"))),
    );
    duplicates(
        report,
        goals.iter().map(|g| (g.name.as_str(), join(&g.path, "name"))),
    );
    duplicates(
        report,
        resources
            .iter()
            .enumerate()
            .map(|(i, r)| (r.name.as_str(), join(&index("resources", i), "name"))),
    );
    (report.errors.len() == before).then_some(RawPlugin {
        owner: owner.to_string(),
        file: report.file.clone(),
        roles,
        workflows,
        goals,
        resources,
        ui,
    })
}

fn parse_permissions(fields: &mut Obj<'_>, report: &mut Report<'_>) -> Option<Vec<Permission>> {
    let path = fields.key("permissions");
    let names = fields.str_list(report, "permissions", true)?;
    let mut out = Vec::new();
    let mut ok = true;
    for (i, name) in names.iter().enumerate() {
        match Permission::parse(name) {
            Some(permission) => out.push(permission),
            None => {
                report.schema(&index(&path, i), format!("{name:?} is not a permission"));
                ok = false;
            }
        }
    }
    ok.then_some(out)
}

fn parse_role(report: &mut Report<'_>, value: &Value, path: &str, coupling: bool) -> Option<RawRole> {
    let mut fields = obj(report, value, path)?;
    let name = name_field(&mut fields, report, "name");
    let permissions = parse_permissions(&mut fields, report);
    let executor = match fields.opt_str(report, "executor").as_deref() {
        None => {
            let prompt = fields.req_str(report, "prompt");
            let tier = fields.opt_str(report, "tier");
            prompt.map(|prompt| Executor::Llm { prompt, tier })
        }
        Some("script") => parse_script_executor(&mut fields, report, path),
        Some(other) => {
            report.schema(&join(path, "executor"), format!("{other:?} must be script or absent"));
            None
        }
    };
    fields.finish(report, coupling);
    Some(RawRole {
        path: path.to_string(),
        name: name?,
        permissions: permissions?,
        executor: executor?,
    })
}

fn parse_script_executor(fields: &mut Obj<'_>, report: &mut Report<'_>, path: &str) -> Option<Executor> {
    let script = fields.get("script");
    let http = fields.get("http");
    match (script, http) {
        (Some(script), None) => {
            let script_path = join(path, "script");
            let mut spec = obj(report, script, &script_path)?;
            let mode = match spec.req_str(report, "mode").as_deref() {
                Some("exit_code") => Some(ScriptMode::ExitCode),
                Some("report_file") => Some(ScriptMode::ReportFile),
                Some(other) => {
                    report.schema(&spec.key("mode"), format!("{other:?} must be exit_code or report_file"));
                    None
                }
                None => None,
            };
            let argv = spec.str_list(report, "argv", true);
            if argv.as_ref().is_some_and(Vec::is_empty) {
                report.schema(&spec.key("argv"), "must not be empty");
            }
            let timeout_s = spec.req_positive(report, "timeout_s");
            spec.finish(report, false);
            Some(Executor::Script {
                mode: mode?,
                argv: argv.filter(|argv| !argv.is_empty())?,
                timeout_s: timeout_s?,
            })
        }
        (None, Some(http)) => {
            let http_path = join(path, "http");
            let mut spec = obj(report, http, &http_path)?;
            let url = spec.req_str(report, "url");
            if let Some(url) = &url
                && !(url.starts_with("http://") || url.starts_with("https://"))
            {
                report.schema(&spec.key("url"), "must start with http:// or https://");
            }
            let timeout_s = spec.req_positive(report, "timeout_s");
            spec.finish(report, false);
            Some(Executor::Http {
                url: url?,
                timeout_s: timeout_s?,
            })
        }
        _ => {
            report.schema(path, "a script role needs exactly one of script or http");
            None
        }
    }
}

fn enum_field<T>(
    fields: &mut Obj<'_>,
    report: &mut Report<'_>,
    key: &str,
    choices: &[(&str, T)],
) -> Option<T>
where
    T: Copy,
{
    let value = fields.req_str(report, key)?;
    match choices.iter().find(|(name, _)| *name == value) {
        Some((_, choice)) => Some(*choice),
        None => {
            let names: Vec<&str> = choices.iter().map(|(name, _)| *name).collect();
            report.schema(&fields.key(key), format!("{value:?} must be one of {}", names.join(", ")));
            None
        }
    }
}

fn parse_workflow(
    report: &mut Report<'_>,
    value: &Value,
    path: &str,
    coupling: bool,
) -> Option<RawWorkflow> {
    let mut fields = obj(report, value, path)?;
    let name = name_field(&mut fields, report, "name");
    let role_class = enum_field(
        &mut fields,
        report,
        "role_class",
        &[
            ("worker", RoleClass::Worker),
            ("module_owner", RoleClass::ModuleOwner),
            ("architect", RoleClass::Architect),
        ],
    );
    let graph = enum_field(
        &mut fields,
        report,
        "graph",
        &[("explore", Graph::Explore), ("execute", Graph::Execute)],
    );
    let closing_mode = enum_field(
        &mut fields,
        report,
        "closing_mode",
        &[("git_archive", ClosingMode::GitArchive), ("none", ClosingMode::None)],
    );
    let budget_exempt = fields.opt_bool(report, "budget_exempt").unwrap_or(false);
    let chain_path = join(path, "chain");
    let mut chain = Vec::new();
    let mut chain_ok = true;
    match fields.get("chain") {
        None => {
            report.schema(&chain_path, "is required");
            chain_ok = false;
        }
        Some(value) => match seq(report, value, &chain_path) {
            Some([]) => {
                report.schema(&chain_path, "must list at least one node");
                chain_ok = false;
            }
            Some(items) => {
                for (i, item) in items.iter().enumerate() {
                    match parse_node(report, item, &index(&chain_path, i), coupling) {
                        Some(node) => chain.push(node),
                        None => chain_ok = false,
                    }
                }
            }
            None => chain_ok = false,
        },
    }
    fields.finish(report, coupling);
    if !chain_ok {
        return None;
    }
    Some(RawWorkflow {
        path: path.to_string(),
        name: name?,
        role_class: role_class?,
        graph: graph?,
        closing_mode: closing_mode?,
        budget_exempt,
        chain,
    })
}

fn parse_node(report: &mut Report<'_>, value: &Value, path: &str, coupling: bool) -> Option<RawNode> {
    let mut fields = obj(report, value, path)?;
    let node = name_field(&mut fields, report, "node");
    let role = fields.req_str(report, "role");
    let rollback_to = fields.opt_str(report, "rollback_to");
    let max_rounds = fields.opt_positive(report, "max_rounds");
    fields.finish(report, coupling);
    Some(RawNode {
        path: path.to_string(),
        node: node?,
        role: role?,
        rollback_to,
        max_rounds,
    })
}

fn parse_goal(report: &mut Report<'_>, value: &Value, path: &str, coupling: bool) -> Option<RawGoal> {
    let mut fields = obj(report, value, path)?;
    let name = name_field(&mut fields, report, "name");
    let schema_path = join(path, "input_schema");
    let input_schema = match fields.get("input_schema") {
        None => {
            report.schema(&schema_path, "is required");
            None
        }
        Some(value) => match yaml::to_json(value) {
            Ok(json) if json.is_object() => Some(json),
            Ok(_) => {
                report.err(&schema_path, INVALID_GOAL_TEMPLATE, "must be a JSON Schema mapping");
                None
            }
            Err(e) => {
                report.err(&schema_path, INVALID_GOAL_TEMPLATE, format!("is not JSON-compatible: {e}"));
                None
            }
        },
    };
    let nodes_path = join(path, "nodes");
    let mut nodes = Vec::new();
    let mut nodes_ok = true;
    match fields.get("nodes") {
        None => {
            report.schema(&nodes_path, "is required");
            nodes_ok = false;
        }
        Some(value) => match seq(report, value, &nodes_path) {
            Some([]) => {
                report.schema(&nodes_path, "must list at least one node");
                nodes_ok = false;
            }
            Some(items) => {
                for (i, item) in items.iter().enumerate() {
                    let node_path = index(&nodes_path, i);
                    let Some(mut node) = obj(report, item, &node_path) else {
                        nodes_ok = false;
                        continue;
                    };
                    let id = name_field(&mut node, report, "id");
                    let workflow = node.req_str(report, "workflow");
                    let depends_on = node.str_list(report, "depends_on", false);
                    node.finish(report, coupling);
                    match (id, workflow, depends_on) {
                        (Some(id), Some(workflow), Some(depends_on)) => nodes.push(RawGoalNode {
                            path: node_path,
                            id,
                            workflow,
                            depends_on,
                        }),
                        _ => nodes_ok = false,
                    }
                }
            }
            None => nodes_ok = false,
        },
    }
    fields.finish(report, coupling);
    if !nodes_ok {
        return None;
    }
    Some(RawGoal {
        path: path.to_string(),
        name: name?,
        input_schema: input_schema?,
        nodes,
    })
}

fn parse_resource(report: &mut Report<'_>, value: &Value, path: &str, owner: &str) -> Option<Resource> {
    let mut fields = obj(report, value, path)?;
    let name = name_field(&mut fields, report, "name");
    let matches = fields.str_list(report, "match", true);
    if let Some(patterns) = &matches {
        if patterns.is_empty() {
            report.schema(&fields.key("match"), "must list at least one pattern");
        }
        for (i, pattern) in patterns.iter().enumerate() {
            if let Err(e) = Regex::new(pattern) {
                report.schema(&index(&fields.key("match"), i), format!("is not a valid regular expression: {e}"));
            }
        }
    }
    let capacity = fields.req_positive(report, "capacity");
    fields.finish(report, false);
    Some(Resource {
        owner: owner.to_string(),
        name: name?,
        matches: matches?,
        capacity: capacity?,
    })
}

fn parse_ui(report: &mut Report<'_>, value: &Value, owner: &str) -> Option<UiDecl> {
    let mut fields = obj(report, value, "ui")?;
    let path = fields.req_str(report, "path");
    if let Some(dir) = &path
        && !clean_relative(dir)
    {
        report.schema("ui.path", "must be a relative path inside the plugin repository");
    }
    fields.finish(report, false);
    Some(UiDecl {
        plugin: owner.to_string(),
        path: path.filter(|dir| clean_relative(dir))?,
    })
}

pub(crate) struct RawOfficialMeta {
    pub(crate) parallel: u64,
    pub(crate) intents: Vec<(String, String, String)>,
    pub(crate) idle_close_minutes: u64,
    pub(crate) quota_rules: Vec<String>,
    pub(crate) policy_refusal_rules: Vec<String>,
}

pub(crate) fn parse_official_meta(report: &mut Report<'_>, bytes: &[u8]) -> Option<RawOfficialMeta> {
    let before = report.errors.len();
    let doc = parse_doc(report, bytes)?;
    let mut root = obj(report, &doc, "")?;
    root.version(report);
    let parallel = root.req_positive(report, "parallel");
    let intents = intents(report, root.get("intents"), "intents");
    let idle_close_minutes = root.req_positive(report, "idle_close_minutes");
    let quota_rules = root.str_list(report, "quota_rules", true);
    for (i, rule) in quota_rules.iter().flatten().enumerate() {
        if let Err(e) = Regex::new(rule) {
            report.schema(&index("quota_rules", i), format!("is not a valid regular expression: {e}"));
        }
    }
    let policy_refusal_rules = root.str_list(report, "policy_refusal_rules", false);
    for (i, rule) in policy_refusal_rules.iter().flatten().enumerate() {
        if let Err(e) = Regex::new(rule) {
            report.schema(&index("policy_refusal_rules", i), format!("is not a valid regular expression: {e}"));
        }
    }
    root.finish(report, false);
    (report.errors.len() == before).then_some(RawOfficialMeta {
        parallel: parallel?,
        intents,
        idle_close_minutes: idle_close_minutes?,
        quota_rules: quota_rules?,
        policy_refusal_rules: policy_refusal_rules?,
    })
}

const PREP_STEPS: [(&str, &[&str]); 6] = [
    ("select_quota_home", &["kind", "env_dir", "candidates"]),
    ("model_catalog_patch", &["command", "output", "env_json_key", "patch"]),
    ("disable_toml_mcp_servers", &["env_dir", "file", "env_json_key"]),
    ("forbid_json_mcp_server", &["server", "files", "plugin_dir", "plugin_file"]),
    ("disable_devin_mcp_servers", &["command", "output", "forbid_server"]),
    ("disable_dsh_mcp_clients", &["command", "package", "patch_file"]),
];

fn parse_prep(report: &mut Report<'_>, value: &Value, path: &str) -> Option<PrepStep> {
    let mut fields = obj(report, value, path)?;
    let step = fields.req_str(report, "step")?;
    let note = fields.req_str(report, "note");
    let Some((_, keys)) = PREP_STEPS.iter().find(|(name, _)| *name == step) else {
        let names: Vec<&str> = PREP_STEPS.iter().map(|(name, _)| *name).collect();
        report.schema(&fields.key("step"), format!("{step:?} must be one of {}", names.join(", ")));
        return None;
    };
    let mut params = serde_json::Map::new();
    for key in keys.iter() {
        match fields.get(key) {
            Some(value) => match yaml::to_json(value) {
                Ok(json) => {
                    params.insert((*key).to_string(), json);
                }
                Err(e) => report.schema(&fields.key(key), format!("is not JSON-compatible: {e}")),
            },
            None => report.schema(&fields.key(key), "is required"),
        }
    }
    fields.finish(report, false);
    Some(PrepStep {
        step,
        note: note?,
        params,
    })
}

fn json_field(fields: &mut Obj<'_>, report: &mut Report<'_>, key: &str) -> Option<serde_json::Value> {
    let value = fields.get(key)?;
    match yaml::to_json(value) {
        Ok(json) => Some(json),
        Err(e) => {
            report.schema(&fields.key(key), format!("is not JSON-compatible: {e}"));
            None
        }
    }
}

fn string_map(fields: &mut Obj<'_>, report: &mut Report<'_>, key: &str) -> BTreeMap<String, String> {
    let path = fields.key(key);
    let mut out = BTreeMap::new();
    if let Some(value) = fields.get(key)
        && let Some(mut map) = obj(report, value, &path)
    {
        for (name, item) in map.rest() {
            if let Some(item) = text(report, item, &join(&path, name)) {
                out.insert(name.to_string(), item);
            }
        }
    }
    out
}

pub(crate) fn parse_harness(report: &mut Report<'_>, name: &str, bytes: &[u8]) -> Option<HarnessDef> {
    let before = report.errors.len();
    let doc = parse_doc(report, bytes)?;
    let mut root = obj(report, &doc, "")?;
    root.version(report);
    let program = root.req_str(report, "program");
    let args = root.str_list(report, "args", true);
    let env = string_map(&mut root, report, "env");
    let mut env_json = BTreeMap::new();
    if let Some(value) = root.get("env_json")
        && let Some(mut map) = obj(report, value, "env_json")
    {
        for (var, item) in map.rest() {
            match yaml::to_json(item) {
                Ok(json) if json.is_object() => {
                    env_json.insert(var.to_string(), json);
                }
                _ => report.schema(&join("env_json", var), "must be a mapping"),
            }
        }
    }
    let config_ids = string_map(&mut root, report, "config_ids");
    for knob in config_ids.keys() {
        if !matches!(knob.as_str(), "mode" | "model" | "thinking") {
            report.schema(&join("config_ids", knob), "must be mode, model or thinking");
        }
    }
    let session_new_meta = json_field(&mut root, report, "session_new_meta");
    if session_new_meta.as_ref().is_some_and(|meta| !meta.is_object()) {
        report.schema("session_new_meta", "must be a mapping");
    }
    let default_mode = root.opt_str(report, "default_mode");
    let reject_option_id_preference = root.has("reject_option_id_preference")
        .then(|| root.str_list(report, "reject_option_id_preference", true))
        .flatten();
    let reject_permission_may_cancel_turn = root.opt_bool(report, "reject_permission_may_cancel_turn");
    let user_question_tool_names = root.has("user_question_tool_names")
        .then(|| root.str_list(report, "user_question_tool_names", true))
        .flatten();
    let resume_method = root.has("resume_method")
        .then(|| {
            enum_field(
                &mut root,
                report,
                "resume_method",
                &[
                    ("resume_session", ResumeMethod::ResumeSession),
                    ("load_session", ResumeMethod::LoadSession),
                ],
            )
        })
        .flatten();
    let usage_cost_mode = root.has("usage_cost_mode")
        .then(|| {
            enum_field(
                &mut root,
                report,
                "usage_cost_mode",
                &[
                    ("cumulative_session_usd", UsageCostMode::CumulativeSessionUsd),
                    ("none", UsageCostMode::None),
                ],
            )
        })
        .flatten();
    let reasoning_tokens_exposed = root.opt_bool(report, "reasoning_tokens_exposed");
    let cancel_grace_ms = root.opt_positive(report, "cancel_grace_ms");
    let capacity = root.opt_positive(report, "capacity");
    let mut session_files = Vec::new();
    for (i, item) in list(&mut root, report, "session_files").iter().enumerate() {
        if let Some(file) = parse_session_file(report, item, &index("session_files", i)) {
            session_files.push(file);
        }
    }
    let git_init_cwd = root.opt_bool(report, "git_init_cwd").unwrap_or(false);
    let media_read_tool = root.opt_str(report, "media_read_tool");
    let prompt_error_resume = root
        .get("prompt_error_resume")
        .and_then(|value| parse_prompt_error_resume(report, value, "prompt_error_resume"));
    let mut prep = Vec::new();
    for (i, item) in list(&mut root, report, "prep").iter().enumerate() {
        if let Some(step) = parse_prep(report, item, &index("prep", i)) {
            prep.push(step);
        }
    }
    root.finish(report, false);
    if let Some(args) = &args {
        for (i, arg) in args.iter().enumerate() {
            check_placeholders(report, arg, &index("args", i));
        }
    }
    for (var, value) in &env {
        check_placeholders(report, value, &join("env", var));
    }
    if report.errors.len() != before {
        return None;
    }
    Some(HarnessDef {
        name: name.to_string(),
        program: program?,
        args: args?,
        env,
        env_json,
        config_ids,
        session_new_meta,
        default_mode,
        reject_option_id_preference,
        reject_permission_may_cancel_turn,
        user_question_tool_names,
        resume_method,
        usage_cost_mode,
        reasoning_tokens_exposed,
        cancel_grace_ms,
        capacity,
        session_files,
        git_init_cwd,
        media_read_tool,
        prompt_error_resume,
        prep,
    })
}

const SESSION_CWD: &str = "SESSION_CWD";

fn check_placeholders(report: &mut Report<'_>, text: &str, path: &str) {
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            report.schema(path, "has an unclosed {{ placeholder");
            return;
        };
        let name = &after[..end];
        if name != SESSION_CWD {
            report.schema(path, format!("has the placeholder {{{{{name}}}}}; only {{{{{SESSION_CWD}}}}} is allowed"));
        }
        rest = &after[end + 2..];
    }
}

fn parse_session_file(report: &mut Report<'_>, value: &Value, path: &str) -> Option<SessionFile> {
    let mut fields = obj(report, value, path)?;
    let file = fields.req_str(report, "path");
    let content = fields.get("content").and_then(|value| match value.as_str() {
        Some(text) => Some(text.to_string()),
        None => {
            report.schema(&join(path, "content"), "must be a string");
            None
        }
    });
    if content.is_none() && !fields.has("content") {
        report.schema(&join(path, "content"), "is required");
    }
    fields.finish(report, false);
    let file = file?;
    if !clean_relative(&file) {
        report.schema(
            &join(path, "path"),
            format!("{file:?} must be a relative path inside the session draft directory"),
        );
        return None;
    }
    let content = content?;
    check_placeholders(report, &content, &join(path, "content"));
    Some(SessionFile { path: file, content })
}

fn parse_prompt_error_resume(report: &mut Report<'_>, value: &Value, path: &str) -> Option<PromptErrorResume> {
    let mut fields = obj(report, value, path)?;
    let code = match fields.get("code") {
        Some(value) => match value.as_i64() {
            Some(code) => Some(code),
            None => {
                report.schema(&join(path, "code"), format!("must be an integer, not {}", yaml::kind(value)));
                None
            }
        },
        None => {
            report.schema(&join(path, "code"), "is required");
            None
        }
    };
    let error_data = match json_field(&mut fields, report, "error_data") {
        Some(serde_json::Value::Object(map)) if !map.is_empty() => Some(map),
        Some(serde_json::Value::Object(_)) => {
            report.schema(
                &join(path, "error_data"),
                "must name at least one field: an empty error_data would match every error with this code",
            );
            None
        }
        Some(_) => {
            report.schema(&join(path, "error_data"), "must be a mapping");
            None
        }
        None => {
            report.schema(&join(path, "error_data"), "is required");
            None
        }
    };
    let message = fields.req_str(report, "message");
    fields.finish(report, false);
    Some(PromptErrorResume {
        code: code?,
        error_data: error_data?,
        message: message?,
    })
}
