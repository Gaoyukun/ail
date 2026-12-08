use axum::extract::{Request, State};
use axum::http::header::{HOST, ORIGIN, UPGRADE};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::api::error;
use crate::config::Plane;

pub(crate) const ORIGIN_FORBIDDEN: &str = "ORIGIN_FORBIDDEN";

pub(crate) async fn guard(State(plane): State<Plane>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let upgrade = headers.contains_key(UPGRADE);
    let write = !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if (upgrade || (plane == Plane::Control && write))
        && let Some(origin) = headers.get(ORIGIN)
    {
        let host = headers.get(HOST).and_then(|host| host.to_str().ok()).unwrap_or_default();
        if origin.as_bytes() != format!("http://{host}").as_bytes() {
            let origin = String::from_utf8_lossy(origin.as_bytes()).into_owned();
            return error(
                StatusCode::FORBIDDEN,
                ORIGIN_FORBIDDEN,
                format!(
                    "{} {} from origin {origin} is refused: the {} plane takes writes and WebSocket upgrades only from its own pages (http://{host})",
                    request.method(),
                    request.uri().path(),
                    plane.name()
                ),
            );
        }
    }
    next.run(request).await
}
