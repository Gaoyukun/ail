use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;

use ail_engine::zones::sessions::Note;
use ail_engine::zones::tools::jobs::{JOB_ENDED, JOB_WAKE_MAX_BYTES, JobState, JobsCommand, JobsEffect, JobsReply, LogWrite};
use ail_engine::zones::tools::{ToolsCommand, ToolsReply};
use ail_engine::{Actor, Command, EngineError, Reply};
use ail_proto::fam::tool::{self as wire, JobEnded, JobKill, JobOutput, JobStarted};
use ail_proto::{ErrBody, Msg, ProtoError};
use ail_store::{HotDb, StoreError};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;

use crate::hub::{Hub, now_ms};
use crate::push::ChangeKind;
use crate::zones::{Messages, Receive, announce_reply};

use super::resources;

pub(super) fn messages() -> Messages {
    vec![
        (("tool", "job_started"), Receive::Oneway(started)),
        (("tool", "job_output"), Receive::Oneway(output)),
        (("tool", "job_ended"), Receive::Oneway(ended)),
    ]
}

pub(super) fn run_effect(hub: &Arc<Hub>, id: String, client: String, effect: JobsEffect) {
    let JobsEffect::Kill { job_id, session_id } = effect;
    resources::abandon(
        hub,
        &client,
        &job_id,
        ErrBody::new(JOB_ENDED, format!("job {job_id} was killed while it waited for its resource")),
    );
    let task = hub.clone();
    hub.spawn(async move {
        let body = JobKill {
            effect_id: id,
            job_id: job_id.clone(),
            session_id: session_id.clone(),
        };
        let sent = match Msg::new("tool", "job_kill", &body) {
            Ok(msg) => tokio::select! {
                () = task.stopped() => return,
                answer = task.request(&client, msg) => answer.map(drop),
            },
            Err(err) => Err(err),
        };
        if let Err(err) = sent {
            tracing::warn!(
                event = "session.effect_failed",
                instance = %task.instance(),
                client = %client,
                session_id = %session_id,
                effect = %format!("job_kill {job_id}"),
                code = %err.code,
                detail = %err.message,
            );
        }
    });
}

pub(super) fn notes(reply: &JobsReply) -> &[Note] {
    match reply {
        JobsReply::Recorded { notes, .. } | JobsReply::Killing { notes, .. } => notes,
        JobsReply::Output(_) => &[],
    }
}

fn started(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let Some(body) = parse::<JobStarted>(hub, client, &msg) else {
        return;
    };
    let Some(created_at) = since(hub, client, &msg, body.age_ms) else {
        return;
    };
    let job_id = body.job_id.clone();
    let command = JobsCommand::Started {
        created_at,
        job_id: body.job_id,
        session_id: body.session_id,
        call_id: body.call_id,
        command: body.command,
        resource: body.resource,
        state: state(body.state),
    };
    let task = hub.clone();
    let client = client.to_string();
    hub.in_order(async move { record(&task, &client, &job_id, command).await });
}

fn ended(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let Some(body) = parse::<JobEnded>(hub, client, &msg) else {
        return;
    };
    let Some(ended_at) = since(hub, client, &msg, body.age_ms) else {
        return;
    };
    let task = hub.clone();
    let client = client.to_string();
    hub.in_order(async move {
        let log_tail = match body.notify {
            true => tail_of(&task, &client, &body.job_id).await,
            false => String::new(),
        };
        let command = JobsCommand::Ended {
            ended_at,
            job_id: body.job_id.clone(),
            state: state(body.state),
            exit_code: body.exit_code,
            notify: body.notify,
            log_tail,
        };
        record(&task, &client, &body.job_id, command).await;
        task.acquiring().remove(&body.job_id);
    });
}

async fn tail_of(hub: &Arc<Hub>, client: &str, job_id: &str) -> String {
    let key = job_id.to_string();
    let found = hub
        .store()
        .read(HotDb::Desk, move |conn| {
            conn.query_row("SELECT log_path FROM background_jobs WHERE id = ?1", params![key], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(StoreError::from)
        })
        .await;
    let log_path = match found {
        Ok(Some(log_path)) => log_path,
        Ok(None) => return String::new(),
        Err(err) => return unreadable(hub, client, job_id, "desk.db", &err.to_string()),
    };
    let path = hub.store().data_dir().join(&log_path);
    let read = tokio::task::spawn_blocking(move || tail(&path, JOB_WAKE_MAX_BYTES)).await;
    match read {
        Ok(Ok(tail)) => tail,
        Ok(Err(err)) => unreadable(hub, client, job_id, &log_path, &err.to_string()),
        Err(err) => unreadable(hub, client, job_id, &log_path, &format!("the reader stopped: {err}")),
    }
}

fn unreadable(hub: &Hub, client: &str, job_id: &str, what: &str, detail: &str) -> String {
    tracing::error!(
        event = "tool.job_log_failed",
        instance = %hub.instance(),
        client,
        job_id,
        log_path = %what,
        detail = %detail,
    );
    format!("[the Desk could not read the end of the log from {what}: {detail}]")
}

fn tail(path: &std::path::Path, max: usize) -> std::io::Result<String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(String::new()),
        Err(err) => return Err(err),
    };
    let size = file.metadata()?.len();
    let from = size.saturating_sub(max as u64);
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::with_capacity((size - from) as usize);
    file.read_to_end(&mut bytes)?;
    let start = bytes.iter().take_while(|byte| **byte & 0xC0 == 0x80).count();
    Ok(String::from_utf8_lossy(&bytes[start..]).into_owned())
}

fn output(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let Some(body) = parse::<JobOutput>(hub, client, &msg) else {
        return;
    };
    let data = match STANDARD.decode(body.data.as_bytes()) {
        Ok(data) => data,
        Err(err) => {
            violation(
                hub,
                client,
                &msg,
                &format!("job {} output is not base64: {err}", body.job_id),
            );
            return;
        }
    };
    let task = hub.clone();
    let client = client.to_string();
    hub.in_order(async move {
        let command = JobsCommand::Output {
            job_id: body.job_id.clone(),
            offset: body.offset,
            len: data.len() as u64,
        };
        let write = match apply(&task, Actor::Client(client.clone()), command).await {
            Ok(JobsReply::Output(write)) => write,
            Ok(other) => {
                failed(
                    &task,
                    &client,
                    &body.job_id,
                    &EngineError::new("IO", format!("unexpected reply {other:?}")),
                );
                return;
            }
            Err(err) => {
                failed(&task, &client, &body.job_id, &err);
                return;
            }
        };
        let Some(LogWrite { log_path, at, skip }) = write else {
            return;
        };
        let path = task.store().data_dir().join(&log_path);
        let written =
            tokio::task::spawn_blocking(move || append(path, at, &data[skip as usize..])).await;
        let failure = match written {
            Ok(Ok(())) => {
                task.push().changed(ChangeKind::Jobs, Some(body.session_id));
                return;
            }
            Ok(Err(err)) => err,
            Err(err) => format!("the job log writer stopped: {err}"),
        };
        tracing::error!(
            event = "tool.job_log_failed",
            instance = %task.instance(),
            client,
            job_id = %body.job_id,
            log_path = %log_path,
            detail = %failure,
        );
    });
}

async fn record(hub: &Arc<Hub>, client: &str, job_id: &str, command: JobsCommand) {
    match apply(hub, Actor::Client(client.to_string()), command).await {
        Ok(JobsReply::Recorded { session_id, changed, .. }) => {
            if changed {
                hub.push().changed(ChangeKind::Jobs, session_id);
            }
        }
        Ok(other) => failed(
            hub,
            client,
            job_id,
            &EngineError::new("IO", format!("unexpected reply {other:?}")),
        ),
        Err(err) => failed(hub, client, job_id, &err),
    }
}

pub(super) async fn apply(hub: &Arc<Hub>, actor: Actor, command: JobsCommand) -> Result<JobsReply, EngineError> {
    let reply = hub
        .domain()
        .apply_and_dispatch(hub, actor, Command::Tools(ToolsCommand::Jobs(command)))
        .await?;
    announce_reply(hub, &reply);
    match reply {
        Reply::Tools(ToolsReply::Jobs(reply)) => Ok(reply),
        other => Err(EngineError::new(
            "IO",
            format!("unexpected engine reply {other:?}"),
        )),
    }
}
fn append(path: PathBuf, at: u64, data: &[u8]) -> Result<(), String> {
    let dir = path.parent().expect("a job log lives in job-logs/");
    std::fs::create_dir_all(dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| format!("open {}: {err}", path.display()))?;
    file.seek(SeekFrom::Start(at))
        .and_then(|_| file.write_all(data))
        .map_err(|err| {
            format!(
                "write {} bytes at {at} of {}: {err}",
                data.len(),
                path.display()
            )
        })
}

fn failed(hub: &Hub, client: &str, job_id: &str, err: &EngineError) {
    tracing::error!(
        event = "tool.job_report_failed",
        instance = %hub.instance(),
        client,
        job_id,
        code = %err.code,
        detail = %err.message,
    );
}

fn parse<T: DeserializeOwned>(hub: &Hub, client: &str, msg: &Msg) -> Option<T> {
    match msg.parse::<T>() {
        Ok(body) => Some(body),
        Err(err) => {
            report_violation(hub, client, msg, &err);
            None
        }
    }
}

fn violation(hub: &Hub, client: &str, msg: &Msg, detail: &str) {
    report_violation(
        hub,
        client,
        msg,
        &ProtoError::new(ail_proto::PROTO_DECODE_ERROR, detail),
    );
}

fn report_violation(hub: &Hub, client: &str, msg: &Msg, err: &ProtoError) {
    tracing::warn!(
        event = "link.protocol_violation",
        instance = %hub.instance(),
        client,
        code = %err.code,
        fam = msg.fam(),
        t = msg.t(),
        detail = %err.message,
    );
}

fn since(hub: &Hub, client: &str, msg: &Msg, age_ms: u64) -> Option<i64> {
    match i64::try_from(age_ms) {
        Ok(age) => Some(now_ms() - age),
        Err(err) => {
            violation(
                hub,
                client,
                msg,
                &format!("age_ms {age_ms} does not fit: {err}"),
            );
            None
        }
    }
}

fn state(state: wire::JobState) -> JobState {
    match state {
        wire::JobState::Queued => JobState::Queued,
        wire::JobState::Running => JobState::Running,
        wire::JobState::Exited => JobState::Exited,
        wire::JobState::Killed => JobState::Killed,
        wire::JobState::Lost => JobState::Lost,
    }
}
