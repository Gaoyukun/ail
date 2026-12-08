use std::sync::Arc;

use ail_proto::fam::tool::{JobEnded, JobKill, JobState};
use ail_proto::{ErrBody, Msg, Request};

use crate::daemon::Running;
use crate::zones::{Messages, Receive};

pub(super) fn messages() -> Messages {
    vec![(("tool", "job_kill"), Receive::Request(kill))]
}

fn kill(running: &Arc<Running>, request: Request) {
    let running = running.clone();
    tokio::spawn(async move {
        let body: JobKill = match request.msg.parse() {
            Ok(body) => body,
            Err(err) => return running.answer(request, Err(err.body())),
        };
        let link = request.link().clone();
        let effect_id = body.effect_id.clone();
        let outcome = tokio::select! {
            _ = running.cancel.cancelled() => return,
            outcome = running.ledger.run(&effect_id, || async {
                let jobs = running.tools.jobs();
                if !jobs.knows(&body.job_id) {
                    tracing::warn!(
                        event = "job.lost",
                        instance = %running.config.instance,
                        job_id = %body.job_id,
                        session_id = %body.session_id,
                        reason = "the Desk asked to kill a job this Daemon does not know",
                    );
                    let lost = JobEnded {
                        job_id: body.job_id.clone(),
                        session_id: body.session_id.clone(),
                        state: JobState::Lost,
                        exit_code: None,
                        age_ms: 0,
                        notify: true,
                    };
                    Msg::new("tool", "job_ended", lost)
                        .and_then(|msg| link.send(msg))
                        .map_err(|err| err.body())?;
                    return Msg::ok("tool").map_err(|err| err.body());
                }
                jobs.kill(&body.session_id, &body.job_id)
                    .await
                    .map_err(|err| ErrBody::new(err.code, err.message))?;
                Msg::ok("tool").map_err(|err| err.body())
            }) => outcome,
        };
        running.answer(request, outcome);
    });
}
