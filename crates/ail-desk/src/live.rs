use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use ail_proto::{Frame, FrameSink, ProtoError, Transport, WsTransport, ws_accept_key};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::{FutureExt, SinkExt, StreamExt};
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{ReadApi, error};
use crate::blocks;
use crate::hub::INVALID_ARGUMENT;
use crate::push::{ChangeKind, Push, PushSubscription, Received};

const PING: Duration = Duration::from_secs(15);
const NOT_FOUND: &str = "NOT_FOUND";

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum FromPage {
    Watch {
        watch_id: i64,
        session_id: String,
        after_seq: i64,
    },
    Unwatch {
        watch_id: i64,
    },
}

struct Watch {
    session: String,
    sent: i64,
}

#[derive(Default)]
struct Watches {
    used: BTreeSet<i64>,
    active: BTreeMap<i64, Watch>,
}

fn header_has(headers: &HeaderMap, name: axum::http::HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

pub(crate) fn accept(request: &mut Request, path: &str) -> Result<(OnUpgrade, Response), Response> {
    let headers = request.headers();
    let key = headers.get(SEC_WEBSOCKET_KEY).map(|key| key.as_bytes().to_vec());
    let upgrade_ok = header_has(headers, UPGRADE, "websocket")
        && header_has(headers, CONNECTION, "upgrade")
        && headers
            .get("sec-websocket-version")
            .is_some_and(|version| version.as_bytes() == b"13");
    let Some(key) = key.filter(|_| upgrade_ok) else {
        return Err(error(
            StatusCode::BAD_REQUEST,
            INVALID_ARGUMENT,
            format!("GET {path} is a WebSocket upgrade (version 13)"),
        ));
    };
    let upgrade = hyper::upgrade::on(request);
    let response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header(SEC_WEBSOCKET_ACCEPT, ws_accept_key(&key))
        .body(Body::empty())
        .expect("a 101 response with static headers is valid");
    Ok((upgrade, response))
}

pub(crate) async fn live(State(api): State<Arc<ReadApi>>, mut request: Request) -> Response {
    let pushes = api.push.subscribe();
    let (upgrade, response) = match accept(&mut request, "/api/live") {
        Ok(accepted) => accepted,
        Err(response) => return response,
    };
    let serving = api.clone();
    api.tasks.spawn(async move {
        match upgrade.await {
            Ok(upgraded) => {
                let transport = WsTransport::server(TokioIo::new(upgraded)).await;
                serve(serving, Box::new(transport), pushes).await;
            }
            Err(e) => tracing::warn!(
                event = "live.closed",
                instance = %serving.instance,
                reason = %format!("websocket upgrade failed: {e}"),
            ),
        }
    });
    response
}

async fn send(sink: &mut FrameSink, message: Value) -> Result<(), ProtoError> {
    sink.send(Frame::Text(message.to_string())).await
}

async fn fail(
    sink: &mut FrameSink,
    code: &str,
    message: impl Into<String>,
    watch_id: Option<i64>,
    session: Option<&str>,
) -> Result<(), ProtoError> {
    let message: String = message.into();
    send(
        sink,
        json!({ "t": "error", "code": code, "message": message, "watch_id": watch_id, "session_id": session }),
    )
    .await
}

async fn serve(api: Arc<ReadApi>, transport: Box<dyn Transport>, mut pushes: PushSubscription) {
    let (mut sink, mut stream) = transport.split();
    let mut watches = Watches::default();
    let hello = json!({
        "t": "hello",
        "shell_build": api.ui.shells.active().map(|shell| shell.build.clone()),
        "access_mode": api.access_mode.name(),
    });
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING, PING);
    if let Err(e) = send(&mut sink, hello).await {
        tracing::debug!(event = "live.closed", instance = %api.instance, reason = %e);
        return;
    }
    let reason = loop {
        let step: Result<(), String> = tokio::select! {
            () = api.stop.cancelled() => Err("the desk is shutting down".to_string()),
            frame = stream.next() => match frame {
                None => Err("the page closed the connection".to_string()),
                Some(Err(e)) => Err(format!("reading from the page failed: {e}")),
                Some(Ok(Frame::Text(text))) => from_page(&api, &mut sink, &mut watches, &text).await.map_err(|e| e.to_string()),
                Some(Ok(Frame::Binary(_))) => fail(&mut sink, INVALID_ARGUMENT, "/api/live takes JSON text frames", None, None).await.map_err(|e| e.to_string()),
            },
            received = pushes.next() => match received {
                None => Err("the push port closed".to_string()),
                Some(first) => {
                    let mut batch = vec![first];
                    while let Some(Some(more)) = pushes.next().now_or_never() {
                        batch.push(more);
                    }
                    forward(&api, &mut sink, &mut watches, batch).await
                }
            },
            _ = ping.tick() => send(&mut sink, json!({ "t": "ping" })).await.map_err(|e| e.to_string()),
        };
        if let Err(reason) = step {
            break reason;
        }
    };
    let closed = sink.close().await.err().map(|e| e.to_string());
    tracing::debug!(event = "live.closed", instance = %api.instance, reason = %reason, close_error = ?closed);
}

async fn from_page(
    api: &ReadApi,
    sink: &mut FrameSink,
    watches: &mut Watches,
    text: &str,
) -> Result<(), ProtoError> {
    let message: FromPage = match serde_json::from_str(text) {
        Ok(message) => message,
        Err(e) => {
            return fail(sink, INVALID_ARGUMENT, format!("not a watch or unwatch message: {e}"), None, None).await;
        }
    };
    match message {
        FromPage::Unwatch { watch_id } => {
            watches.active.remove(&watch_id);
            Ok(())
        }
        FromPage::Watch {
            watch_id,
            session_id,
            after_seq,
        } => watch(api, sink, watches, watch_id, session_id, after_seq).await,
    }
}

async fn watch(
    api: &ReadApi,
    sink: &mut FrameSink,
    watches: &mut Watches,
    watch_id: i64,
    session: String,
    after_seq: i64,
) -> Result<(), ProtoError> {
    let refuse = |message: String| (INVALID_ARGUMENT, message);
    let refused = if watch_id < 0 {
        Some(refuse(format!("watch_id {watch_id} is negative")))
    } else if !watches.used.insert(watch_id) {
        Some(refuse(format!("watch_id {watch_id} was used on this connection already")))
    } else if after_seq < 0 {
        Some(refuse(format!("after_seq {after_seq} is negative")))
    } else {
        None
    };
    if let Some((code, message)) = refused {
        return fail(sink, code, message, Some(watch_id), Some(&session)).await;
    }
    let upto = match blocks::session_exists(&api.store, &session).await {
        Ok(true) => blocks::last_seq(&api.store, &session).await,
        Ok(false) => {
            let message = format!("no session {session}");
            return fail(sink, NOT_FOUND, message, Some(watch_id), Some(&session)).await;
        }
        Err(e) => Err(e),
    };
    let upto = match upto {
        Ok(upto) => upto,
        Err(e) => return fail(sink, e.code(), e.to_string(), Some(watch_id), Some(&session)).await,
    };
    let Some(sent) = send_blocks(api, sink, watch_id, &session, after_seq, upto).await? else {
        return Ok(());
    };
    send(
        sink,
        json!({ "t": "caught_up", "watch_id": watch_id, "session_id": session, "seq": upto }),
    )
    .await?;
    watches.active.insert(watch_id, Watch { session, sent });
    Ok(())
}

async fn send_blocks(
    api: &ReadApi,
    sink: &mut FrameSink,
    watch_id: i64,
    session: &str,
    mut sent: i64,
    upto: i64,
) -> Result<Option<i64>, ProtoError> {
    loop {
        let batch = match blocks::batch(&api.store, session, sent, upto).await {
            Ok(batch) => batch,
            Err(e) => {
                fail(sink, e.code(), e.to_string(), Some(watch_id), Some(session)).await?;
                return Ok(None);
            }
        };
        let Some((last, _)) = batch.last() else {
            return Ok(Some(sent));
        };
        sent = *last;
        let items: Vec<Value> = batch.into_iter().map(|(_, item)| item).collect();
        send(
            sink,
            json!({ "t": "blocks", "watch_id": watch_id, "session_id": session, "blocks": items }),
        )
        .await?;
    }
}

async fn forward(
    api: &ReadApi,
    sink: &mut FrameSink,
    watches: &mut Watches,
    batch: Vec<Received>,
) -> Result<(), String> {
    let mut changed: Vec<(ChangeKind, Option<String>)> = Vec::new();
    for received in batch {
        match received {
            Received::Missed(missed) => {
                tracing::warn!(
                    event = "live.closed",
                    instance = %api.instance,
                    reason = "the page fell behind the push port",
                    missed,
                );
                return Err(format!("missed {missed} pushes; the page reconnects and reads again"));
            }
            Received::Push(Push::Changed { kind, id }) => {
                if changed.iter().any(|(k, i)| *k == kind && *i == id) {
                    continue;
                }
                changed.push((kind, id.clone()));
                if kind == ChangeKind::Session
                    && let Some(session) = &id
                {
                    let ids: Vec<i64> = watches
                        .active
                        .iter()
                        .filter(|(_, watch)| watch.session == *session)
                        .map(|(id, _)| *id)
                        .collect();
                    for watch_id in ids {
                        let from = watches.active[&watch_id].sent;
                        let sent = send_blocks(api, sink, watch_id, session, from, i64::MAX)
                            .await
                            .map_err(|e| e.to_string())?;
                        match sent {
                            Some(sent) => watches.active.insert(watch_id, Watch { session: session.clone(), sent }),
                            None => watches.active.remove(&watch_id),
                        };
                    }
                }
                send(sink, json!({ "t": "changed", "kind": kind, "id": id }))
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Received::Push(Push::Delta {
                session_id,
                turn_id,
                kind,
                text,
            }) => {
                if watches.active.values().any(|watch| watch.session == session_id) {
                    send(
                        sink,
                        json!({ "t": "delta", "session_id": session_id, "turn_id": turn_id, "kind": kind, "text": text }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                }
            }
            Received::Push(Push::Interaction(interaction)) => {
                let mut frame = json!(interaction);
                frame["t"] = json!("interaction");
                send(sink, frame).await.map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}
