use std::sync::Arc;

use ail_engine::zones::orchestration::{OrchestrationEffect, OrchestrationReply};
use ail_engine::zones::sessions::Note;

use crate::hub::Hub;
use crate::routes::Route;
use crate::zones::{Messages, Tools};

mod board;
mod closing;
mod dispatch;
mod dispatch_rules;
mod escalation;
mod events;
mod replace;
mod send;
mod verify;

pub(crate) use events::announce_event;

pub(crate) fn routes() -> Vec<Route> {
    [
        dispatch::routes(),
        dispatch_rules::routes(),
        board::routes(),
        events::routes(),
        send::routes(),
        replace::routes(),
        escalation::routes(),
        closing::routes(),
        verify::routes(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub(crate) fn messages() -> Messages {
    Vec::new()
}

pub(crate) fn tools() -> Tools {
    [
        dispatch_rules::tools(),
        board::tools(),
        events::tools(),
        send::tools(),
        replace::tools(),
        verify::tools(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub(crate) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: OrchestrationEffect) {
    match effect {}
}

pub(crate) fn notes(reply: &OrchestrationReply) -> &[Note] {
    match reply {
        OrchestrationReply::GoalCreated { notes, .. }
        | OrchestrationReply::Dispatched { notes, .. }
        | OrchestrationReply::BudgetRaised { notes, .. }
        | OrchestrationReply::Sent { notes, .. }
        | OrchestrationReply::Verified { notes, .. }
        | OrchestrationReply::Terminated { notes, .. }
        | OrchestrationReply::EventQueued { notes, .. }
        | OrchestrationReply::RouterRebuilt { notes, .. }
        | OrchestrationReply::ShortcutStarted { notes, .. }
        | OrchestrationReply::Settled { notes } => notes,
        OrchestrationReply::Journaled { .. } => &[],
    }
}
