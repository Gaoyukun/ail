use std::sync::Arc;

use ail_git::GitError;
use ail_proto::{Checkout, ErrBody, Msg, Request};
use serde_json::json;

use crate::daemon::Running;
use crate::error::IO;
use crate::projects;
use crate::zones::{Messages, Receive};

pub(crate) fn messages() -> Messages {
    vec![(("project", "checkout"), Receive::Request(checkout))]
}

fn checkout(running: &Arc<Running>, request: Request) {
    let running = running.clone();
    tokio::spawn(async move {
        let body: Checkout = match request.msg.parse() {
            Ok(body) => body,
            Err(err) => return running.answer(request, Err(err.body())),
        };
        let effect_id = body.effect_id.clone();
        let outcome = tokio::select! {
            _ = running.cancel.cancelled() => return,
            outcome = running.ledger.run(&effect_id, || check_out(&running, body)) => outcome,
        };
        running.answer(request, outcome);
    });
}

async fn check_out(running: &Running, body: Checkout) -> Result<Msg, ErrBody> {
    let dir = projects::project_dir(&running.projects_dir, &body.project)?;
    let git = running.config.git.clone();
    let remote = body.remote.clone();
    let branch = body.branch.clone();
    let target = dir.clone();
    let repo = projects::is_repo(&body.kind);
    let slot = running
        .project_git
        .acquire(&body.project, "project.checkout", &body.effect_id)
        .await;
    let checked = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let head = git.ensure_clone(&target, remote.as_deref(), branch.as_deref())?;
        let missing = if repo { projects::ail_missing(&target) } else { Vec::new() };
        Ok::<_, GitError>((head, missing))
    })
    .await
    .map_err(|e| {
        ErrBody::new(
            IO,
            format!("the checkout task for {} failed: {e}", body.project),
        )
    })?;
    let (head, missing) = match checked {
        Ok(checked) => checked,
        Err(err) => {
            tracing::warn!(
                event = "project.checkout_failed",
                instance = %running.config.instance,
                client = %running.hello.client_name,
                project = %body.project,
                dir = %dir.display(),
                code = err.code,
                detail = %err.message,
            );
            return Err(ErrBody::new(err.code, err.message));
        }
    };
    tracing::info!(
        event = "project.checked_out",
        instance = %running.config.instance,
        client = %running.hello.client_name,
        project = %body.project,
        kind = %body.kind,
        dir = %dir.display(),
        head = %head,
    );
    if !missing.is_empty() {
        tracing::warn!(
            event = "project.ail_invalid",
            instance = %running.config.instance,
            client = %running.hello.client_name,
            project = %body.project,
            dir = %dir.display(),
            missing = %json!(missing),
        );
    }
    if projects::is_main(&body.kind) {
        running.follow_main(body.project.clone());
    }
    Msg::ok("project").map_err(|e| e.body())
}
