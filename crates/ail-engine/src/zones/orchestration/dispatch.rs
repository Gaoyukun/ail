use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ail_config::{
    CONFIG_INVALID, Catalog, ChainNode, ClosingMode, Executor, Graph, Role, RoleClass, ScriptMode, TemplateRef,
    UNKNOWN_CLIENT, UNKNOWN_PROJECT, UNKNOWN_ROLE, UNKNOWN_TEMPLATE, WorkflowTemplate, valid_name,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::dispatch_rules::{self, NewNode, Tool};
use super::{
    Dispatch, EPIC, ModuleDispatch, OrchestrationReply, PLAYBOOK, QueryRow, STORY, closing, materialize, playbook, replace,
};
use replace::{Plan, Swap};
use crate::command::{Actor, Effect, Outcome, Reply};
use crate::engine::Ctx;
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{
    Launch, Note, Opening, Owner, PluginCopy, Refs, Settings, StartBy, acp_launch, new_id, open_placed, post, record,
};
use crate::zones::tools::machines::{MachineDir, Placement, others};

const SNAPSHOT_HEX: usize = 16;
const ENGINE: &str = "engine";
const STORY_INTENT: &str = "implement";
const EPIC_INTENT: &str = "architect";
const MODULE_INTENT: &str = "module-owner";
const STORY_LIMITS: (i64, i64) = (4, 8);
const EPIC_LIMITS: (i64, i64) = (20, 20);
const MODULE_LIMITS: (i64, i64) = (20, 20);

#[derive(Serialize)]
pub(super) struct NewGoal {
    pub(super) kind: String,
    pub(super) project: String,
    pub(super) title: String,
    pub(super) request: Option<String>,
    pub(super) template: Option<String>,
    pub(super) inputs: Option<Value>,
    pub(super) idempotency_key: Option<String>,
}

pub(super) struct Parent {
    pub(super) id: String,
    pub(super) class: String,
    pub(super) state: String,
    pub(super) module: Option<String>,
}

pub(super) struct Caller {
    pub(super) goal_id: String,
    pub(super) kind: String,
    pub(super) terminated: bool,
    pub(super) parent: Option<Parent>,
}

impl Caller {
    pub(super) fn scope(&self) -> Option<&str> {
        self.parent.as_ref().map(|parent| parent.id.as_str())
    }

    fn budget_module(&self) -> Option<&str> {
        self.parent
            .as_ref()
            .filter(|parent| parent.class == "module_owner")
            .and_then(|parent| parent.module.as_deref())
    }
}

pub(super) struct Runnable<'c> {
    pub(super) node: &'c ChainNode,
    pub(super) role: &'c Role,
    pub(super) launch: Launch,
    pub(super) client: String,
}

pub(super) struct NewWorkflow<'a> {
    pub(super) goal_id: &'a str,
    pub(super) project: &'a str,
    pub(super) parent: Option<&'a str>,
    pub(super) module_name: Option<&'a str>,
    pub(super) intent: &'a str,
    pub(super) template: &'a WorkflowTemplate,
    pub(super) scope: Option<&'a str>,
    pub(super) task_id: Option<&'a str>,
    pub(super) title: &'a str,
    pub(super) request: &'a str,
    pub(super) depends_on: &'a [String],
    pub(super) basis: &'a [String],
    pub(super) target_paths: &'a [String],
    pub(super) replaces: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphBudget {
    pub used: i64,
    pub limit: i64,
    pub remaining: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeBudget {
    pub scope_id: String,
    pub goal_id: String,
    pub module_name: Option<String>,
    pub explore: GraphBudget,
    pub execute: GraphBudget,
}

fn graph_budget(used: i64, limit: i64) -> GraphBudget {
    GraphBudget {
        used,
        limit,
        remaining: (limit - used).max(0),
    }
}

pub fn scope_budget(conn: &impl QueryRow, goal_id: &str, module_name: Option<&str>) -> Result<ScopeBudget, EngineError> {
    let module = module_name.unwrap_or("");
    let (scope_id, explore_limit, execute_limit): (String, i64, i64) = conn
        .query_row(
            "SELECT id, explore_limit, execute_limit FROM budget_scopes WHERE goal_id = ?1 AND module_name = ?2",
            params![goal_id, module],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("goal {goal_id} has no budget scope {module:?}")))?;
    let (explore_used, execute_used): (i64, i64) = conn.query_row(
        "SELECT COUNT(CASE WHEN graph = 'explore' THEN 1 END), COUNT(CASE WHEN graph = 'execute' THEN 1 END) \
         FROM workflows WHERE budget_scope_id = ?1",
        params![scope_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(ScopeBudget {
        scope_id,
        goal_id: goal_id.to_string(),
        module_name: module_name.map(str::to_string),
        explore: graph_budget(explore_used, explore_limit),
        execute: graph_budget(execute_used, execute_limit),
    })
}

pub(super) fn role_class_name(class: RoleClass) -> &'static str {
    match class {
        RoleClass::Worker => "worker",
        RoleClass::ModuleOwner => "module_owner",
        RoleClass::Architect => "architect",
    }
}

pub(super) fn graph_name(graph: Graph) -> &'static str {
    match graph {
        Graph::Explore => "explore",
        Graph::Execute => "execute",
    }
}

fn closing_name(mode: ClosingMode) -> &'static str {
    match mode {
        ClosingMode::GitArchive => "git_archive",
        ClosingMode::None => "none",
    }
}

fn snapshot_of(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256::new();
    for (path, bytes) in files {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .chars()
        .take(SNAPSHOT_HEX)
        .collect()
}

pub(super) fn catalog(ctx: &Ctx<'_>) -> Result<Arc<Catalog>, EngineError> {
    ctx.catalog
        .clone()
        .ok_or_else(|| EngineError::new(CONFIG_INVALID, "no configuration has been accepted yet"))
}

pub(super) fn resolve<'c>(catalog: &'c Catalog, project: &str, name: &str) -> Result<&'c WorkflowTemplate, EngineError> {
    catalog
        .resolve_intent(project, name)
        .map_err(|err| EngineError::new(&err.code, err.message))
}

pub(super) fn runnable(
    ctx: &Ctx<'_>,
    catalog: &Catalog,
    project: &str,
    template: &WorkflowTemplate,
) -> Result<(), EngineError> {
    if template.chain.is_empty() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("workflow template {} has no chain nodes", template.reference()),
        ));
    }
    for node in &template.chain {
        node_launch(ctx, catalog, project, node)?;
    }
    Ok(())
}

pub(super) fn frozen<'c>(catalog: &'c Catalog, workflow_id: &str, template: &str) -> Result<&'c WorkflowTemplate, EngineError> {
    let reference = TemplateRef::parse(template).ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("workflow {workflow_id} keeps template {template:?}, not owner/name"))
    })?;
    catalog
        .workflow(&reference)
        .ok_or_else(|| EngineError::new(UNKNOWN_TEMPLATE, format!("no workflow template {reference}")))
}

fn node_launch<'c>(
    ctx: &Ctx<'_>,
    catalog: &'c Catalog,
    project: &str,
    node: &'c ChainNode,
) -> Result<Runnable<'c>, EngineError> {
    let role = catalog
        .role(&node.role)
        .ok_or_else(|| EngineError::new(UNKNOWN_ROLE, format!("no role {}", node.role)))?;
    let (mut spec, plugin) = match &role.executor {
        Executor::Script { mode, argv, timeout_s } => {
            let files = catalog.plugin_files(&role.owner);
            let mode = match mode {
                ScriptMode::ExitCode => "exit_code",
                ScriptMode::ReportFile => "report_file",
            };
            (
                json!({ "mode": mode, "argv": argv, "timeout_ms": timeout_s * 1000 }),
                Some(PluginCopy {
                    plugin: role.owner.clone(),
                    snapshot: snapshot_of(&files),
                    files,
                }),
            )
        }
        Executor::Http { url, timeout_s } => (json!({ "mode": "http", "url": url, "timeout_ms": timeout_s * 1000 }), None),
        Executor::Llm { .. } => {
            let binding = catalog
                .resolve_binding(project, &node.role)
                .map_err(|err| EngineError::new(&err.code, err.message))?;
            let settings = Settings {
                mode: None,
                model: binding.model,
                thinking: binding.thinking,
            };
            return Ok(Runnable {
                node,
                role,
                launch: acp_launch(ctx, &binding.harness, settings)?,
                client: project_session_client(ctx, project, &node.role, binding.client_name)?,
            });
        }
    };
    if let Some(rollback_to) = &node.rollback_to {
        spec["rollback_to"] = json!(rollback_to);
    }
    Ok(Runnable {
        node,
        role,
        launch: Launch::Script { spec, plugin },
        client: project_session_client(ctx, project, &node.role, None)?,
    })
}

pub(crate) fn project_session_client(
    ctx: &Ctx<'_>,
    project: &str,
    _role: &TemplateRef,
    bound: Option<String>,
) -> Result<String, EngineError> {
    let home: String = ctx
        .tx
        .query_row("SELECT client FROM projects WHERE name = ?1", params![project], |row| row.get(0))
        .optional()?
        .ok_or_else(|| EngineError::new(UNKNOWN_PROJECT, format!("no project named {project}")))?;
    match bound {
        Some(bound) if bound != home => {
            let state: Option<String> = ctx
                .tx
                .query_row("SELECT state FROM clients WHERE name = ?1", params![bound], |row| row.get(0))
                .optional()?;
            if state.is_none_or(|s| s == "left") {
                return Err(EngineError::new(
                    UNKNOWN_CLIENT,
                    format!("no joined client named {bound}"),
                ));
            }
            Ok(bound)
        }
        _ => Ok(home),
    }
}

pub(super) fn router_session_client(
    ctx: &Ctx<'_>,
    project: &str,
    role: &TemplateRef,
    bound: Option<String>,
) -> Result<String, EngineError> {
    let home: String = ctx
        .tx
        .query_row("SELECT client FROM projects WHERE name = ?1", params![project], |row| row.get(0))
        .optional()?
        .ok_or_else(|| EngineError::new(UNKNOWN_PROJECT, format!("no project named {project}")))?;
    match bound {
        Some(bound) if bound != home => Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "role {role} is bound to client {bound}, but it works in project {project}, whose client is {home}; \
                 the Router runs only on the main repository's client"
            ),
        )),
        _ => Ok(home),
    }
}

pub(super) fn project_client(ctx: &Ctx<'_>, project: &str) -> Result<String, EngineError> {
    let (client, archived): (String, bool) = ctx
        .tx
        .query_row(
            "SELECT client, archived FROM projects WHERE name = ?1",
            params![project],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(UNKNOWN_PROJECT, format!("no project named {project}")))?;
    if archived {
        return Err(EngineError::new(INVALID_ARGUMENT, format!("project {project} is archived")));
    }
    Ok(client)
}

pub(super) fn insert_goal(ctx: &Ctx<'_>, kind: &str, title: &str, playbook: Option<(&str, &Value)>) -> Result<String, EngineError> {
    let goal_id = new_id(ctx, "goals", "g")?;
    ctx.tx.execute(
        "INSERT INTO goals (id, kind, title, state, playbook_template, playbook_inputs, created_at) \
         VALUES (?1, ?2, ?3, 'running', ?4, ?5, ?6)",
        params![
            goal_id,
            kind,
            title,
            playbook.map(|(template, _)| template),
            playbook.map(|(_, inputs)| inputs.to_string()),
            ctx.clock.now_ms()
        ],
    )?;
    Ok(goal_id)
}

fn ensure_scope(ctx: &Ctx<'_>, goal_id: &str, kind: &str, module: Option<&str>) -> Result<String, EngineError> {
    let module = module.unwrap_or("");
    let found: Option<String> = ctx
        .tx
        .query_row(
            "SELECT id FROM budget_scopes WHERE goal_id = ?1 AND module_name = ?2",
            params![goal_id, module],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    let (explore, execute) = match (module.is_empty(), kind) {
        (false, _) => MODULE_LIMITS,
        (true, STORY) => STORY_LIMITS,
        (true, EPIC) => EPIC_LIMITS,
        (true, other) => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("a {other} goal has no budget scopes; goal {goal_id}"),
            ));
        }
    };
    let id = format!("{goal_id}/{module}");
    ctx.tx.execute(
        "INSERT INTO budget_scopes (id, goal_id, module_name, explore_limit, execute_limit) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, goal_id, module, explore, execute],
    )?;
    Ok(id)
}

pub(super) fn insert_workflow(ctx: &Ctx<'_>, notes: &mut Vec<Note>, new: NewWorkflow<'_>) -> Result<String, EngineError> {
    let workflow_id = new_id(ctx, "workflows", "w")?;
    let template = new.template;
    let role_class = role_class_name(template.role_class);
    let graph = graph_name(template.graph);
    let closing_mode = closing_name(template.closing_mode);
    let normalized_paths = normalize_target_paths(new.target_paths)?;
    let verified = new.parent.is_none() || template.graph == Graph::Explore;
    closing::admit(
        ctx,
        template.closing_mode == ClosingMode::GitArchive,
        new.project,
        new.task_id,
        new.replaces,
    )?;
    ctx.tx.execute(
        "INSERT INTO workflows (id, goal_id, project, parent_workflow_id, role_class, module_name, graph, intent, template, \
         closing_mode, budget_exempt, budget_scope_id, task_id, title, request, state, created_at, replaces_workflow_id, verified, target_paths) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 'pending', ?16, ?17, ?18, ?19)",
        params![
            workflow_id,
            new.goal_id,
            new.project,
            new.parent,
            role_class,
            new.module_name,
            graph,
            new.intent,
            template.reference().to_string(),
            closing_mode,
            template.budget_exempt,
            new.scope,
            new.task_id,
            new.title,
            new.request,
            ctx.clock.now_ms(),
            new.replaces,
            verified,
            json!(normalized_paths).to_string(),
        ],
    )?;
    for (kind, peers) in [("depends_on", new.depends_on), ("basis", new.basis)] {
        for from in peers {
            ctx.tx.execute(
                "INSERT INTO workflow_edges (from_id, to_id, kind) VALUES (?1, ?2, ?3)",
                params![from, workflow_id, kind],
            )?;
        }
    }
    notes.push(Note::WorkflowCreated {
        workflow_id: workflow_id.clone(),
        role_class: role_class.to_string(),
        graph: graph.to_string(),
        budget_exempt: template.budget_exempt,
        module_name: new.module_name.map(str::to_string),
        parent_workflow_id: new.parent.map(str::to_string),
        basis: new.basis.to_vec(),
        closing_mode: closing_mode.to_string(),
    });
    record(
        ctx,
        "workflow.created",
        Refs {
            goal: Some(new.goal_id),
            project: Some(new.project),
            workflow: Some(&workflow_id),
            ..Refs::default()
        },
        &format!("workflow {workflow_id} ({}) from {}", new.intent, template.reference()),
        json!({
            "intent": new.intent,
            "template": template.reference().to_string(),
            "parent_workflow_id": new.parent,
            "budget_scope_id": new.scope,
            "depends_on": new.depends_on,
            "basis": new.basis,
            "replaces": new.replaces,
            "verified": verified,
        }),
    )?;
    Ok(workflow_id)
}

pub(super) fn normalize_target_paths(raw: &[String]) -> Result<Vec<String>, EngineError> {
    let mut out = BTreeSet::new();
    for entry in raw {
        let mut cleaned = entry.trim().replace('\\', "/");
        while let Some(stripped) = cleaned.strip_prefix("./") {
            cleaned = stripped.to_string();
        }
        cleaned = cleaned.trim_end_matches('/').to_string();
        if cleaned.is_empty()
            || cleaned.starts_with('/')
            || cleaned.contains(':')
            || cleaned.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("target_paths entry {entry:?} must be a clean repo-relative path"),
            ));
        }
        out.insert(cleaned);
    }
    Ok(out.into_iter().collect())
}

pub(super) fn paths_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|pa| {
        let pa_dir = format!("{pa}/");
        b.iter().any(|pb| {
            let pb_dir = format!("{pb}/");
            pa == pb || pa.starts_with(&pb_dir) || pb.starts_with(&pa_dir)
        })
    })
}

pub(super) fn target_paths_busy_on_conn(
    conn: &rusqlite::Connection,
    workflow_id: &str,
) -> Result<bool, EngineError> {
    let (project, raw): (String, String) = conn.query_row(
        "SELECT project, target_paths FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if raw == "[]" {
        return Ok(false);
    }
    let mine: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
    if mine.is_empty() {
        return Ok(false);
    }
    let active = conn
        .prepare(
            "SELECT target_paths FROM workflows w \
             WHERE w.project = ?1 AND w.id <> ?2 AND w.target_paths <> '[]' \
             AND w.state NOT IN ('done', 'terminated') \
             AND (w.state IN ('queued', 'running', 'waiting', 'blocked') \
                  OR EXISTS (SELECT 1 FROM sessions s WHERE s.workflow_id = w.id) \
                  OR EXISTS (SELECT 1 FROM worktrees t WHERE t.workflow_id = w.id AND t.state = 'active'))",
        )?
        .query_map(params![project, workflow_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(active.into_iter().any(|other_raw| {
        let other: Vec<String> = serde_json::from_str(&other_raw).unwrap_or_default();
        paths_overlap(&mine, &other)
    }))
}

pub(super) fn startable(ctx: &Ctx<'_>, workflow_id: &str) -> Result<bool, EngineError> {
    let deps_ready: bool = ctx.tx.query_row(
        "SELECT w.verified = 1 AND NOT EXISTS (SELECT 1 FROM workflow_edges e JOIN workflows p ON p.id = e.from_id \
                                               WHERE e.to_id = w.id AND e.kind = 'depends_on' AND p.state <> 'done') \
         FROM workflows w WHERE w.id = ?1",
        params![workflow_id],
        |row| row.get(0),
    )?;
    if !deps_ready {
        return Ok(false);
    }
    Ok(!target_paths_busy_on_conn(ctx.tx, workflow_id)?)
}

pub(super) fn start(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    workflow_id: &str,
    trigger: &str,
) -> Result<Option<String>, EngineError> {
    let session_id = match closing::ready(ctx, effects, workflow_id)? {
        true => Some(open_node(ctx, notes, effects, workflow_id, None, None)?),
        false => None,
    };
    materialize::settle(ctx, notes, effects, workflow_id, trigger, None)?;
    Ok(session_id)
}

fn remote_machines(ctx: &Ctx<'_>, client: &str, home: &str, worktree: Option<&str>) -> Option<Vec<MachineDir>> {
    let worktree = worktree?;
    if !ctx.online.iter().any(|machine| machine.name == home) {
        return None;
    }
    Some(
        ctx.online
            .iter()
            .filter(|machine| machine.name != client)
            .map(|machine| {
                if machine.name == home {
                    MachineDir {
                        name: machine.name.clone(),
                        cwd: worktree.to_string(),
                    }
                } else {
                    machine.clone()
                }
            })
            .collect(),
    )
}

pub(super) fn open_node(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    workflow_id: &str,
    node_id: Option<&str>,
    handoff: Option<&Value>,
) -> Result<String, EngineError> {
    let (goal_id, project, template, title, request): (String, String, String, String, String) = ctx.tx.query_row(
        "SELECT goal_id, project, template, title, request FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    )?;
    let catalog = catalog(ctx)?;
    let template = frozen(&catalog, workflow_id, &template)?;
    let node = match node_id {
        None => template.chain.first(),
        Some(id) => template.chain.iter().find(|node| node.node == id),
    }
    .ok_or_else(|| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("workflow {workflow_id} runs {}, which has no node {node_id:?}", template.reference()),
        )
    })?;
    let Runnable { node, role, launch, client } = node_launch(ctx, &catalog, &project, node)?;
    let home = project_client(ctx, &project)?;
    let model = matches!(launch, Launch::Acp { .. });
    let cwd = closing::node_dir(ctx, workflow_id)?;
    let placement = if client == home {
        Placement {
            cwd: cwd.clone(),
            machines: None,
        }
    } else {
        Placement {
            cwd: None,
            machines: remote_machines(ctx, &client, &home, cwd.as_deref()),
        }
    };
    let (session_id, effect) = open_placed(
        ctx,
        notes,
        Opening {
            owner: Owner::Workflow {
                workflow_id: workflow_id.to_string(),
                node_id: node.node.clone(),
            },
            role: node.role.to_string(),
            permissions: role.permissions.clone(),
            launch,
            client,
            project: cwd.is_none().then_some(project),
            goal_id: Some(goal_id),
        },
        placement,
    )?;
    effects.push(effect);
    if model {
        let instruction = json!({
            "text": request,
            "title": title,
            "workflow_id": workflow_id,
            "node_id": node.node,
        });
        post(ctx, notes, effects, &session_id, StartBy::WorkflowSend, ENGINE, &instruction)?;
        if let Some(handoff) = handoff {
            post(ctx, notes, effects, &session_id, StartBy::Revise, ENGINE, handoff)?;
        }
    }
    Ok(session_id)
}

pub(super) fn create_goal(ctx: &Ctx<'_>, actor: &Actor, goal: NewGoal) -> Result<Outcome, EngineError> {
    dispatch_rules::goal_manager(ctx, actor, "create a goal")?;
    let key = goal.idempotency_key.clone();
    dispatch_rules::idempotent(ctx, actor, "goal_create", key.as_deref(), json!(goal), || {
        if goal.title.trim().is_empty() {
            return Err(EngineError::new(INVALID_ARGUMENT, "a goal needs a non-blank title"));
        }
        match goal.kind.as_str() {
            PLAYBOOK => playbook::create(ctx, goal),
            STORY | EPIC => create_root(ctx, goal),
            other => Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("goal kind {other:?} is not Story, Epic or Playbook"),
            )),
        }
    })
}

fn create_root(ctx: &Ctx<'_>, goal: NewGoal) -> Result<Outcome, EngineError> {
    if goal.inputs.is_some() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("a {} goal takes a request, not inputs; only Playbook goals take inputs", goal.kind),
        ));
    }
    let catalog = catalog(ctx)?;
    let (want, default) = if goal.kind == STORY {
        (RoleClass::Worker, STORY_INTENT)
    } else {
        (RoleClass::Architect, EPIC_INTENT)
    };
    let intent = goal.template.as_deref().unwrap_or(default);
    let template = resolve(&catalog, &goal.project, intent)?;
    if template.role_class != want {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "a {} goal starts with a {} template, and {} is {}",
                goal.kind,
                role_class_name(want),
                template.reference(),
                role_class_name(template.role_class)
            ),
        ));
    }
    runnable(ctx, &catalog, &goal.project, template)?;
    project_client(ctx, &goal.project)?;
    let reference = template.reference().to_string();
    let title = goal.title;
    let request = goal.request.unwrap_or_else(|| title.clone());
    let goal_id = insert_goal(ctx, &goal.kind, &title, None)?;
    let mut notes = vec![Note::GoalCreated {
        goal_id: goal_id.clone(),
        kind: goal.kind.clone(),
        project: goal.project.clone(),
        template: reference.clone(),
        input_valid: true,
    }];
    record(
        ctx,
        "goal.created",
        Refs {
            goal: Some(&goal_id),
            project: Some(&goal.project),
            ..Refs::default()
        },
        &format!("{} goal {goal_id} from {reference}", goal.kind),
        json!({ "template": reference, "title": title, "request": request }),
    )?;
    let scope = ensure_scope(ctx, &goal_id, &goal.kind, None)?;
    let anchored = template.role_class != RoleClass::Architect && !template.budget_exempt;
    let workflow_id = insert_workflow(
        ctx,
        &mut notes,
        NewWorkflow {
            goal_id: &goal_id,
            project: &goal.project,
            parent: None,
            module_name: None,
            intent,
            template,
            scope: anchored.then_some(scope.as_str()),
            task_id: None,
            title: &title,
            request: &request,
            depends_on: &[],
            basis: &[],
            target_paths: &[],
            replaces: None,
        },
    )?;
    let mut effects = Vec::new();
    let session_id = start(ctx, &mut notes, &mut effects, &workflow_id, "created")?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::GoalCreated {
            goal_id,
            workflow_ids: vec![workflow_id],
            session_ids: session_id.into_iter().collect(),
            notes,
        }),
        effects,
    ))
}


fn caller(ctx: &Ctx<'_>, actor: &Actor, tool: Tool, goal_id: Option<&str>) -> Result<Caller, EngineError> {
    let Actor::Session(session_id) = actor else {
        return Err(EngineError::new(AUTHZ_DENIED, format!("{actor:?} cannot dispatch workflows; sessions do")));
    };
    let (owner, workflow_id): (String, Option<String>) = ctx
        .tx
        .query_row(
            "SELECT owner, workflow_id FROM sessions WHERE id = ?1",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no session {session_id}")))?;
    match (owner.as_str(), workflow_id) {
        ("workflow", Some(id)) => {
            let (goal, kind, terminated, class, state, module): (String, String, bool, String, String, Option<String>) =
                ctx.tx.query_row(
                    "SELECT w.goal_id, g.kind, g.explicitly_terminated, w.role_class, w.state, w.module_name \
                     FROM workflows w JOIN goals g ON g.id = w.goal_id WHERE w.id = ?1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
                )?;
            if let Some(named) = goal_id.filter(|named| *named != goal) {
                return Err(EngineError::new(
                    INVALID_ARGUMENT,
                    format!("session {session_id} dispatches inside goal {goal}, not {named}"),
                ));
            }
            Ok(Caller {
                goal_id: goal,
                kind,
                terminated,
                parent: Some(Parent { id, class, state, module }),
            })
        }
        ("server", None) if tool == Tool::Module => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {session_id} is the Router; module owners are dispatched by an Epic's architect"),
        )),
        ("server", None) => {
            let goal = goal_id.ok_or_else(|| {
                EngineError::new(INVALID_ARGUMENT, format!("server session {session_id} names the goal it dispatches into"))
            })?;
            let (kind, terminated): (String, bool) = ctx
                .tx
                .query_row(
                    "SELECT kind, explicitly_terminated FROM goals WHERE id = ?1",
                    params![goal],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no goal {goal}")))?;
            Ok(Caller {
                goal_id: goal.to_string(),
                kind,
                terminated,
                parent: None,
            })
        }
        (owner, _) => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {session_id} is owned by {owner}; workflow and server sessions dispatch"),
        )),
    }
}

pub(super) fn dispatched(
    ctx: &Ctx<'_>,
    mut notes: Vec<Note>,
    mut effects: Vec<Effect>,
    caller: &Caller,
    workflow_id: String,
    module: Option<&str>,
    budget_exempt: bool,
) -> Result<Outcome, EngineError> {
    let session_id = match startable(ctx, &workflow_id)? {
        true => start(ctx, &mut notes, &mut effects, &workflow_id, "created")?,
        false => {
            let trigger = format!("workflow {workflow_id} pending");
            if let Some(parent) = caller.scope() {
                materialize::settle(ctx, &mut notes, &mut effects, parent, &trigger, None)?;
            }
            materialize::settle_goal(ctx, &mut notes, &caller.goal_id, &trigger)?;
            None
        }
    };
    let state: String = ctx
        .tx
        .query_row("SELECT state FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?;
    let scope_budget = scope_budget(ctx.tx, &caller.goal_id, module)?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Dispatched {
            workflow_id,
            state,
            session_id,
            budget_exempt,
            scope_budget: Some(scope_budget),
            notes,
        }),
        effects,
    ))
}

pub(super) fn workflow_dispatch(ctx: &Ctx<'_>, actor: &Actor, request: Dispatch) -> Result<Outcome, EngineError> {
    let caller = caller(ctx, actor, Tool::Workflow, request.goal_id.as_deref())?;
    let key = request.idempotency_key.as_deref();
    dispatch_rules::idempotent(ctx, actor, "workflow_dispatch", key, json!(request), || {
        dispatch_worker(ctx, &caller, &request)
    })
    .map_err(|err| dispatch_rules::in_goal(err, &caller.goal_id))
}

pub(super) fn dispatch_worker(ctx: &Ctx<'_>, caller: &Caller, request: &Dispatch) -> Result<Outcome, EngineError> {
    dispatch_rules::admit(caller, Tool::Workflow)?;
    let catalog = catalog(ctx)?;
    let template = resolve(&catalog, &request.project, &request.template)?;
    if template.role_class != RoleClass::Worker {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "workflow_dispatch starts worker templates, and {} is {}",
                template.reference(),
                role_class_name(template.role_class)
            ),
        ));
    }
    runnable(ctx, &catalog, &request.project, template)?;
    project_client(ctx, &request.project)?;
    let module = caller.budget_module();
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let swap = match request.replaces.as_deref() {
        Some(replaces) => Some(replace::prepare(
            ctx,
            &mut notes,
            &mut effects,
            &Plan {
                replaces,
                goal_id: &caller.goal_id,
                scope: caller.scope(),
                role_class: RoleClass::Worker,
                module_name: None,
                graph: template.graph,
                project: &request.project,
                task_id: request.task_id.as_deref(),
                depends_on: &request.depends_on,
                adopt: false,
            },
        )?),
        None => None,
    };
    let task_id = request.task_id.as_deref().or(swap.as_ref().and_then(Swap::task_id));
    dispatch_rules::check(
        ctx,
        caller,
        &NewNode {
            project: &request.project,
            graph: template.graph,
            budget_exempt: template.budget_exempt,
            scope_module: module,
            module_name: None,
            task_id,
            depends_on: &request.depends_on,
            basis: &request.basis,
        },
    )?;
    let scope = match template.budget_exempt {
        true => None,
        false => Some(ensure_scope(ctx, &caller.goal_id, &caller.kind, module)?),
    };
    let workflow_id = insert_workflow(
        ctx,
        &mut notes,
        NewWorkflow {
            goal_id: &caller.goal_id,
            project: &request.project,
            parent: caller.scope(),
            module_name: None,
            intent: &request.template,
            template,
            scope: scope.as_deref(),
            task_id,
            title: &request.title,
            request: &request.request,
            depends_on: &request.depends_on,
            basis: &request.basis,
            target_paths: &request.target_paths,
            replaces: request.replaces.as_deref(),
        },
    )?;
    if let Some(swap) = &swap {
        replace::hand_over(ctx, &mut notes, swap, &workflow_id)?;
    }
    dispatched(ctx, notes, effects, caller, workflow_id, module, template.budget_exempt)
}

pub(super) fn module_dispatch(ctx: &Ctx<'_>, actor: &Actor, request: ModuleDispatch) -> Result<Outcome, EngineError> {
    let caller = caller(ctx, actor, Tool::Module, None)?;
    let key = request.idempotency_key.as_deref();
    dispatch_rules::idempotent(ctx, actor, "module_dispatch", key, json!(request), || {
        dispatch_module_owner(ctx, &caller, &request)
    })
    .map_err(|err| dispatch_rules::in_goal(err, &caller.goal_id))
}

pub(super) fn dispatch_module_owner(ctx: &Ctx<'_>, caller: &Caller, request: &ModuleDispatch) -> Result<Outcome, EngineError> {
    dispatch_rules::admit(caller, Tool::Module)?;
    if request.adopt_children.is_some() && request.replaces.is_none() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            "adopt_children goes with replaces; a new module owner without replaces has no children to adopt",
        ));
    }
    if !valid_name(&request.module_name) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("module name {:?} must be 1-64 letters, digits, '.', '_' or '-'", request.module_name),
        ));
    }
    let catalog = catalog(ctx)?;
    let intent = request.template.as_deref().unwrap_or(MODULE_INTENT);
    let template = resolve(&catalog, &request.project, intent)?;
    if template.role_class != RoleClass::ModuleOwner {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "module_dispatch starts module_owner templates, and {} is {}",
                template.reference(),
                role_class_name(template.role_class)
            ),
        ));
    }
    runnable(ctx, &catalog, &request.project, template)?;
    project_client(ctx, &request.project)?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let swap = match request.replaces.as_deref() {
        Some(replaces) => Some(replace::prepare(
            ctx,
            &mut notes,
            &mut effects,
            &Plan {
                replaces,
                goal_id: &caller.goal_id,
                scope: caller.scope(),
                role_class: RoleClass::ModuleOwner,
                module_name: Some(&request.module_name),
                graph: template.graph,
                project: &request.project,
                task_id: request.task_id.as_deref(),
                depends_on: &request.depends_on,
                adopt: request.adopt_children.unwrap_or(true),
            },
        )?),
        None => None,
    };
    let task_id = request.task_id.as_deref().or(swap.as_ref().and_then(Swap::task_id));
    dispatch_rules::check(
        ctx,
        caller,
        &NewNode {
            project: &request.project,
            graph: template.graph,
            budget_exempt: template.budget_exempt,
            scope_module: None,
            module_name: Some(&request.module_name),
            task_id,
            depends_on: &request.depends_on,
            basis: &request.basis,
        },
    )?;
    let scope = ensure_scope(ctx, &caller.goal_id, &caller.kind, None)?;
    ensure_scope(ctx, &caller.goal_id, &caller.kind, Some(&request.module_name))?;
    let workflow_id = insert_workflow(
        ctx,
        &mut notes,
        NewWorkflow {
            goal_id: &caller.goal_id,
            project: &request.project,
            parent: caller.scope(),
            module_name: Some(&request.module_name),
            intent,
            template,
            scope: Some(&scope),
            task_id,
            title: &request.title,
            request: &request.request,
            depends_on: &request.depends_on,
            basis: &request.basis,
            target_paths: &[],
            replaces: request.replaces.as_deref(),
        },
    )?;
    if let Some(swap) = &swap {
        replace::hand_over(ctx, &mut notes, swap, &workflow_id)?;
    }
    dispatched(ctx, notes, effects, caller, workflow_id, None, template.budget_exempt)
}

pub(crate) fn session_client_placement(
    ctx: &Ctx<'_>,
    workflow_id: &str,
    client: &str,
) -> Result<(Option<String>, String, Vec<MachineDir>), EngineError> {
    let project: String = ctx
        .tx
        .query_row("SELECT project FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?;
    let home = project_client(ctx, &project)?;
    let cwd = closing::node_dir(ctx, workflow_id)?;
    let (local_project, stored_cwd, placement) = if client == home {
        (
            cwd.is_none().then_some(project),
            cwd.clone().unwrap_or_default(),
            Placement { cwd, machines: None },
        )
    } else {
        (
            None,
            String::new(),
            Placement {
                cwd: None,
                machines: remote_machines(ctx, client, &home, cwd.as_deref()),
            },
        )
    };
    let machines = others(ctx, client, local_project.as_deref(), &placement)?;
    Ok((local_project, stored_cwd, machines))
}
