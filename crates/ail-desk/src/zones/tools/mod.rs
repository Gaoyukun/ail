mod call;
mod copy;
mod inspect;
mod job_routes;
mod jobs;
mod machines;
mod resources;
mod seats;
mod session;

use std::sync::Arc;

use ail_engine::zones::sessions::Note;
use ail_engine::zones::tools::{ToolsEffect, ToolsReply};

use crate::hub::Hub;
use crate::routes::Route;
use crate::zones::{Messages, Tools};

pub(crate) use copy::{decoded, linked, read_chunk, read_listing, resolve, transfer_id};
pub(crate) use seats::announce as announce_seat;

pub(crate) fn routes() -> Vec<Route> {
    [job_routes::routes(), machines::routes()]
        .into_iter()
        .flatten()
        .collect()
}

pub(crate) fn messages() -> Messages {
    [call::messages(), jobs::messages(), resources::messages()]
        .into_iter()
        .flatten()
        .collect()
}

pub(crate) fn tools() -> Tools {
    [inspect::tools(), copy::tools()]
        .into_iter()
        .flatten()
        .collect()
}

pub(crate) fn run_effect(hub: &Arc<Hub>, id: String, client: String, effect: ToolsEffect) {
    match effect {
        ToolsEffect::Jobs(effect) => jobs::run_effect(hub, id, client, effect),
        ToolsEffect::Resources(effect) => resources::run_effect(hub, id, client, effect),
        ToolsEffect::Seats(effect) => seats::run_effect(hub, id, client, effect),
    }
}

pub(crate) fn notes(reply: &ToolsReply) -> &[Note] {
    match reply {
        ToolsReply::Seats(reply) => seats::notes(reply),
        ToolsReply::Jobs(reply) => jobs::notes(reply),
        ToolsReply::Resources(reply) => resources::notes(reply),
    }
}
