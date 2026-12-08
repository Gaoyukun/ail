use std::sync::Arc;

use ail_proto::fam::term as wire;
use ail_proto::fam::version;
use ail_proto::{ErrBody, Msg, Request};

use crate::daemon::Running;
use crate::switch;
use crate::zones::{Messages, Receive};

pub(crate) fn messages() -> Messages {
    vec![
        (("term", "open"), Receive::Request(open)),
        (("term", "input"), Receive::Oneway(input)),
        (("term", "resize"), Receive::Oneway(resize)),
        (("term", "close"), Receive::Request(close)),
        (("version", "switch"), Receive::Request(switch_version)),
    ]
}

fn switch_version(running: &Arc<Running>, request: Request) {
    let running = running.clone();
    tokio::spawn(async move {
        let body: version::Switch = match request.msg.parse() {
            Ok(body) => body,
            Err(err) => return running.answer(request, Err(err.body())),
        };
        let link = request.link().clone();
        let effect_id = body.effect_id.clone();
        let outcome = running
            .ledger
            .run(&effect_id, || switch::accept(running.clone(), body, link))
            .await;
        running.answer(request, outcome);
    });
}

fn open(running: &Arc<Running>, request: Request) {
    let running = running.clone();
    tokio::spawn(async move {
        let outcome = match request.msg.parse::<wire::Open>() {
            Err(err) => Err(err.body()),
            Ok(body) => {
                let terminals = running.terminals.clone();
                let link = request.link().clone();
                tokio::task::spawn_blocking(move || terminals.open(link, body))
                    .await
                    .expect("opening a terminal does not panic")
            }
        };
        let reply = outcome.and_then(|opened| Msg::new("term", "ok", opened).map_err(|err| err.body()));
        running.answer(request, reply);
    });
}

fn close(running: &Arc<Running>, request: Request) {
    let running = running.clone();
    tokio::spawn(async move {
        let outcome = match request.msg.parse::<wire::Close>() {
            Err(err) => Err(err.body()),
            Ok(body) => running.terminals.close(body.terminal).await,
        };
        let reply = outcome.and_then(|()| Msg::ok("term").map_err(|err| err.body()));
        running.answer(request, reply);
    });
}

fn input(running: &Arc<Running>, msg: Msg) {
    let applied = msg
        .parse::<wire::Input>()
        .map_err(|err| err.body())
        .and_then(|input| running.terminals.input(input));
    unapplied(running, &msg, applied);
}

fn resize(running: &Arc<Running>, msg: Msg) {
    let applied = msg
        .parse::<wire::Resize>()
        .map_err(|err| err.body())
        .and_then(|resize| running.terminals.resize(resize));
    unapplied(running, &msg, applied);
}

fn unapplied(running: &Running, msg: &Msg, applied: Result<(), ErrBody>) {
    if let Err(err) = applied {
        tracing::warn!(
            event = "terminal.unapplied",
            instance = %running.config.instance,
            client = %running.hello.client_name,
            t = msg.t(),
            terminal = ?msg.body().get("terminal"),
            code = %err.code,
            detail = %err.message,
        );
    }
}
