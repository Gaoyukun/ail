use std::sync::Arc;

use ail_engine::zones::sessions::Note;
use ail_engine::zones::tools::seats::{SeatNote, SeatsEffect, SeatsReply};
use serde_json::json;

use crate::hub::Hub;

pub(super) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: SeatsEffect) {
    match effect {}
}

pub(super) fn notes(reply: &SeatsReply) -> &[Note] {
    match reply {
        SeatsReply::Admitted { notes } => notes,
    }
}

pub(crate) fn announce(hub: &Hub, note: &SeatNote) {
    let instance = hub.instance();
    match note {
        SeatNote::Hit {
            session_id,
            client,
            key,
            source,
            trigger,
        } => {
            tracing::info!(
                event = "resource.hit",
                instance = %instance,
                session_id = %session_id,
                client = %client,
                keys = %json!([key]),
                source = %source,
                trigger = %trigger,
            );
        }
        SeatNote::Queued {
            key,
            client,
            session_id,
            position,
        } => {
            tracing::info!(
                event = "resource.queued",
                instance = %instance,
                key = %key,
                client = %client,
                position = *position,
                session_id = %session_id,
            );
        }
        SeatNote::Granted { key, client, session_id } => {
            tracing::info!(
                event = "resource.granted",
                instance = %instance,
                key = %key,
                client = %client,
                session_id = %session_id,
            );
        }
        SeatNote::Released {
            key,
            client,
            session_id,
            next,
        } => {
            tracing::info!(
                event = "resource.released",
                instance = %instance,
                key = %key,
                client = %client,
                next = *next,
                session_id = %session_id,
            );
        }
        SeatNote::Cancelled {
            key,
            client,
            session_id,
            reason,
        } => {
            tracing::info!(
                event = "resource.cancelled",
                instance = %instance,
                key = %key,
                client = %client,
                reason = %reason,
                session_id = %session_id,
            );
        }
    }
}
