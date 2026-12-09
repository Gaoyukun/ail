use ail_config::{
    Column, HarnessDef, PERMISSION_FORBIDDEN, Permission, SCRIPT_ENGINE, UNKNOWN_CLIENT,
    UNKNOWN_HARNESS, UNKNOWN_PROJECT,
};
use ail_store::{LogBatch, SpanRow, TelemetryBatch};
use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::command::{Effect, EffectAction};
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::tools::machines::{MachineDir, Placement, others};

use super::idle::arm;
use super::inbox::{deliver, vacate};
use super::row::{
    Refs, SessionRow, attempt_id, int, new_id, open_turn, record, refs, set_alive, set_status, settle,
};
use super::task_state::TERMINATED;
use super::{NOT_FOUND, NewSession, Note, OpenedInfo, Owner, PluginCopy, SessionsEffect, Settings};

pub(crate) enum Launch {
    Acp { def: Value, name: String, settings: Settings },
    Script { spec: Value, plugin: Option<PluginCopy> },
}

pub(crate) struct Opening {
    pub(crate) owner: Owner,
    pub(crate) role: String,
    pub(crate) permissions: Vec<Permission>,
    pub(crate) launch: Launch,
    pub(crate) client: String,
    pub(crate) project: Option<String>,
    pub(crate) goal_id: Option<String>,
}

pub(super) fn harness_json(def: &HarnessDef) -> Result<Value, EngineError> {
    let spec = serde_json::to_value(def)
        .map_err(|e| EngineError::new(INVALID_ARGUMENT, format!("encode the harness definition {}: {e}", def.name)))?;
    Ok(json!({ "kind": "acp", "name": def.name, "spec": spec }))
}

pub(crate) fn acp_launch(ctx: &Ctx<'_>, harness: &str, settings: Settings) -> Result<Launch, EngineError> {
    let def = ctx
        .official
        .harness(harness)
        .ok_or_else(|| EngineError::new(UNKNOWN_HARNESS, format!("no harness named {harness:?}")))?;
    Ok(Launch::Acp {
        def: harness_json(def)?,
        name: def.name.clone(),
        settings,
    })
}

pub(crate) fn opening_of(ctx: &Ctx<'_>, new: NewSession) -> Result<Opening, EngineError> {
    let permissions = new
        .permissions
        .iter()
        .map(|name| {
            Permission::parse(name)
                .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("{name:?} is not a permission")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if new.harness == SCRIPT_ENGINE {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            "script-engine sessions come from the script roles of a workflow node",
        ));
    }
    let launch = acp_launch(ctx, &new.harness, new.settings)?;
    let (project, goal_id) = match &new.owner {
        Owner::Workflow { workflow_id, .. } => {
            let (project, goal_id): (String, String) = ctx
                .tx
                .query_row(
                    "SELECT project, goal_id FROM workflows WHERE id = ?1",
                    params![workflow_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no workflow {workflow_id}")))?;
            (Some(project), Some(goal_id))
        }
        _ => (new.project, None),
    };
    Ok(Opening {
        owner: new.owner,
        role: new.role,
        permissions,
        launch,
        client: new.client,
        project,
        goal_id,
    })
}

pub(crate) fn open_session(ctx: &Ctx<'_>, notes: &mut Vec<Note>, opening: Opening) -> Result<(String, Effect), EngineError> {
    open_placed(ctx, notes, opening, Placement::default())
}

pub(crate) fn open_placed(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    opening: Opening,
    placement: Placement,
) -> Result<(String, Effect), EngineError> {
    let (column, role_class, graph) = match &opening.owner {
        Owner::Workflow { workflow_id, .. } => {
            let (role_class, graph): (String, String) = ctx
                .tx
                .query_row(
                    "SELECT role_class, graph FROM workflows WHERE id = ?1",
                    params![workflow_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no workflow {workflow_id}")))?;
            let column = Column::parse(&role_class)
                .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("workflow {workflow_id} has role class {role_class:?}")))?;
            (column, Some(role_class), Some(graph))
        }
        Owner::Session { .. } => (Column::Session, None, None),
        Owner::Server => (Column::Server, None, None),
        Owner::User => (Column::User, None, None),
    };
    if let Some(permission) = opening.permissions.iter().find(|p| !p.allowed_in(column)) {
        return Err(EngineError::new(
            PERMISSION_FORBIDDEN,
            format!("permission {permission} is forbidden for {column} sessions"),
        )
        .with_details(json!({
            "owner": opening.owner.name(),
            "role_class": role_class,
            "column": column.name(),
            "permission": permission.name(),
        })));
    }
    let client_state: Option<String> = ctx
        .tx
        .query_row(
            "SELECT state FROM clients WHERE name = ?1",
            params![opening.client],
            |row| row.get(0),
        )
        .optional()?;
    if client_state.is_none_or(|state| state == "left") {
        return Err(EngineError::new(
            UNKNOWN_CLIENT,
            format!("no joined client named {}", opening.client),
        ));
    }
    let machines = others(ctx, &opening.client, opening.project.as_deref(), &placement)?;
    if let Some(project) = &opening.project {
        let known: Option<i64> = ctx
            .tx
            .query_row("SELECT 1 FROM projects WHERE name = ?1", params![project], |row| row.get(0))
            .optional()?;
        if known.is_none() {
            return Err(EngineError::new(UNKNOWN_PROJECT, format!("no project named {project}")));
        }
    }
    let local_project = match &opening.project {
        Some(project) if project_on_client(ctx, project, &opening.client)? => Some(project.clone()),
        _ => None,
    };
    let id = new_id(ctx, "sessions", "s")?;
    let names: Vec<String> = opening.permissions.iter().map(|p| p.name().to_string()).collect();
    let (harness, harness_def, interactive, settings, plugin) = match opening.launch {
        Launch::Acp { def, name, settings } => (name, def, true, settings, None),
        Launch::Script { spec, plugin } => (
            SCRIPT_ENGINE.to_string(),
            json!({ "kind": "script", "name": SCRIPT_ENGINE, "spec": spec }),
            false,
            Settings::default(),
            plugin,
        ),
    };
    let (workflow_id, node_id, parent) = match &opening.owner {
        Owner::Workflow { workflow_id, node_id } => (Some(workflow_id.as_str()), Some(node_id.as_str()), None),
        Owner::Session { parent_session_id } => (None, None, Some(parent_session_id.as_str())),
        Owner::Server | Owner::User => (None, None, None),
    };
    let schedulable = opening.owner != Owner::User;
    let task_state = workflow_id.map(|_| "active");
    ctx.tx.execute(
        "INSERT INTO sessions (id, owner, workflow_id, node_id, parent_session_id, goal_id, role, permissions, harness, \
         model, thinking, client, machine_set, interactive, project, cwd, status, schedulable, process_alive, task_state, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, '', 'running', ?16, 0, ?17, ?18)",
        params![
            id,
            opening.owner.name(),
            workflow_id,
            node_id,
            parent,
            opening.goal_id,
            opening.role,
            json!(names).to_string(),
            harness,
            settings.model,
            settings.thinking,
            opening.client,
            json!(machines).to_string(),
            interactive,
            opening.project,
            schedulable,
            task_state,
            ctx.clock.now_ms(),
        ],
    )?;
    record(
        ctx,
        "session.created",
        Refs {
            goal: opening.goal_id.as_deref(),
            project: opening.project.as_deref(),
            workflow: workflow_id,
            session: Some(&id),
            client: Some(&opening.client),
        },
        &format!("session {id} ({}) on {} with {harness}", opening.owner.name(), opening.client),
        json!({ "role": opening.role, "permissions": names, "interactive": interactive }),
    )?;
    notes.push(Note::SessionCreated {
        session_id: id.clone(),
        owner: opening.owner.name().to_string(),
        role_class,
        graph,
        permissions: names.clone(),
        schedulable,
        task_state: task_state.map(str::to_string),
        harness: harness.clone(),
        client: opening.client.clone(),
    });
    let effect = Effect {
        id: format!("fx_open_{id}"),
        client: opening.client,
        action: EffectAction::Sessions(SessionsEffect::Open {
            session_id: id.clone(),
            harness: harness_def,
            settings,
            project: local_project,
            cwd: placement.cwd,
            permissions: names,
            machines,
            plugin,
            resume: None,
        }),
    };
    Ok((id, effect))
}

pub(super) fn opened_session(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    opened: OpenedInfo,
) -> Result<Option<String>, EngineError> {
    if s.status != "running" || open_turn(ctx, &s.id)?.is_some() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} is not opening (status {})", s.id, s.status),
        ));
    }
    if opened.interactive != s.interactive {
        let message = format!(
            "the adapter of {} opened an interactive = {} session, but the session was created interactive = {}",
            s.harness, opened.interactive, s.interactive
        );
        open_failed(ctx, notes, effects, s, "BOOT_FAILED", &message)?;
        return Ok(None);
    }
    ctx.tx.execute(
        "UPDATE sessions SET cwd = ?2, external_session_id = NULLIF(?3, ''), configs = ?4 WHERE id = ?1",
        params![s.id, opened.cwd, opened.external_session_id, json!(opened.configs).to_string()],
    )?;
    set_alive(ctx, notes, s, opened.process_alive, "opened")?;
    record(
        ctx,
        "session.opened",
        refs(s),
        &format!("session {} opened in {}", s.id, opened.cwd),
        json!({ "boot_duration_ms": opened.boot_duration_ms }),
    )?;
    let now = ctx.clock.now_ms();
    let boot = int(opened.boot_duration_ms, "boot_duration_ms")?;
    appends.push(LogBatch::Telemetry(TelemetryBatch {
        spans: vec![SpanRow {
            session_id: s.id.clone(),
            goal_id: s.goal_id.clone(),
            workflow_id: s.workflow_id.clone(),
            kind: "harness_boot".to_string(),
            name: Some(s.harness.clone()),
            precision: "exact".to_string(),
            started_at_ms: now - boot,
            duration_ms: boot,
            ended_at_ms: now,
            outcome: "ok".to_string(),
            ..SpanRow::default()
        }],
        points: Vec::new(),
    }));
    set_status(ctx, notes, s, "ready", None, "opened")?;
    vacate(ctx, notes, effects, s)?;
    if s.task_state.as_deref() == Some(TERMINATED) {
        arm(ctx, &s.id)?;
        return Ok(None);
    }
    let turn_id = deliver(ctx, notes, effects, &s.id)?;
    arm(ctx, &s.id)?;
    settle(ctx, notes, effects, s, "opened", None)?;
    Ok(turn_id)
}

pub(super) fn open_failed(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    code: &str,
    message: &str,
) -> Result<(), EngineError> {
    let error = format!("{code}: {message}");
    set_status(ctx, notes, s, "failed", Some(&error), "open_failed")?;
    record(
        ctx,
        "session.open_failed",
        refs(s),
        &format!("session {} did not open", s.id),
        json!({ "code": code, "message": message }),
    )?;
    vacate(ctx, notes, effects, s)?;
    if s.external_session_id.is_some() {
        resume_required(ctx, notes, s, &error)?;
    }
    settle(ctx, notes, effects, s, "open_failed", None)
}

pub(super) struct ReopenLocation {
    pub(super) project: Option<String>,
    pub(super) cwd: Option<String>,
    pub(super) former_cwd: Option<String>,
}

pub(super) fn project_on_client(ctx: &Ctx<'_>, project: &str, client: &str) -> Result<bool, EngineError> {
    let home: Option<String> = ctx
        .tx
        .query_row("SELECT client FROM projects WHERE name = ?1", params![project], |row| row.get(0))
        .optional()?;
    Ok(home.as_deref() == Some(client))
}

pub(super) fn reopen_location(ctx: &Ctx<'_>, s: &SessionRow, stored_cwd: String) -> Result<ReopenLocation, EngineError> {
    if let Some(project) = &s.project
        && project_on_client(ctx, project, &s.client)?
    {
        return Ok(ReopenLocation {
            project: Some(project.clone()),
            cwd: None,
            former_cwd: None,
        });
    }
    if let Some(workflow_id) = &s.workflow_id {
        let active_worktree: bool = ctx.tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM worktrees WHERE workflow_id = ?1 AND state = 'active')",
            params![workflow_id],
            |row| row.get(0),
        )?;
        if !active_worktree {
            let project: String = ctx
                .tx
                .query_row("SELECT project FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?;
            if project_on_client(ctx, &project, &s.client)? {
                return Ok(ReopenLocation {
                    project: Some(project),
                    cwd: None,
                    former_cwd: Some(stored_cwd),
                });
            }
        }
    }
    Ok(ReopenLocation {
        project: None,
        cwd: (!stored_cwd.is_empty()).then_some(stored_cwd),
        former_cwd: None,
    })
}

pub(super) fn cold_start(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    let Some(external) = &s.external_session_id else {
        let reason = format!("session {} has no external_session_id to resume its harness session from", s.id);
        set_status(ctx, notes, s, "failed", Some(&reason), "resume_required")?;
        resume_required(ctx, notes, s, &reason)?;
        return settle(ctx, notes, effects, s, "resume_required", None);
    };
    let effect_id = attempt_id(ctx, s, "open", "session.cold_start")?;
    let (effect, location) = cold_open(ctx, s, external, effect_id.clone())?;
    set_status(ctx, notes, s, "running", None, "cold_start")?;
    let mut detail = json!({ "effect_id": effect_id, "external_session_id": external });
    if let (Some(project), Some(former_cwd)) = (location.project, location.former_cwd) {
        detail["reopened_project"] = json!(project);
        detail["former_cwd"] = json!(former_cwd);
    }
    record(
        ctx,
        "session.cold_start",
        refs(s),
        &format!("session {} resumes {external}", s.id),
        detail,
    )?;
    effects.push(effect);
    Ok(())
}

pub(super) fn resend_cold_start(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow, effect_id: String) -> Result<(), EngineError> {
    let external = s.external_session_id.as_deref().ok_or_else(|| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} has a cold start {effect_id} in flight but no external_session_id", s.id),
        )
    })?;
    let (effect, _) = cold_open(ctx, s, external, effect_id)?;
    effects.push(effect);
    Ok(())
}

fn cold_open(ctx: &Ctx<'_>, s: &SessionRow, external: &str, effect_id: String) -> Result<(Effect, ReopenLocation), EngineError> {
    let def = ctx
        .official
        .harness(&s.harness)
        .ok_or_else(|| EngineError::new(UNKNOWN_HARNESS, format!("session {} runs an unknown harness {:?}", s.id, s.harness)))?;
    let (permissions, machines, cwd): (String, String, String) = ctx.tx.query_row(
        "SELECT permissions, machine_set, cwd FROM sessions WHERE id = ?1",
        params![s.id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let settings = current_settings(ctx, s)?;
    let permissions: Vec<String> = stored(s, "permissions", &permissions)?;
    let machines: Vec<MachineDir> = stored(s, "machine_set", &machines)?;
    let location = reopen_location(ctx, s, cwd)?;
    let effect = Effect {
        id: effect_id,
        client: s.client.clone(),
        action: EffectAction::Sessions(SessionsEffect::Open {
            session_id: s.id.clone(),
            harness: harness_json(def)?,
            settings,
            project: location.project.clone(),
            cwd: location.cwd.clone(),
            permissions,
            machines,
            plugin: None,
            resume: Some(external.to_string()),
        }),
    };
    Ok((effect, location))
}

fn stored<T: DeserializeOwned>(s: &SessionRow, what: &str, text: &str) -> Result<T, EngineError> {
    serde_json::from_str(text)
        .map_err(|e| EngineError::new(INVALID_ARGUMENT, format!("session {} keeps {what} that do not parse: {e}: {text}", s.id)))
}

pub(super) fn current_settings(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Settings, EngineError> {
    let (model, thinking, configs): (Option<String>, Option<String>, String) = ctx.tx.query_row(
        "SELECT model, thinking, configs FROM sessions WHERE id = ?1",
        params![s.id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    resume_settings(s, &stored(s, "configs", &configs)?, Settings { mode: None, model, thinking })
}

fn resume_settings(s: &SessionRow, configs: &Value, created: Settings) -> Result<Settings, EngineError> {
    let entries = configs
        .as_array()
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("the configs of session {} are not a list", s.id)))?;
    if entries.is_empty() {
        return Ok(created);
    }
    let current = |category: &str| -> Result<Option<String>, EngineError> {
        entries
            .iter()
            .find(|entry| entry["category"] == category)
            .map(|entry| {
                entry["current"].as_str().map(str::to_string).ok_or_else(|| {
                    EngineError::new(
                        INVALID_ARGUMENT,
                        format!("the {category} config of session {} has no current value: {entry}", s.id),
                    )
                })
            })
            .transpose()
    };
    Ok(Settings {
        mode: current("mode")?,
        model: current("model")?,
        thinking: current("thought_level")?,
    })
}

pub(super) fn resume_required(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, reason: &str) -> Result<(), EngineError> {
    notes.push(Note::ResumeRequired {
        session_id: s.id.clone(),
        reason: reason.to_string(),
    });
    record(
        ctx,
        "session.resume_required",
        refs(s),
        &format!("session {} could not resume", s.id),
        json!({ "reason": reason }),
    )
}
