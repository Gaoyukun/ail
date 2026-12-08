use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use ipnet::IpNet;

use crate::api::error;
use crate::config::Plane;

pub(crate) const CIDR_FORBIDDEN: &str = "CIDR_FORBIDDEN";
const SHARE_PREFIX: &str = "/s/";

pub(crate) struct Cidr {
    instance: String,
    plane: Plane,
    allow: Vec<IpNet>,
}

impl Cidr {
    pub(crate) fn new(instance: String, plane: Plane, allow: Vec<IpNet>) -> Cidr {
        Cidr {
            instance,
            plane,
            allow,
        }
    }

    fn admits(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        self.allow.is_empty() || self.allow.iter().any(|net| net.contains(&peer))
    }
}

pub(crate) fn peer_addr(request: &Request) -> SocketAddr {
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .expect("every listener records the TCP peer address of its connections")
        .0
}

fn loggable_path(path: &str) -> String {
    match path.strip_prefix(SHARE_PREFIX) {
        Some(rest) => match rest.split_once('/') {
            Some((_, file)) => format!("{SHARE_PREFIX}{{token}}/{file}"),
            None => format!("{SHARE_PREFIX}{{token}}"),
        },
        None => path.to_string(),
    }
}

pub(crate) async fn guard(State(cidr): State<Arc<Cidr>>, request: Request, next: Next) -> Response {
    let peer = peer_addr(&request);
    if cidr.admits(peer.ip()) {
        return next.run(request).await;
    }
    tracing::warn!(
        event = "http.cidr_denied",
        instance = %cidr.instance,
        plane = cidr.plane.name(),
        peer_addr = %peer,
        path = %loggable_path(request.uri().path()),
    );
    error(
        StatusCode::FORBIDDEN,
        CIDR_FORBIDDEN,
        format!(
            "{} is not in the source CIDR allow list of the {} plane",
            peer.ip(),
            cidr.plane.name()
        ),
    )
}
