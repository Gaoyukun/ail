use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt, future};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message};

use crate::codec::Frame;
use crate::error::{ErrBody, LINK_CLOSED, LINK_DIAL_FAILED, PROTO_FRAME_TOO_LARGE, ProtoError};
use crate::registry::FRAME_MAX_BYTES;
use crate::tls::{self, Identity};
use crate::transport::{DialTarget, Dialer, FrameSink, FrameStream, Transport};

pub const LINK_PATH: &str = "/link";
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);

pub struct WsTransport {
    sink: FrameSink,
    stream: FrameStream,
}

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(FRAME_MAX_BYTES))
        .max_frame_size(Some(FRAME_MAX_BYTES))
}

fn stream_error(err: tungstenite::Error) -> Option<ProtoError> {
    match err {
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => None,
        tungstenite::Error::Capacity(e) => Some(ProtoError::new(
            PROTO_FRAME_TOO_LARGE,
            format!("websocket message exceeds the {FRAME_MAX_BYTES} byte limit: {e}"),
        )),
        other => Some(ProtoError::new(
            LINK_CLOSED,
            format!("websocket read failed: {other}"),
        )),
    }
}

impl WsTransport {
    fn wrap<S>(ws: WebSocketStream<S>) -> WsTransport
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (sink, stream) = ws.split();
        let sink = sink
            .with(|frame: Frame| {
                future::ready(Ok::<_, tungstenite::Error>(match frame {
                    Frame::Text(text) => Message::Text(text.into()),
                    Frame::Binary(bytes) => Message::Binary(bytes.into()),
                }))
            })
            .sink_map_err(|e| ProtoError::new(LINK_CLOSED, format!("websocket write failed: {e}")));
        let stream = stream
            .filter_map(|item| {
                future::ready(match item {
                    Ok(Message::Text(text)) => Some(Ok(Frame::Text(text.as_str().to_owned()))),
                    Ok(Message::Binary(bytes)) => Some(Ok(Frame::Binary(bytes.to_vec()))),
                    Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => None,
                    Ok(Message::Close(_)) => None,
                    Err(e) => stream_error(e).map(Err),
                })
            });
        WsTransport {
            sink: Box::pin(sink),
            stream: Box::pin(stream),
        }
    }

    pub async fn server<S>(io: S) -> WsTransport
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        WsTransport::wrap(WebSocketStream::from_raw_socket(io, Role::Server, Some(ws_config())).await)
    }

    pub async fn connect(desk: &str, identity: &Identity) -> Result<WsTransport, ProtoError> {
        let config = tls::client_config(identity)?;
        let dial = async {
            let tcp = TcpStream::connect(desk)
                .await
                .map_err(|e| dial_error(desk, format!("TCP connect: {e}")))?;
            let tls = TlsConnector::from(config)
                .connect(tls::server_name(), tcp)
                .await
                .map_err(|e| dial_error(desk, format!("TLS handshake: {e}")))?;
            let url = format!("wss://{desk}{LINK_PATH}");
            match tokio_tungstenite::client_async_with_config(url, tls, Some(ws_config())).await {
                Ok((ws, _)) => Ok(WsTransport::wrap(ws)),
                Err(tungstenite::Error::Http(response)) => {
                    let status = response.status();
                    let body: &[u8] = match response.body() {
                        Some(body) => body,
                        None => &[],
                    };
                    Err(match serde_json::from_slice::<ErrBody>(body) {
                        Ok(err) => ProtoError::remote(err),
                        Err(_) => dial_error(
                            desk,
                            format!(
                                "websocket upgrade refused with HTTP {status}: {}",
                                String::from_utf8_lossy(body)
                            ),
                        ),
                    })
                }
                Err(e) => Err(dial_error(desk, format!("websocket handshake: {e}"))),
            }
        };
        match tokio::time::timeout(DIAL_TIMEOUT, dial).await {
            Ok(result) => result,
            Err(_) => Err(dial_error(
                desk,
                format!("no link within {} s", DIAL_TIMEOUT.as_secs()),
            )),
        }
    }
}

fn dial_error(desk: &str, detail: String) -> ProtoError {
    ProtoError::new(LINK_DIAL_FAILED, format!("{desk}: {detail}"))
}

impl Transport for WsTransport {
    fn split(self: Box<Self>) -> (FrameSink, FrameStream) {
        (self.sink, self.stream)
    }
}

pub fn ws_accept_key(key: &[u8]) -> String {
    tungstenite::handshake::derive_accept_key(key)
}

pub struct WsDialer;

impl Dialer for WsDialer {
    fn dial<'a>(
        &'a self,
        target: &'a DialTarget,
    ) -> BoxFuture<'a, Result<Box<dyn Transport>, ProtoError>> {
        Box::pin(async move {
            let transport = WsTransport::connect(&target.desk, &target.identity).await?;
            Ok(Box::new(transport) as Box<dyn Transport>)
        })
    }
}
