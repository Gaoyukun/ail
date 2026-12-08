use std::pin::Pin;

use futures_channel::mpsc;
use futures_util::future::BoxFuture;
use futures_util::{Sink, SinkExt, Stream, StreamExt};

use crate::codec::Frame;
use crate::error::{LINK_CLOSED, ProtoError};
use crate::tls::Identity;

pub type FrameSink = Pin<Box<dyn Sink<Frame, Error = ProtoError> + Send>>;
pub type FrameStream = Pin<Box<dyn Stream<Item = Result<Frame, ProtoError>> + Send>>;

pub trait Transport: Send {
    fn split(self: Box<Self>) -> (FrameSink, FrameStream);
}

pub struct MemTransport {
    sink: FrameSink,
    stream: FrameStream,
}

impl MemTransport {
    pub fn pair() -> (MemTransport, MemTransport) {
        let (a_tx, a_rx) = mpsc::unbounded::<Frame>();
        let (b_tx, b_rx) = mpsc::unbounded::<Frame>();
        (MemTransport::new(a_tx, b_rx), MemTransport::new(b_tx, a_rx))
    }

    fn new(tx: mpsc::UnboundedSender<Frame>, rx: mpsc::UnboundedReceiver<Frame>) -> MemTransport {
        MemTransport {
            sink: Box::pin(tx.sink_map_err(|e| {
                ProtoError::new(LINK_CLOSED, format!("the in-process peer is gone: {e}"))
            })),
            stream: Box::pin(rx.map(Ok)),
        }
    }
}

impl Transport for MemTransport {
    fn split(self: Box<Self>) -> (FrameSink, FrameStream) {
        (self.sink, self.stream)
    }
}

#[derive(Clone)]
pub struct DialTarget {
    pub desk: String,
    pub identity: Identity,
}

pub trait Dialer: Send + Sync {
    fn dial<'a>(
        &'a self,
        target: &'a DialTarget,
    ) -> BoxFuture<'a, Result<Box<dyn Transport>, ProtoError>>;
}
