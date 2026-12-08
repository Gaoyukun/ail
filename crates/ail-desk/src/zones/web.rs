use std::sync::Arc;

use ail_engine::zones::web::WebEffect;
use axum::Json;
use axum::extract::State;
use axum::routing::{get, post, put};
use serde_json::{Value, json};

use crate::api::ReadApi;
use crate::config::Plane::{Control, Readonly, Share};
use crate::desk::VERSION;
use crate::hub::Hub;
use crate::routes::{Handler, Route, route};
use crate::zones::{Messages, Tools};
use crate::{live, shell, state, ui_build};

pub(crate) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Read as R, Share as S};
    vec![
        route("/api/health", &[Control, Readonly], R(get(health))),
        route(
            "/api/capabilities",
            &[Control, Readonly],
            R(get(capabilities)),
        ),
        route("/", &[Control, Readonly], R(get(shell::index))),
        route("/assets/{*file}", &[Control, Readonly], R(get(shell::asset))),
        route("/api/ui/plugins", &[Control, Readonly], R(get(ui_build::list))),
        route("/api/ui/shell", &[Control, Readonly], R(get(ui_build::shell_status))),
        route("/api/ui/shell", &[Control], C(put(ui_build::shell_upload))),
        route("/api/ui/shell/activate", &[Control], C(post(ui_build::shell_activate))),
        route(
            "/plugins/{plugin}/{build}/{*file}",
            &[Control, Readonly],
            R(get(ui_build::plugin_file)),
        ),
        route(
            "/plugins/{plugin}/static/{*path}",
            &[Control, Readonly],
            R(get(ui_build::plugin_static)),
        ),
        route(
            "/plugins/{plugin}/static/{*path}",
            &[Share],
            S(get(ui_build::shared_static)),
        ),
        route("/api/live", &[Control, Readonly], R(get(live::live))),
        route("/api/state/{namespace}", &[Control], C(get(state::list))),
        route(
            "/api/state/{namespace}/{object}/{key}",
            &[Control],
            C(get(state::read).put(state::write).delete(state::remove)),
        ),
    ]
}

pub(crate) fn messages() -> Messages {
    Vec::new()
}

pub(crate) fn tools() -> Tools {
    Vec::new()
}

pub(crate) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: WebEffect) {
    match effect {}
}

async fn health(State(api): State<Arc<ReadApi>>) -> Json<Value> {
    let degraded = api.store.telemetry_degraded();
    Json(json!({
        "status": if degraded { "degraded" } else { "ok" },
        "version": VERSION,
        "instance": api.instance,
        "planes": api.planes,
        "telemetry_degraded": degraded,
    }))
}

async fn capabilities(State(api): State<Arc<ReadApi>>) -> Json<Value> {
    Json(json!({ "access_mode": api.access_mode.name() }))
}
