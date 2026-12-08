mod artifacts;
mod switches;

use std::sync::Arc;

use ail_engine::zones::clients::ClientsEffect;
use axum::routing::{delete, get, post};

use crate::config::Plane::{Control, Join, Readonly};
use crate::hub::Hub;
use crate::routes::{Handler, Route, route};
use crate::terminals;
use crate::zones::{Messages, Receive, Tools};

pub(crate) use switches::{SwitchSeen, arm as arm_switches, link_down as switch_link_down, link_up as switch_link_up, seen as switch_seen};

pub(crate) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Join as J, Read as R};
    vec![
        route(
            artifacts::LIST,
            &[Control],
            C(get(artifacts::list).post(artifacts::upload)),
        ),
        route("/artifacts/{sha256}", &[Join], J(get(artifacts::download))),
        route("/api/terminals", &[Control], C(get(terminals::list).post(terminals::open))),
        route("/api/terminals/{id}", &[Control], C(delete(terminals::close))),
        route("/api/terminals/{id}/io", &[Control], C(get(terminals::io))),
        route(switches::START, &[Control], C(post(switches::start))),
        route(switches::LIST, &[Control, Readonly], R(get(switches::list))),
    ]
}

pub(crate) fn messages() -> Messages {
    vec![
        (("term", "output"), Receive::Oneway(terminals::output)),
        (("term", "exit"), Receive::Oneway(terminals::exit)),
        (("version", "phase"), Receive::Oneway(switches::phase)),
        (("version", "result"), Receive::Oneway(switches::result)),
    ]
}

pub(crate) fn tools() -> Tools {
    Vec::new()
}

pub(crate) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: ClientsEffect) {
    match effect {}
}
