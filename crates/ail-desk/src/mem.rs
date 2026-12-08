use std::sync::{Arc, Weak};

use ail_proto::{
    DialTarget, Dialer, ErrBody, LINK_DIAL_FAILED, MemTransport, ProtoError, Transport,
};
use futures_util::future::BoxFuture;

use crate::hub::{CLIENT_UNKNOWN, Hub};

#[derive(Clone)]
pub struct MemDialer {
    hub: Weak<Hub>,
}

impl MemDialer {
    pub(crate) fn new(hub: &Arc<Hub>) -> MemDialer {
        MemDialer {
            hub: Arc::downgrade(hub),
        }
    }
}

impl Dialer for MemDialer {
    fn dial<'a>(
        &'a self,
        target: &'a DialTarget,
    ) -> BoxFuture<'a, Result<Box<dyn Transport>, ProtoError>> {
        Box::pin(async move {
            let hub = match self.hub.upgrade() {
                Some(hub) if !hub.is_stopping() => hub,
                _ => {
                    return Err(ProtoError::new(
                        LINK_DIAL_FAILED,
                        "the in-process desk has shut down",
                    ));
                }
            };
            let fingerprint = target.identity.fingerprint();
            let client = match hub.client_by_fingerprint(&fingerprint).await {
                Ok(Some(client)) => client,
                Ok(None) => {
                    let body = ErrBody::new(
                        CLIENT_UNKNOWN,
                        format!("no joined client holds the certificate {fingerprint}"),
                    );
                    tracing::warn!(
                        event = "link.rejected",
                        instance = %hub.instance(),
                        client = "",
                        peer_addr = "mem",
                        code = %body.code,
                        detail = %body.message,
                    );
                    return Err(ProtoError::remote(body));
                }
                Err(err) => return Err(ProtoError::new(err.code(), err.to_string())),
            };
            let (near, far) = MemTransport::pair();
            let serving = hub.clone();
            hub.spawn(async move { serving.serve_link(Box::new(far), client).await });
            Ok(Box::new(near) as Box<dyn Transport>)
        })
    }
}
