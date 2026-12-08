use std::io;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ClientCapabilities, CompleteElicitationNotification, CreateElicitationRequest,
    CreateElicitationResponse, ElicitationAction, FileSystemCapabilities, Implementation,
    InitializeRequest, InitializeResponse, PermissionOptionKind, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
};
use agent_client_protocol::{
    Agent, Client, Lines, UntypedMessage, on_receive_notification, on_receive_request,
};
use futures_util::{sink, stream};
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::process::{ProcessTree, TreeCommand};

use super::transport::Adapter;
use super::wire::Wire;

const INITIALIZE_LIMIT: Duration = Duration::from_secs(60);

pub(crate) struct Peer {
    pub adapter: Arc<Adapter>,
    pub cx: ConnectionTo<Agent>,
    _driver: Driver,
}

#[derive(Debug)]
pub(crate) struct RpcFailure {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
    pub disconnected: bool,
}

impl RpcFailure {
    pub fn describe(&self) -> String {
        match &self.data {
            Some(data) => format!("{} ({data})", self.message),
            None => self.message.clone(),
        }
    }
}

impl Peer {
    pub async fn spawn(
        tree: &dyn ProcessTree,
        command: &TreeCommand,
        wire: Arc<Wire>,
        preference: Vec<String>,
        hidden: &[String],
    ) -> io::Result<Peer> {
        let (adapter, stdout) = Adapter::spawn(tree, command, Arc::clone(&wire), hidden)?;
        let outgoing = sink::unfold(Arc::clone(&adapter), |adapter, line: String| async move {
            adapter.send(line).await?;
            Ok::<_, io::Error>(adapter)
        });
        let incoming = stream::unfold(stdout, |mut stdout| async move {
            let line = stdout.recv().await?;
            Some((line, stdout))
        });
        let (cx_tx, cx_rx) = oneshot::channel();
        let session = wire.session().to_string();
        let instance = wire.instance().to_string();
        let permission_wire = Arc::clone(&wire);
        let elicitation_wire = wire;
        let driver = tokio::spawn(async move {
            let builder = Client
                .v1()
                .name("ail")
                .on_receive_request(
                    async move |req: RequestPermissionRequest, responder, _cx| {
                        let (response, option_id) = decide_permission(&req, &preference);
                        let raw = serde_json::to_value(&req).unwrap_or_else(|e| {
                            Value::String(format!("unserializable permission request: {e}"))
                        });
                        permission_wire.permission(raw, option_id, true);
                        responder.respond(response)
                    },
                    on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: CreateElicitationRequest, responder, _cx| {
                        let raw = serde_json::to_value(&req).unwrap_or_else(|e| {
                            Value::String(format!("unserializable elicitation request: {e}"))
                        });
                        elicitation_wire.elicitation(raw);
                        responder.respond(CreateElicitationResponse::new(ElicitationAction::Decline))
                    },
                    on_receive_request!(),
                )
                .on_receive_notification(
                    async move |_req: CompleteElicitationNotification, _cx| Ok(()),
                    on_receive_notification!(),
                )
                .on_receive_notification(
                    async move |_req: UntypedMessage, _cx| Ok(()),
                    on_receive_notification!(),
                );
            let result = builder
                .connect_with(Lines::new(outgoing, incoming), async move |cx| {
                    if cx_tx.send(cx).is_err() {
                        return Ok(());
                    }
                    std::future::pending().await
                })
                .await;
            if let Err(e) = result {
                tracing::warn!(
                    event = "harness.transport_ended",
                    instance = %instance,
                    session_id = %session,
                    error = %e,
                );
            }
        });
        let driver = Driver(driver);
        match cx_rx.await {
            Ok(cx) => Ok(Peer {
                adapter,
                cx,
                _driver: driver,
            }),
            Err(_) => Err(io::Error::other(
                "the ACP connection ended before it was established",
            )),
        }
    }

    pub async fn initialize(&self) -> Result<InitializeResponse, RpcFailure> {
        let capabilities = ClientCapabilities::new()
            .fs(FileSystemCapabilities::new()
                .read_text_file(false)
                .write_text_file(false))
            .terminal(false);
        let request = InitializeRequest::new(ProtocolVersion::V1)
            .client_capabilities(capabilities)
            .client_info(Implementation::new("ail", env!("CARGO_PKG_VERSION")));
        match timeout(
            INITIALIZE_LIMIT,
            self.rpc(self.cx.send_request(request).block_task()),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => Err(RpcFailure {
                code: 0,
                message: format!(
                    "initialize got no answer within {} seconds",
                    INITIALIZE_LIMIT.as_secs()
                ),
                data: None,
                disconnected: false,
            }),
        }
    }

    pub async fn rpc<T>(
        &self,
        request: impl Future<Output = agent_client_protocol::Result<T>>,
    ) -> Result<T, RpcFailure> {
        request.await.map_err(|error| {
            let disconnected = self.adapter.exited().is_some()
                || self.cx.is_incoming_closed()
                || agent_client_protocol::is_incoming_transport_closed(&error)
                || agent_client_protocol::is_connection_terminated(&error);
            RpcFailure {
                code: i64::from(i32::from(error.code)),
                message: self.adapter.redact(&error.message),
                data: error.data.clone(),
                disconnected,
            }
        })
    }
}

struct Driver(JoinHandle<()>);

impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn kind_name(kind: &PermissionOptionKind) -> String {
    match serde_json::to_value(kind) {
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

pub(crate) fn decide_permission(
    req: &RequestPermissionRequest,
    preference: &[String],
) -> (RequestPermissionResponse, Option<String>) {
    let by_preference = preference.iter().find_map(|wanted| {
        req.options
            .iter()
            .find(|option| option.option_id.to_string() == *wanted)
            .or_else(|| {
                req.options
                    .iter()
                    .find(|option| kind_name(&option.kind) == *wanted)
            })
    });
    let chosen = by_preference.or_else(|| {
        req.options.iter().find(|option| {
            matches!(
                option.kind,
                PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways
            )
        })
    });
    match chosen {
        Some(option) => (
            RequestPermissionResponse::new(RequestPermissionOutcome::Selected(
                SelectedPermissionOutcome::new(option.option_id.clone()),
            )),
            Some(option.option_id.to_string()),
        ),
        None => (
            RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
            None,
        ),
    }
}
