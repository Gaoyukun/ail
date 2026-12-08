use std::sync::Arc;

use ail_engine::zones::harness::HarnessEffect;

use crate::hub::Hub;
use crate::routes::Route;
use crate::zones::{Messages, Tools};

pub(crate) fn routes() -> Vec<Route> {
    Vec::new()
}

pub(crate) fn messages() -> Messages {
    Vec::new()
}

pub(crate) fn tools() -> Tools {
    Vec::new()
}

pub(crate) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: HarnessEffect) {
    match effect {}
}
