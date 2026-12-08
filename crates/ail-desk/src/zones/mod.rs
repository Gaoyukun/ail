use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use ail_engine::zones::clients::ClientsReply;
use ail_engine::zones::reports::ReportsReply;
use ail_engine::zones::sessions::{Note, SessionsReply};
use ail_engine::zones::worktree::WorktreeReply;
use ail_engine::{Effect, EffectAction, Reply};
use ail_proto::{Msg, Request};
use ail_tools::{ToolExec, ToolFn, tool_specs};

use crate::hub::Hub;
use crate::routes::Route;

mod clients;
mod config;
mod harness;
mod link;
mod orchestration;
mod reports;
mod sessions;
mod telemetry;
mod tools;
mod web;
mod worktree;

pub(crate) use clients::{SwitchSeen, arm_switches, switch_link_down, switch_link_up, switch_seen};

pub(crate) enum Receive {
    Request(fn(&Arc<Hub>, &str, Request)),
    Oneway(fn(&Arc<Hub>, &str, Msg)),
}

pub(crate) type Messages = Vec<((&'static str, &'static str), Receive)>;
pub(crate) type Tools = Vec<(&'static str, ToolFn<Arc<Hub>>)>;

pub(crate) fn routes() -> Vec<Route> {
    [
        link::routes(),
        config::routes(),
        web::routes(),
        sessions::routes(),
        orchestration::routes(),
        harness::routes(),
        tools::routes(),
        worktree::routes(),
        reports::routes(),
        clients::routes(),
        telemetry::routes(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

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
            panic!("the desk message {fam}.{t} is registered twice");
        }
    }
    table
}

pub(crate) fn tools() -> BTreeMap<&'static str, ToolFn<Arc<Hub>>> {
    let mut table = BTreeMap::new();
    let zones = [
        link::tools(),
        config::tools(),
        web::tools(),
        sessions::tools(),
        orchestration::tools(),
        harness::tools(),
        tools::tools(),
        worktree::tools(),
        reports::tools(),
        clients::tools(),
        telemetry::tools(),
    ];
    for (name, handler) in zones.into_iter().flatten() {
        if table.insert(name, handler).is_some() {
            panic!("the desk tool {name} is registered twice");
        }
    }
    let declared: BTreeSet<&str> = tool_specs()
        .into_iter()
        .filter(|spec| matches!(spec.exec, ToolExec::Desk))
        .map(|spec| spec.name)
        .collect();
    let handled: BTreeSet<&str> = table.keys().copied().collect();
    assert_eq!(
        declared, handled,
        "the desk tool handlers must match the ToolSpecs the desk executes"
    );
    table
}

pub(crate) fn announce(hub: &Hub, notes: &[Note]) {
    sessions::announce(hub, notes);
}

pub(crate) fn announce_reply(hub: &Hub, reply: &Reply) {
    announce(hub, notes_of(reply));
}

pub(crate) fn notes_of(reply: &Reply) -> &[Note] {
    match reply {
        Reply::Sessions(
            SessionsReply::Applied { notes, .. }
            | SessionsReply::Called { notes, .. }
            | SessionsReply::Configuring { notes, .. }
            | SessionsReply::Recovered { notes },
        )
        | Reply::Reports(
            ReportsReply::Pushed { notes, .. }
            | ReportsReply::Withdrawn { notes, .. }
            | ReportsReply::Resolved { notes, .. }
            | ReportsReply::Shared { notes, .. },
        )
        | Reply::Worktree(WorktreeReply::Settled { notes })
        | Reply::Clients(ClientsReply::Released { notes, .. })
        | Reply::Tick { notes, .. } => notes,
        Reply::Orchestration(reply) => orchestration::notes(reply),
        Reply::Tools(reply) => tools::notes(reply),
        Reply::Link(_)
        | Reply::Config(_)
        | Reply::Web(_)
        | Reply::Harness(_)
        | Reply::Worktree(_)
        | Reply::Clients(_)
        | Reply::Telemetry(_) => &[],
    }
}

pub(crate) fn run_effect(hub: &Arc<Hub>, effect: Effect) {
    let Effect { id, client, action } = effect;
    match action {
        EffectAction::Link(effect) => link::run_effect(hub, id, client, effect),
        EffectAction::Config(effect) => config::run_effect(hub, id, client, effect),
        EffectAction::Web(effect) => web::run_effect(hub, id, client, effect),
        EffectAction::Sessions(effect) => sessions::run_effect(hub, id, client, effect),
        EffectAction::Orchestration(effect) => orchestration::run_effect(hub, id, client, effect),
        EffectAction::Harness(effect) => harness::run_effect(hub, id, client, effect),
        EffectAction::Tools(effect) => tools::run_effect(hub, id, client, effect),
        EffectAction::Worktree(effect) => worktree::run_effect(hub, id, client, effect),
        EffectAction::Reports(effect) => reports::run_effect(hub, id, client, effect),
        EffectAction::Clients(effect) => clients::run_effect(hub, id, client, effect),
        EffectAction::Telemetry(effect) => telemetry::run_effect(hub, id, client, effect),
    }
}
