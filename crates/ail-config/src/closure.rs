use std::collections::{BTreeMap, BTreeSet};

use crate::error::{
    CONFIG_MISSING, DUPLICATE_NAME, INVALID_GOAL_TEMPLATE, INVALID_TEMPLATE,
    PERMISSION_FORBIDDEN, PLUGIN_CROSS_REFERENCE, UNKNOWN_ROLE, UNKNOWN_TEMPLATE,
};
use crate::model::{
    ChainNode, ClosingMode, Executor, GoalNode, GoalTemplate, Graph, OFFICIAL, Resource, Role,
    RoleClass, TemplateRef, UiDecl, WorkflowTemplate,
};
use crate::parse::{RawGoal, RawPlugin, RawRole, RawWorkflow, clean_relative};
use crate::permission::Permission;
use crate::schema;
use crate::yaml::{Report, index, join};

pub(crate) const PLUGIN_PLACEHOLDER: &str = "{plugin}";
const SCRIPTS_PREFIX: &str = "{plugin}/scripts/";

#[derive(Debug, Clone, Default)]
pub(crate) struct Closed {
    pub(crate) roles: BTreeMap<String, Role>,
    pub(crate) workflows: BTreeMap<String, WorkflowTemplate>,
    pub(crate) goals: BTreeMap<String, GoalTemplate>,
    pub(crate) resources: Vec<Resource>,
    pub(crate) ui: Option<UiDecl>,
}

pub(crate) struct Scope<'a> {
    pub(crate) official: Option<&'a Closed>,
    pub(crate) plugins: &'a BTreeSet<String>,
}

enum Side<'s> {
    Own(&'s str),
    Official(&'s str),
}

fn split<'s>(
    text: &'s str,
    owner: &str,
    scope: &Scope<'_>,
    unknown: &'static str,
) -> Result<Side<'s>, (&'static str, String)> {
    let Some((head, name)) = text.split_once('/') else {
        return Ok(Side::Own(text));
    };
    if head.is_empty() || name.is_empty() || name.contains('/') {
        return Err((unknown, format!("{text:?} is not <name>, official/<name> or {owner}/<name>")));
    }
    if head == owner {
        return Ok(Side::Own(name));
    }
    if head == OFFICIAL {
        return Ok(Side::Official(name));
    }
    if scope.plugins.contains(head) {
        return Err((
            PLUGIN_CROSS_REFERENCE,
            format!("{owner} may only reference itself and official, not plugin {head}"),
        ));
    }
    Err((unknown, format!("{text:?} names no plugin or official")))
}

fn own_role(owner: &str, raw: &RawRole) -> Role {
    Role {
        owner: owner.to_string(),
        name: raw.name.clone(),
        permissions: raw.permissions.clone(),
        executor: raw.executor.clone(),
    }
}

fn check_role_files(report: &mut Report<'_>, raw: &RawRole, files: &BTreeMap<String, Vec<u8>>) {
    match &raw.executor {
        Executor::Llm { prompt, .. } => {
            let key = join(&raw.path, "prompt");
            let inside = prompt
                .strip_prefix("prompts/")
                .is_some_and(clean_relative);
            if !inside {
                report.err(&key, INVALID_TEMPLATE, format!("{prompt:?} must be a file under prompts/"));
            } else if !files.contains_key(prompt) {
                report.err(&key, CONFIG_MISSING, format!("{prompt} is not committed in .ail/"));
            }
        }
        Executor::Script { argv, .. } => {
            let argv_path = join(&join(&raw.path, "script"), "argv");
            for (i, arg) in argv.iter().enumerate() {
                if !arg.contains(PLUGIN_PLACEHOLDER) {
                    continue;
                }
                let key = index(&argv_path, i);
                let script = arg
                    .strip_prefix(SCRIPTS_PREFIX)
                    .filter(|rest| clean_relative(rest) && !rest.contains(PLUGIN_PLACEHOLDER));
                match script {
                    None => report.err(
                        &key,
                        INVALID_TEMPLATE,
                        format!("{arg:?} must name a file under {SCRIPTS_PREFIX}"),
                    ),
                    Some(rest) => {
                        let file = format!("scripts/{rest}");
                        if !files.contains_key(&file) {
                            report.err(&key, CONFIG_MISSING, format!("{file} is not committed in .ail/"));
                        }
                    }
                }
            }
        }
        Executor::Http { .. } => {}
    }
}

fn workflow_rule(raw: &RawWorkflow, roles: &[&Role]) -> Option<(String, &'static str, String)> {
    let at = |key: &str| join(&raw.path, key);
    if raw.graph == Graph::Explore {
        if raw.role_class != RoleClass::Worker {
            return Some((at("role_class"), INVALID_TEMPLATE, "an explore template is a worker".to_string()));
        }
        if raw.closing_mode != ClosingMode::None {
            return Some((at("closing_mode"), INVALID_TEMPLATE, "an explore template closes with none".to_string()));
        }
        if raw.budget_exempt {
            return Some((at("budget_exempt"), INVALID_TEMPLATE, "an explore template is never budget exempt".to_string()));
        }
    }
    if raw.budget_exempt
        && !(raw.graph == Graph::Execute
            && raw.role_class == RoleClass::Worker
            && raw.closing_mode == ClosingMode::None)
    {
        return Some((
            at("budget_exempt"),
            INVALID_TEMPLATE,
            "only an execute worker template that closes with none (like verify) may be budget exempt".to_string(),
        ));
    }
    let mut seen = BTreeSet::new();
    for node in &raw.chain {
        if !seen.insert(node.node.as_str()) {
            return Some((join(&node.path, "node"), DUPLICATE_NAME, format!("node {:?} appears twice", node.node)));
        }
    }
    for (i, node) in raw.chain.iter().enumerate() {
        match (&node.rollback_to, node.max_rounds) {
            (Some(target), rounds) => {
                let earlier = raw.chain[..i].iter().any(|n| &n.node == target);
                if !earlier {
                    return Some((
                        join(&node.path, "rollback_to"),
                        INVALID_TEMPLATE,
                        format!("{target:?} must name an earlier node of the chain"),
                    ));
                }
                if rounds.is_none() {
                    return Some((
                        join(&node.path, "max_rounds"),
                        INVALID_TEMPLATE,
                        "a node with rollback_to needs max_rounds of at least 1".to_string(),
                    ));
                }
            }
            (None, Some(_)) => {
                return Some((
                    join(&node.path, "max_rounds"),
                    INVALID_TEMPLATE,
                    "max_rounds only goes with rollback_to".to_string(),
                ));
            }
            (None, None) => {}
        }
    }
    if raw.graph == Graph::Execute
        && raw.closing_mode == ClosingMode::GitArchive
        && raw.chain.last().is_none_or(|exit| exit.rollback_to.is_none())
    {
        return Some((
            at("chain"),
            INVALID_TEMPLATE,
            "a git_archive template ends with a gate node that has rollback_to".to_string(),
        ));
    }
    if raw.role_class != RoleClass::Worker {
        let dispatchers = roles
            .iter()
            .filter(|role| role.permissions.contains(&Permission::WorkflowDispatch))
            .count();
        if dispatchers != 1 {
            return Some((
                at("chain"),
                INVALID_TEMPLATE,
                format!("an orchestrator template has exactly one node holding workflow_dispatch, not {dispatchers}"),
            ));
        }
    }
    let column = raw.role_class.column();
    for (node, role) in raw.chain.iter().zip(roles) {
        let forbidden: Vec<&str> = role
            .permissions
            .iter()
            .filter(|p| !p.allowed_in(column))
            .map(|p| p.name())
            .collect();
        if !forbidden.is_empty() {
            return Some((
                join(&node.path, "role"),
                PERMISSION_FORBIDDEN,
                format!(
                    "role {} holds {} which column {column} forbids",
                    role.reference(),
                    forbidden.join(", ")
                ),
            ));
        }
    }
    None
}

#[derive(Clone, Copy)]
struct Shape {
    role_class: RoleClass,
    graph: Graph,
}

fn goal_rule(raw: &RawGoal, shapes: &[Shape]) -> Option<(String, &'static str, String)> {
    let schema_key = join(&raw.path, "input_schema");
    if let Err(why) = schema::check(&raw.input_schema, "") {
        return Some((schema_key, INVALID_GOAL_TEMPLATE, why));
    }
    if raw.input_schema.get("type").and_then(|t| t.as_str()) != Some("object") {
        return Some((schema_key, INVALID_GOAL_TEMPLATE, "the input of a Playbook is an object (type: object)".to_string()));
    }
    let mut ids = BTreeMap::new();
    for (i, node) in raw.nodes.iter().enumerate() {
        if ids.insert(node.id.as_str(), i).is_some() {
            return Some((join(&node.path, "id"), DUPLICATE_NAME, format!("node {:?} appears twice", node.id)));
        }
    }
    for (node, shape) in raw.nodes.iter().zip(shapes) {
        if shape.role_class != RoleClass::Worker {
            return Some((
                join(&node.path, "workflow"),
                INVALID_GOAL_TEMPLATE,
                "every Playbook node is a worker; a plugin cannot place an orchestrator".to_string(),
            ));
        }
    }
    for (node, shape) in raw.nodes.iter().zip(shapes) {
        for (k, dep) in node.depends_on.iter().enumerate() {
            let key = index(&join(&node.path, "depends_on"), k);
            match ids.get(dep.as_str()) {
                None => return Some((key, INVALID_GOAL_TEMPLATE, format!("{dep:?} is not a node of this goal"))),
                Some(&j) if raw.nodes[j].id == node.id => {
                    return Some((key, INVALID_GOAL_TEMPLATE, "a node cannot depend on itself".to_string()));
                }
                Some(&j) if shapes[j].graph != shape.graph => {
                    return Some((key, INVALID_GOAL_TEMPLATE, "depends_on stays within one graph".to_string()));
                }
                Some(_) => {}
            }
        }
    }
    let mut state = vec![0u8; raw.nodes.len()];
    fn visit(i: usize, raw: &RawGoal, ids: &BTreeMap<&str, usize>, state: &mut [u8]) -> bool {
        match state[i] {
            1 => return false,
            2 => return true,
            _ => {}
        }
        state[i] = 1;
        for dep in &raw.nodes[i].depends_on {
            if let Some(&j) = ids.get(dep.as_str())
                && !visit(j, raw, ids, state)
            {
                return false;
            }
        }
        state[i] = 2;
        true
    }
    for i in 0..raw.nodes.len() {
        if !visit(i, raw, &ids, &mut state) {
            return Some((join(&raw.path, "nodes"), INVALID_GOAL_TEMPLATE, "depends_on forms a cycle".to_string()));
        }
    }
    None
}

pub(crate) fn close(
    report: &mut Report<'_>,
    raw: &RawPlugin,
    files: &BTreeMap<String, Vec<u8>>,
    scope: &Scope<'_>,
) -> Option<Closed> {
    let before = report.errors.len();
    let owner = raw.owner.as_str();
    let roles: BTreeMap<&str, Role> = raw
        .roles
        .iter()
        .map(|r| (r.name.as_str(), own_role(owner, r)))
        .collect();
    for role in &raw.roles {
        check_role_files(report, role, files);
    }
    let mut workflows = BTreeMap::new();
    for workflow in &raw.workflows {
        let mut resolved = Vec::new();
        let mut refs_ok = true;
        for node in &workflow.chain {
            let key = join(&node.path, "role");
            let found = match split(&node.role, owner, scope, UNKNOWN_ROLE) {
                Ok(Side::Own(name)) => roles.get(name),
                Ok(Side::Official(name)) => scope.official.and_then(|o| o.roles.get(name)),
                Err((code, why)) => {
                    report.err(&key, code, why);
                    refs_ok = false;
                    continue;
                }
            };
            match found {
                Some(role) => resolved.push(role),
                None => {
                    report.err(&key, UNKNOWN_ROLE, format!("no role {:?}", node.role));
                    refs_ok = false;
                }
            }
        }
        if !refs_ok {
            continue;
        }
        if let Some((key, code, why)) = workflow_rule(workflow, &resolved) {
            report.err(&key, code, why);
            continue;
        }
        let template = WorkflowTemplate {
            owner: owner.to_string(),
            name: workflow.name.clone(),
            role_class: workflow.role_class,
            graph: workflow.graph,
            closing_mode: workflow.closing_mode,
            budget_exempt: workflow.budget_exempt,
            chain: workflow
                .chain
                .iter()
                .zip(&resolved)
                .map(|(node, role)| ChainNode {
                    node: node.node.clone(),
                    role: role.reference(),
                    rollback_to: node.rollback_to.clone(),
                    max_rounds: node.max_rounds,
                })
                .collect(),
        };
        workflows.insert(workflow.name.clone(), template);
    }
    let own_shapes: BTreeMap<&str, Shape> = raw
        .workflows
        .iter()
        .map(|w| {
            (
                w.name.as_str(),
                Shape {
                    role_class: w.role_class,
                    graph: w.graph,
                },
            )
        })
        .collect();
    let mut goals = BTreeMap::new();
    for goal in &raw.goals {
        let mut shapes = Vec::new();
        let mut targets = Vec::new();
        let mut refs_ok = true;
        for node in &goal.nodes {
            let key = join(&node.path, "workflow");
            let found = match split(&node.workflow, owner, scope, UNKNOWN_TEMPLATE) {
                Ok(Side::Own(name)) => own_shapes
                    .get(name)
                    .map(|shape| (*shape, TemplateRef::new(owner, name))),
                Ok(Side::Official(name)) => scope
                    .official
                    .and_then(|o| o.workflows.get(name))
                    .map(|w| {
                        (
                            Shape {
                                role_class: w.role_class,
                                graph: w.graph,
                            },
                            w.reference(),
                        )
                    }),
                Err((code, why)) => {
                    report.err(&key, code, why);
                    refs_ok = false;
                    continue;
                }
            };
            match found {
                Some((shape, target)) => {
                    shapes.push(shape);
                    targets.push(target);
                }
                None => {
                    report.err(&key, UNKNOWN_TEMPLATE, format!("no workflow template {:?}", node.workflow));
                    refs_ok = false;
                }
            }
        }
        if !refs_ok {
            continue;
        }
        if let Some((key, code, why)) = goal_rule(goal, &shapes) {
            report.err(&key, code, why);
            continue;
        }
        goals.insert(
            goal.name.clone(),
            GoalTemplate {
                owner: owner.to_string(),
                name: goal.name.clone(),
                input_schema: goal.input_schema.clone(),
                nodes: goal
                    .nodes
                    .iter()
                    .zip(targets)
                    .map(|(node, workflow)| GoalNode {
                        id: node.id.clone(),
                        workflow,
                        depends_on: node.depends_on.clone(),
                    })
                    .collect(),
            },
        );
    }
    if report.errors.len() != before {
        return None;
    }
    Some(Closed {
        roles: roles
            .into_iter()
            .map(|(name, role)| (name.to_string(), role))
            .collect(),
        workflows,
        goals,
        resources: raw.resources.clone(),
        ui: raw.ui.clone(),
    })
}
