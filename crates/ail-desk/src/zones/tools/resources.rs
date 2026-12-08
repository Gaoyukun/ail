use std::sync::Arc;

use ail_engine::zones::sessions::Note;
use ail_engine::zones::tools::resources::{ResourcesCommand, ResourcesEffect, ResourcesReply};
use ail_engine::zones::tools::{ToolsCommand, ToolsReply};
use ail_engine::{Actor, Command, EngineError, Reply};
use ail_proto::fam::tool::{Acquire, Grant, Release};
use ail_proto::{ErrBody, Msg, Request};

use crate::hub::Hub;
use crate::zones::{Messages, Receive, announce_reply};

pub(super) fn messages() -> Messages {
    vec![
        (("tool", "acquire"), Receive::Request(acquire)),
        (("tool", "release"), Receive::Request(release)),
    ]
}

pub(super) fn run_effect(hub: &Arc<Hub>, _id: String, client: String, effect: ResourcesEffect) {
    match effect {
        ResourcesEffect::Grant { job_id } => grant(hub, &client, &job_id),
    }
}

pub(super) fn notes(reply: &ResourcesReply) -> &[Note] {
    match reply {
        ResourcesReply::Acquired { notes, .. } | ResourcesReply::Released { notes } => notes,
    }
}

fn grant(hub: &Hub, client: &str, job_id: &str) {
    let Some(request) = hub.acquiring().remove(job_id) else {
        return;
    };
    let sent = Msg::new(
        "tool",
        "grant",
        Grant {
            request_id: job_id.to_string(),
        },
    )
    .and_then(|msg| request.reply(msg));
    hub.replied(client, sent);
}

pub(super) fn abandon(hub: &Hub, client: &str, job_id: &str, body: ErrBody) {
    if let Some(request) = hub.acquiring().remove(job_id) {
        hub.replied(client, request.fail(body));
    }
}

fn acquire(hub: &Arc<Hub>, client: &str, request: Request) {
    let body = match request.msg.parse::<Acquire>() {
        Ok(body) => body,
        Err(err) => return hub.replied(client, request.fail(err.body())),
    };
    let job_id = body.request_id.clone();
    hub.acquiring().insert(job_id.clone(), request);
    let task = hub.clone();
    let client = client.to_string();
    hub.in_order(async move {
        let command = ResourcesCommand::Acquire {
            job_id: job_id.clone(),
            session_id: body.session_id,
            resource: body.resource,
        };
        match apply(&task, &client, command).await {
            Ok(ResourcesReply::Acquired { granted: true, .. }) => grant(&task, &client, &job_id),
            Ok(ResourcesReply::Acquired { granted: false, .. }) => {}
            Ok(other) => abandon(&task, &client, &job_id, unexpected(&other)),
            Err(err) => abandon(&task, &client, &job_id, ErrBody::new(&err.code, err.message)),
        }
    });
}

fn release(hub: &Arc<Hub>, client: &str, request: Request) {
    let body = match request.msg.parse::<Release>() {
        Ok(body) => body,
        Err(err) => return hub.replied(client, request.fail(err.body())),
    };
    let task = hub.clone();
    let client = client.to_string();
    hub.in_order(async move {
        let command = ResourcesCommand::Release {
            job_id: body.request_id,
            session_id: body.session_id,
            resource: body.resource,
        };
        let sent = match apply(&task, &client, command).await {
            Ok(ResourcesReply::Released { .. }) => Msg::ok("tool").and_then(|ok| request.reply(ok)),
            Ok(other) => request.fail(unexpected(&other)),
            Err(err) => request.fail(ErrBody::new(&err.code, err.message)),
        };
        task.replied(&client, sent);
    });
}

fn unexpected(reply: &ResourcesReply) -> ErrBody {
    ErrBody::new("IO", format!("unexpected engine reply {reply:?}"))
}

async fn apply(hub: &Arc<Hub>, client: &str, command: ResourcesCommand) -> Result<ResourcesReply, EngineError> {
    let reply = hub
        .domain()
        .apply_and_dispatch(
            hub,
            Actor::Client(client.to_string()),
            Command::Tools(ToolsCommand::Resources(command)),
        )
        .await?;
    announce_reply(hub, &reply);
    match reply {
        Reply::Tools(ToolsReply::Resources(reply)) => Ok(reply),
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    }
}
