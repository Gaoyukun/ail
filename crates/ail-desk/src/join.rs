use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ail_proto::{
    ErrBody, LINK_CLOSED, PAIR_PATH, PairRequest, WsTransport, fingerprint, ws_accept_key,
};
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json, Router};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::cidr::peer_addr;
use crate::hub::{CLIENT_UNKNOWN, Hub, INVALID_ARGUMENT, Refusal};

const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const ACCEPT_RETRY: Duration = Duration::from_secs(1);
pub(crate) const LINK_CERT_REQUIRED: &str = "LINK_CERT_REQUIRED";
pub(crate) const LINK_TLS_REJECTED: &str = "LINK_TLS_REJECTED";

#[derive(Clone)]
struct PeerCert(Option<String>);

#[derive(Clone)]
pub(crate) struct JoinedClient(pub(crate) Option<String>);

pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    hub: Arc<Hub>,
    cancel: CancellationToken,
) -> io::Result<()> {
    let acceptor = TlsAcceptor::from(hub.tls().server());
    let connections = TaskTracker::new();
    loop {
        let accepted = tokio::select! {
            _ = cancel.cancelled() => break,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((tcp, peer)) => {
                connections.spawn(connection(
                    acceptor.clone(),
                    tcp,
                    peer,
                    router.clone(),
                    hub.clone(),
                    cancel.clone(),
                ));
            }
            Err(e) => {
                tracing::error!(
                    event = "desk.listen.accept_failed",
                    instance = %hub.instance(),
                    plane = "join",
                    detail = %e,
                );
                tokio::time::sleep(ACCEPT_RETRY).await;
            }
        }
    }
    connections.close();
    connections.wait().await;
    Ok(())
}

fn tls_rejected(hub: &Hub, peer: SocketAddr, code: &str, detail: String) {
    tracing::warn!(
        event = "link.rejected",
        instance = %hub.instance(),
        client = "",
        peer_addr = %peer,
        code,
        detail = %detail,
    );
}

async fn connection(
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    peer: SocketAddr,
    router: Router,
    hub: Arc<Hub>,
    cancel: CancellationToken,
) {
    let tls = match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
        Ok(Ok(tls)) => tls,
        Ok(Err(e)) => {
            tls_rejected(&hub, peer, LINK_TLS_REJECTED, e.to_string());
            return;
        }
        Err(_) => {
            tls_rejected(
                &hub,
                peer,
                LINK_TLS_REJECTED,
                format!("no TLS handshake within {} s", TLS_HANDSHAKE_TIMEOUT.as_secs()),
            );
            return;
        }
    };
    let cert = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certs| certs.first())
        .map(|cert| fingerprint(cert));
    let router = router
        .layer(Extension(ConnectInfo(peer)))
        .layer(Extension(PeerCert(cert)));
    let served = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(tls), TowerToHyperService::new(router))
        .with_upgrades();
    tokio::pin!(served);
    let outcome = tokio::select! {
        outcome = served.as_mut() => outcome,
        _ = cancel.cancelled() => {
            served.as_mut().graceful_shutdown();
            served.await
        }
    };
    if let Err(e) = outcome {
        tracing::debug!(
            event = "desk.join_connection_error",
            instance = %hub.instance(),
            peer_addr = %peer,
            detail = %e,
        );
    }
}

fn refusal(status: u16, body: ErrBody) -> Response {
    let status = StatusCode::from_u16(status).expect("refusal statuses are valid HTTP codes");
    (status, Json(body)).into_response()
}

fn link_refused(
    hub: &Hub,
    peer: SocketAddr,
    client: &str,
    status: u16,
    code: &str,
    detail: String,
) -> Response {
    tracing::warn!(
        event = "link.rejected",
        instance = %hub.instance(),
        client,
        peer_addr = %peer,
        code,
        detail = %detail,
    );
    refusal(status, ErrBody::new(code, detail))
}

pub(crate) async fn cert_guard(
    State(hub): State<Arc<Hub>>,
    mut request: Request,
    next: Next,
) -> Response {
    let peer = peer_addr(&request);
    let cert = request
        .extensions()
        .get::<PeerCert>()
        .expect("every join connection records its client certificate")
        .0
        .clone();
    let client = match cert {
        None if request.uri().path() == PAIR_PATH => None,
        None => {
            return link_refused(
                &hub,
                peer,
                "",
                401,
                LINK_CERT_REQUIRED,
                format!(
                    "{} requires the client certificate issued at join",
                    request.uri().path()
                ),
            );
        }
        Some(cert) => match hub.client_by_fingerprint(&cert).await {
            Ok(Some(client)) => Some(client),
            Ok(None) => {
                return link_refused(
                    &hub,
                    peer,
                    "",
                    401,
                    CLIENT_UNKNOWN,
                    format!(
                        "no joined client holds the certificate {cert}; it was revoked or never issued by this desk"
                    ),
                );
            }
            Err(err) => return link_refused(&hub, peer, "", 500, err.code(), err.to_string()),
        },
    };
    request.extensions_mut().insert(JoinedClient(client));
    next.run(request).await
}

pub(crate) async fn pair(
    State(hub): State<Arc<Hub>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    body: Bytes,
) -> Response {
    let request: PairRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(e) => {
            return join_rejected(
                &hub,
                peer,
                Refusal {
                    status: 400,
                    body: ErrBody::new(INVALID_ARGUMENT, format!("pair request: {e}")),
                },
            );
        }
    };
    let name = request.name.clone();
    match hub.pair(request).await {
        Ok(response) => {
            tracing::info!(
                event = "link.join_paired",
                instance = %hub.instance(),
                client = %name,
                peer_addr = %peer,
            );
            (StatusCode::OK, Json(response)).into_response()
        }
        Err(refused) => join_rejected(&hub, peer, refused),
    }
}

fn join_rejected(hub: &Hub, peer: SocketAddr, refused: Refusal) -> Response {
    let level_is_error = refused.status >= 500;
    if level_is_error {
        tracing::error!(
            event = "link.join_rejected",
            instance = %hub.instance(),
            peer_addr = %peer,
            code = %refused.body.code,
            detail = %refused.body.message,
        );
    } else {
        tracing::warn!(
            event = "link.join_rejected",
            instance = %hub.instance(),
            peer_addr = %peer,
            code = %refused.body.code,
            detail = %refused.body.message,
        );
    }
    refusal(refused.status, refused.body)
}

fn header_has(headers: &HeaderMap, name: impl axum::http::header::AsHeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

pub(crate) async fn link(
    State(hub): State<Arc<Hub>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(JoinedClient(client)): Extension<JoinedClient>,
    mut request: Request,
) -> Response {
    if hub.is_stopping() {
        return refusal(
            503,
            ErrBody::new(LINK_CLOSED, "the desk is shutting down"),
        );
    }
    let client = client.expect("the certificate guard admits /link only for a joined client");
    let headers = request.headers();
    let key = headers.get(SEC_WEBSOCKET_KEY).map(|key| key.as_bytes().to_vec());
    let upgrade_ok = header_has(headers, UPGRADE, "websocket")
        && header_has(headers, CONNECTION, "upgrade")
        && headers
            .get("sec-websocket-version")
            .is_some_and(|version| version.as_bytes() == b"13");
    let Some(key) = key.filter(|_| upgrade_ok) else {
        return link_refused(
            &hub,
            peer,
            &client,
            400,
            INVALID_ARGUMENT,
            "the link is a WebSocket upgrade (version 13)".to_string(),
        );
    };
    let upgrade = hyper::upgrade::on(&mut request);
    let serving = hub.clone();
    let name = client.clone();
    hub.spawn(async move {
        match upgrade.await {
            Ok(upgraded) => {
                let transport = WsTransport::server(TokioIo::new(upgraded)).await;
                serving.serve_link(Box::new(transport), name).await;
            }
            Err(e) => {
                tracing::warn!(
                    event = "link.rejected",
                    instance = %serving.instance(),
                    client = %name,
                    peer_addr = %peer,
                    code = LINK_CLOSED,
                    detail = %format!("websocket upgrade failed: {e}"),
                );
            }
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header(SEC_WEBSOCKET_ACCEPT, ws_accept_key(&key))
        .body(Body::empty())
        .expect("a 101 response with static headers is valid")
}
