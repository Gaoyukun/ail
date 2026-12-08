use ail_store::ReadConn;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::command::{Actor, Effect, EffectAction, Outcome, Reply};
use crate::engine::{Ctx, Ticked};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{self, Note};
use crate::zones::tools::resources;
use crate::zones::tools::{ToolsEffect, ToolsReply};

pub const JOB_LOGS_DIR: &str = "job-logs";
pub const JOB_ENDED: &str = "JOB_ENDED";
pub const JOB_WAKE_MAX_BYTES: usize = 16 * 1024;
pub const COMMAND_SUMMARY_CHARS: usize = 200;
pub const JOB_SILENT_MS: i64 = 30 * 60 * 1000;
const KILLED_BY_JOB_KILL: &str = "job kill";
const KILLED_BY_TERMINATE: &str = "terminate";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Exited,
    Killed,
    Lost,
}

impl JobState {
    fn name(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Exited => "exited",
            JobState::Killed => "killed",
            JobState::Lost => "lost",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobsCommand {
    Started {
        job_id: String,
        session_id: String,
        call_id: String,
        command: String,
        resource: Option<String>,
        state: JobState,
        created_at: i64,
    },
    Output {
        job_id: String,
        offset: u64,
        len: u64,
    },
    Ended {
        job_id: String,
        state: JobState,
        exit_code: Option<i32>,
        ended_at: i64,
        notify: bool,
        log_tail: String,
    },
    Kill {
        job_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobsReply {
    Recorded {
        session_id: Option<String>,
        changed: bool,
        notes: Vec<Note>,
    },
    Output(Option<LogWrite>),
    Killing {
        session_id: Option<String>,
        dequeued: bool,
        notes: Vec<Note>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogWrite {
    pub log_path: String,
    pub at: u64,
    pub skip: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobsEffect {
    Kill { job_id: String, session_id: String },
}

const ROW: &str = "SELECT id, session_id, client, command, resource, state, log_path, log_bytes FROM background_jobs";

struct Row {
    id: String,
    session_id: Option<String>,
    client: String,
    command: String,
    resource: Option<String>,
    state: String,
    log_path: String,
    log_bytes: i64,
}

impl Row {
    fn active(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "running")
    }
}

pub(super) fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: JobsCommand) -> Result<Outcome, EngineError> {
    let mut effects = Vec::new();
    let reply = match (actor, command) {
        (Actor::Human, JobsCommand::Kill { job_id }) => kill(ctx, &mut effects, &job_id)?,
        (actor @ (Actor::Session(_) | Actor::Plugin(_) | Actor::Engine), JobsCommand::Kill { .. }) => {
            return Err(EngineError::new(
                AUTHZ_DENIED,
                format!("{actor:?} cannot kill a job from the control plane; only a person does"),
            ));
        }
        (Actor::Client(client), command) => match command {
            JobsCommand::Started {
                job_id,
                session_id,
                call_id,
                command,
                resource,
                state,
                created_at,
            } => started(ctx, &client, job_id, session_id, call_id, command, resource, state, created_at)?,
            JobsCommand::Output { job_id, offset, len } => output(ctx, &client, &job_id, offset, len)?,
            JobsCommand::Ended {
                job_id,
                state,
                exit_code,
                ended_at,
                notify,
                log_tail,
            } => ended(ctx, &mut effects, &client, &job_id, state, exit_code, ended_at, notify, log_tail)?,
            JobsCommand::Kill { .. } => {
                return Err(EngineError::new(
                    AUTHZ_DENIED,
                    format!("client {client} cannot kill a job from the control plane; only a person does"),
                ));
            }
        },
        (actor, _) => {
            return Err(EngineError::new(
                AUTHZ_DENIED,
                format!("{actor:?} cannot report a background job; only its client does"),
            ));
        }
    };
    Ok(Outcome::with_effects(Reply::Tools(ToolsReply::Jobs(reply)), effects))
}

#[allow(clippy::too_many_arguments)]
fn started(
    ctx: &mut Ctx<'_>,
    client: &str,
    job_id: String,
    session_id: String,
    call_id: String,
    command: String,
    resource: Option<String>,
    state: JobState,
    created_at: i64,
) -> Result<JobsReply, EngineError> {
    let started_at = match state {
        JobState::Queued if resource.is_some() => None,
        JobState::Running => Some(created_at),
        other => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!(
                    "job {job_id} cannot start as {} {}",
                    other.name(),
                    resource.map_or("without a resource".to_string(), |resource| format!("for {resource}"))
                ),
            ));
        }
    };
    if let Some(row) = find(ctx, &job_id)? {
        owned(&row, client, &job_id)?;
        return Ok(JobsReply::Recorded {
            session_id: row.session_id,
            changed: false,
            notes: Vec::new(),
        });
    }
    ctx.tx.execute(
        "INSERT INTO background_jobs (id, session_id, client, call_id, command, resource, state, log_path, \
         log_bytes, created_at, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10)",
        params![
            job_id,
            session_id,
            client,
            call_id,
            command,
            resource,
            state.name(),
            format!("{JOB_LOGS_DIR}/{job_id}.log"),
            created_at,
            started_at
        ],
    )?;
    Ok(JobsReply::Recorded {
        session_id: Some(session_id),
        changed: true,
        notes: Vec::new(),
    })
}

fn output(ctx: &mut Ctx<'_>, client: &str, job_id: &str, offset: u64, len: u64) -> Result<JobsReply, EngineError> {
    let row = find(ctx, job_id)?.ok_or_else(|| EngineError::new(NOT_FOUND, format!("no background job {job_id}")))?;
    owned(&row, client, job_id)?;
    let have = u64::try_from(row.log_bytes).expect("log_bytes is checked non-negative");
    if offset > have {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("output of job {job_id} at byte {offset} leaves a gap after the {have} bytes recorded"),
        ));
    }
    let end = offset + len;
    if end <= have {
        return Ok(JobsReply::Output(None));
    }
    let log_bytes = i64::try_from(end)
        .map_err(|_| EngineError::new(INVALID_ARGUMENT, format!("job {job_id} log reaches {end} bytes")))?;
    ctx.tx.execute(
        "UPDATE background_jobs SET log_bytes = ?2, last_output_at = ?3, silent_alert_at = NULL WHERE id = ?1",
        params![job_id, log_bytes, ctx.clock.now_ms()],
    )?;
    Ok(JobsReply::Output(Some(LogWrite {
        log_path: row.log_path,
        at: have,
        skip: have - offset,
    })))
}

const SILENT: &str = "FROM background_jobs WHERE state = 'running' AND silent_alert_at IS NULL AND session_id IS NOT NULL";

pub(super) fn tick(ctx: &Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let now = ctx.clock.now_ms();
    let due = ctx
        .tx
        .prepare(&format!(
            "SELECT id, session_id, client, command, log_path, COALESCE(last_output_at, started_at) {SILENT} \
             AND COALESCE(last_output_at, started_at) + ?1 <= ?2 ORDER BY id"
        ))?
        .query_map(params![JOB_SILENT_MS, now], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (job_id, session_id, client, command, log_path, since) in due {
        ctx.tx.execute(
            "UPDATE background_jobs SET silent_alert_at = ?2 WHERE id = ?1",
            params![job_id, now],
        )?;
        let silent_ms = now - since;
        let command: String = command.chars().take(COMMAND_SUMMARY_CHARS).collect();
        let body = json!({
            "text": format!(
                "Background job {job_id} on {client} is still running but has written no output for {} minutes. \
                 Check whether it is stuck: read its log {log_path}, and stop it if it hangs. Command: {command}",
                silent_ms / 60_000
            ),
            "job_id": job_id,
            "client": client,
            "command": command,
            "log_path": log_path,
            "silent_ms": silent_ms,
        });
        if sessions::post_wake(ctx, &mut ticked.notes, &mut ticked.effects, &session_id, &body)? {
            ticked.notes.push(Note::JobSilentAlert {
                job_id,
                session_id,
                silent_ms,
            });
        }
    }
    Ok(())
}

pub(super) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(conn.query_row(
        &format!("SELECT MIN(COALESCE(last_output_at, started_at)) + ?1 {SILENT}"),
        params![JOB_SILENT_MS],
        |row| row.get(0),
    )?)
}

#[allow(clippy::too_many_arguments)]
fn ended(
    ctx: &mut Ctx<'_>,
    effects: &mut Vec<Effect>,
    client: &str,
    job_id: &str,
    state: JobState,
    exit_code: Option<i32>,
    ended_at: i64,
    notify: bool,
    log_tail: String,
) -> Result<JobsReply, EngineError> {
    if matches!(state, JobState::Queued | JobState::Running) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("job {job_id} cannot end as {}", state.name()),
        ));
    }
    let row = find(ctx, job_id)?.ok_or_else(|| EngineError::new(NOT_FOUND, format!("no background job {job_id}")))?;
    owned(&row, client, job_id)?;
    let mut notes = Vec::new();
    if !row.active() {
        return Ok(JobsReply::Recorded {
            session_id: row.session_id,
            changed: false,
            notes,
        });
    }
    ctx.tx.execute(
        "UPDATE background_jobs SET state = ?2, exit_code = ?3, ended_at = MAX(?4, created_at) WHERE id = ?1",
        params![job_id, state.name(), exit_code, ended_at],
    )?;
    if let Some(resource) = &row.resource {
        if row.state == "queued" {
            let reason = match state {
                JobState::Killed => KILLED_BY_JOB_KILL,
                other => other.name(),
            };
            resources::cancelled(&mut notes, resource, client, row.session_id.as_deref(), reason);
        }
        resources::admit(ctx, &mut notes, effects, resource, client)?;
    }
    if notify {
        wake(ctx, &mut notes, effects, &row, state, exit_code, log_tail)?;
    }
    Ok(JobsReply::Recorded {
        session_id: row.session_id,
        changed: true,
        notes,
    })
}

fn wake(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    row: &Row,
    state: JobState,
    exit_code: Option<i32>,
    log_tail: String,
) -> Result<(), EngineError> {
    let Some(session_id) = &row.session_id else {
        return Ok(());
    };
    sessions::post_wake(ctx, notes, effects, session_id, &wake_body(row, state, exit_code, log_tail))?;
    Ok(())
}

fn wake_body(row: &Row, state: JobState, exit_code: Option<i32>, mut log_tail: String) -> Value {
    let command: String = row.command.chars().take(COMMAND_SUMMARY_CHARS).collect();
    let how = match exit_code {
        Some(code) => format!("{} with exit code {code}", state.name()),
        None => state.name().to_string(),
    };
    let text = format!("Background job {} on {} ended: {how}. Command: {command}", row.id, row.client);
    loop {
        let body = json!({
            "text": text,
            "job_id": row.id,
            "client": row.client,
            "command": command,
            "resource": row.resource,
            "state": state.name(),
            "exit_code": exit_code,
            "log_path": row.log_path,
            "log_tail": log_tail,
        });
        let excess = body.to_string().len().saturating_sub(JOB_WAKE_MAX_BYTES);
        if excess == 0 {
            return body;
        }
        assert!(
            !log_tail.is_empty(),
            "the wake for job {} exceeds {JOB_WAKE_MAX_BYTES} bytes without any log tail",
            row.id
        );
        let mut cut = excess.min(log_tail.len());
        while !log_tail.is_char_boundary(cut) {
            cut += 1;
        }
        log_tail.drain(..cut);
    }
}

fn kill(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, job_id: &str) -> Result<JobsReply, EngineError> {
    let row = find(ctx, job_id)?.ok_or_else(|| EngineError::new(NOT_FOUND, format!("no background job {job_id}")))?;
    if !row.active() {
        return Err(EngineError::new(
            JOB_ENDED,
            format!("job {job_id} already ended as {}", row.state),
        ));
    }
    let mut notes = Vec::new();
    stop(ctx, &mut notes, effects, &row, KILLED_BY_JOB_KILL)?;
    Ok(JobsReply::Killing {
        dequeued: row.state == "queued",
        session_id: row.session_id,
        notes,
    })
}

pub(crate) fn stop_session(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
) -> Result<(), EngineError> {
    let active = ctx
        .tx
        .prepare(&format!(
            "{ROW} WHERE session_id = ?1 AND state IN ('queued', 'running') ORDER BY id"
        ))?
        .query_map(params![session_id], row_of)?
        .collect::<Result<Vec<_>, _>>()?;
    for row in &active {
        stop(ctx, notes, effects, row, KILLED_BY_TERMINATE)?;
    }
    Ok(())
}

fn stop(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, row: &Row, reason: &str) -> Result<(), EngineError> {
    let now = ctx.clock.now_ms();
    if row.state == "queued" {
        ctx.tx.execute(
            "UPDATE background_jobs SET state = 'killed', ended_at = MAX(?2, created_at) WHERE id = ?1",
            params![row.id, now],
        )?;
        if let Some(resource) = &row.resource {
            resources::cancelled(notes, resource, &row.client, row.session_id.as_deref(), reason);
            resources::admit(ctx, notes, effects, resource, &row.client)?;
        }
        wake(ctx, notes, effects, row, JobState::Killed, None, String::new())?;
    }
    effects.push(Effect {
        id: format!("fx_job_kill_{}_{now}", row.id),
        client: row.client.clone(),
        action: EffectAction::Tools(ToolsEffect::Jobs(JobsEffect::Kill {
            job_id: row.id.clone(),
            session_id: row.session_id.clone().unwrap_or_default(),
        })),
    });
    Ok(())
}

fn row_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: row.get(0)?,
        session_id: row.get(1)?,
        client: row.get(2)?,
        command: row.get(3)?,
        resource: row.get(4)?,
        state: row.get(5)?,
        log_path: row.get(6)?,
        log_bytes: row.get(7)?,
    })
}

fn find(ctx: &Ctx<'_>, job_id: &str) -> Result<Option<Row>, EngineError> {
    Ok(ctx
        .tx
        .query_row(&format!("{ROW} WHERE id = ?1"), params![job_id], row_of)
        .optional()?)
}

fn owned(row: &Row, client: &str, job_id: &str) -> Result<(), EngineError> {
    if row.client != client {
        return Err(EngineError::new(
            AUTHZ_DENIED,
            format!("job {job_id} runs on {}, not {client}", row.client),
        ));
    }
    Ok(())
}