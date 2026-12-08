use std::sync::Arc;

use ail_store::{HotDb, StoreError};
use axum::extract::{Path as RoutePath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::{Stored, guarded, serve};
use crate::api::{ShareApi, error};
use crate::shell::NO_CACHE;

const GONE: &str = "<!doctype html>\n<meta charset=\"utf-8\"><title>aiL</title><p>这个分享链接不存在或已关闭。</p>\n";

fn token(text: &str) -> bool {
    text.len() == 22
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn gone() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, NO_CACHE),
        ],
        GONE,
    )
        .into_response()
}

async fn shared(api: &ShareApi, link: String) -> Result<Option<Stored>, Response> {
    if !token(&link) {
        return Ok(None);
    }
    api.store
        .read(HotDb::Desk, move |conn| Stored::shared(conn, &link))
        .await
        .map_err(|err: StoreError| error(StatusCode::INTERNAL_SERVER_ERROR, err.code(), err.to_string()))
}

pub(super) async fn link_page(State(api): State<Arc<ShareApi>>, RoutePath(link): RoutePath<String>) -> Response {
    let stored = match shared(&api, link.clone()).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return guarded(gone()),
        Err(response) => return guarded(response),
    };
    let target = format!("/s/{link}/{}", super::page::path_url(stored.entry()));
    guarded(
        (
            StatusCode::FOUND,
            [(header::LOCATION, target.as_str()), (header::CACHE_CONTROL, NO_CACHE)],
        )
            .into_response(),
    )
}

pub(super) async fn version_file(
    State(api): State<Arc<ShareApi>>,
    RoutePath((link, file)): RoutePath<(String, String)>,
) -> Response {
    match shared(&api, link).await {
        Ok(Some(stored)) => guarded(serve(api.store.data_dir(), &stored, &file).await),
        Ok(None) => guarded(gone()),
        Err(response) => guarded(response),
    }
}
