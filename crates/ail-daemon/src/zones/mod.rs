use std::collections::HashMap;
use std::sync::Arc;

use ail_proto::{Msg, Request};

use crate::daemon::Running;

mod clients;
mod config;
pub(crate) mod harness;
mod link;
mod orchestration;
mod reports;
pub(crate) mod sessions;
mod telemetry;
mod tools;
mod web;
mod worktree;

pub(crate) enum Receive {
    Request(fn(&Arc<Running>, Request)),
    Oneway(fn(&Arc<Running>, Msg)),
}

pub(crate) type Messages = Vec<((&'static str, &'static str), Receive)>;

pub(crate) fn messages() -> HashMap<(&'static str, &'static str), Receive> {
    let mut table = HashMap::new();
    let zones = [
        link::messages(),
        config::messages(),
        web::messages(),
        sessions::messages(),
        orchestration::messages(),
        harness::messages(),
        tools::messages(),
        worktree::messages(),
        reports::messages(),
        clients::messages(),
        telemetry::messages(),
    ];
    for ((fam, t), receive) in zones.into_iter().flatten() {
        if table.insert((fam, t), receive).is_some() {
            panic!("the daemon message {fam}.{t} is registered twice");
        }
    }
    table
}
