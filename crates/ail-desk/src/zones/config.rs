use std::sync::Arc;

use ail_config::{CapacityOverride, HarnessBinding, PluginEnvelope};
use ail_engine::zones::config::ConfigEffect;
use ail_proto::{Checkout, ConfigPush, Msg, Request};
use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{ControlApi, ReadApi};
use crate::config::Plane::{Control, Join, Readonly};
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal};
use crate::routes::{Handler, Route, route};
use crate::ui_build;
use crate::zones::{Messages, Receive, Tools};

const NOT_FOUND: &str = "NOT_FOUND";

fn refused(refusal: Refusal) -> Response {
    refusal.into_response()
}

fn answer(result: Result<Value, Refusal>) -> Response {
    match result {
        Ok(body) => Json(body).into_response(),
        Err(refusal) => refused(refusal),
    }
}

fn body<T>(parsed: Result<Json<T>, JsonRejection>) -> Result<T, Response> {
    parsed
        .map(|Json(value)| value)
        .map_err(|e| refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MainRepo {
    client: String,
    name: String,
    remote: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Items<T> {
    items: Vec<T>,
}

async fn main_repo(State(api): State<Arc<ReadApi>>) -> Response {
    answer(api.domain.main_repo().await)
}

async fn register_main_repo(
    State(api): State<Arc<ControlApi>>,
    parsed: Result<Json<MainRepo>, JsonRejection>,
) -> Response {
    let request = match body(parsed) {
        Ok(request) => request,
        Err(response) => return response,
    };
    answer(
        api.hub
            .domain()
            .register(&api.hub, request.client, request.name, request.remote)
            .await,
    )
}

async fn catalog(State(api): State<Arc<ReadApi>>) -> Response {
    match api.domain.catalog_summary() {
        Some(summary) => Json(summary).into_response(),
        None => refused(Refusal::new(
            404,
            NOT_FOUND,
            "no configuration has been accepted yet; register the main repository and let its client push",
        )),
    }
}

async fn projects(State(api): State<Arc<ReadApi>>) -> Response {
    answer(api.domain.projects().await)
}

async fn bindings(State(api): State<Arc<ControlApi>>) -> Json<Value> {
    Json(json!({ "items": api.hub.domain().cfg().bindings }))
}

async fn put_bindings(
    State(api): State<Arc<ControlApi>>,
    parsed: Result<Json<Items<HarnessBinding>>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(request) => answer(api.hub.domain().put_bindings(&api.hub, request.items).await),
        Err(response) => response,
    }
}

async fn capacities(State(api): State<Arc<ControlApi>>) -> Json<Value> {
    Json(json!({ "items": api.hub.domain().cfg().capacities }))
}

async fn put_capacities(
    State(api): State<Arc<ControlApi>>,
    parsed: Result<Json<Items<CapacityOverride>>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(request) => answer(
            api.hub
                .domain()
                .put_capacities(&api.hub, request.items)
                .await,
        ),
        Err(response) => response,
    }
}

async fn envelopes(State(api): State<Arc<ControlApi>>) -> Json<Value> {
    Json(json!({ "items": api.hub.domain().cfg().envelopes }))
}

async fn put_envelopes(
    State(api): State<Arc<ControlApi>>,
    parsed: Result<Json<Items<PluginEnvelope>>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(request) => answer(api.hub.domain().put_envelopes(&api.hub, request.items).await),
        Err(response) => response,
    }
}

pub(crate) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Join as J, Read as R};
    vec![
        route("/ui-bundles/{plugin}", &[Join], J(put(ui_build::upload))),
        route("/api/main-repo", &[Control, Readonly], R(get(main_repo))),
        route("/api/main-repo", &[Control], C(put(register_main_repo))),
        route("/api/catalog", &[Control, Readonly], R(get(catalog))),
        route("/api/projects", &[Control, Readonly], R(get(projects))),
        route(
            "/api/cfg/harness-bindings",
            &[Control],
            C(get(bindings).put(put_bindings)),
        ),
        route(
            "/api/cfg/resource-capacity",
            &[Control],
            C(get(capacities).put(put_capacities)),
        ),
        route(
            "/api/cfg/plugin-envelopes",
            &[Control],
            C(get(envelopes).put(put_envelopes)),
        ),
    ]
}

pub(crate) fn messages() -> Messages {
    vec![(("project", "config_push"), Receive::Request(config_push))]
}

pub(crate) fn tools() -> Tools {
    Vec::new()
}

pub(crate) fn run_effect(hub: &Arc<Hub>, id: String, client: String, effect: ConfigEffect) {
    match effect {
        ConfigEffect::Checkout {
            project,
            kind,
            branch,
            remote,
        } => {
            let body = Checkout {
                effect_id: id,
                project,
                kind: kind.name().to_string(),
                branch,
                remote,
            };
            hub.domain().checkout(hub, client, body);
        }
    }
}

fn config_push(hub: &Arc<Hub>, client: &str, request: Request) {
    let hub_task = hub.clone();
    let client = client.to_string();
    hub.spawn(async move {
        let outcome = match request.msg.parse::<ConfigPush>() {
            Ok(push) => hub_task.domain().push(&hub_task, &client, push).await,
            Err(err) => Err(err.body()),
        };
        let sent = match outcome {
            Ok(()) => Msg::ok("project").and_then(|ok| request.reply(ok)),
            Err(body) => request.fail(body),
        };
        hub_task.replied(&client, sent);
    });
}
