use std::sync::Arc;

use ail_proto::fam::tool::{CopyRead, CopyWrite};
use ail_proto::{ErrBody, Msg, Request};
use ail_tools::{ToolError, copy_read};

use crate::daemon::Running;
use crate::zones::{Messages, Receive};

pub(super) fn messages() -> Messages {
    vec![
        (("tool", "copy_read"), Receive::Request(read)),
        (("tool", "copy_write"), Receive::Request(write)),
    ]
}

fn refused(err: ToolError) -> ErrBody {
    ErrBody::new(&err.code, err.message)
}

fn read(running: &Arc<Running>, request: Request) {
    let body: CopyRead = match request.msg.parse() {
        Ok(body) => body,
        Err(err) => return running.answer(request, Err(err.body())),
    };
    let running = running.clone();
    tokio::spawn(async move {
        let chunk = tokio::task::spawn_blocking(move || copy_read(&body))
            .await
            .expect("copy read worker panicked");
        let answer = chunk
            .map_err(refused)
            .and_then(|chunk| Msg::new("tool", "chunk", chunk).map_err(|err| err.body()));
        running.answer(request, answer);
    });
}

fn write(running: &Arc<Running>, request: Request) {
    let body: CopyWrite = match request.msg.parse() {
        Ok(body) => body,
        Err(err) => return running.answer(request, Err(err.body())),
    };
    let step = running.tools.copies().step(body);
    let running = running.clone();
    tokio::spawn(async move {
        let written = tokio::task::spawn_blocking(move || step.run())
            .await
            .expect("copy write worker panicked");
        let answer = written
            .map_err(refused)
            .and_then(|()| Msg::ok("tool").map_err(|err| err.body()));
        running.answer(request, answer);
    });
}
