use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::codec::{Decoded, Decoder, Frame, encode};
use crate::error::{
    CAPABILITY_NOT_NEGOTIATED, ErrBody, LINK_CLOSED, LINK_TIMEOUT, PROTO_DECODE_ERROR,
    PROTO_UNKNOWN_MESSAGE, PROTO_UNMATCHED_RESPONSE, ProtoError,
};
use crate::fam::link::{Bye, Hello, ProtoRange, Welcome};
use crate::msg::{Empty, Msg};
use crate::registry::{self, CAPABILITIES, Kind, MsgType, PROTO_MAX, PROTO_MIN, Side};
use crate::transport::{FrameSink, FrameStream, Transport};

#[derive(Debug, Clone)]
pub struct LinkConfig {
    pub instance: String,
    pub client: String,
    pub heartbeat: Duration,
    pub misses: u32,
    pub request_timeout: Duration,
}

impl LinkConfig {
    pub fn new(instance: impl Into<String>, client: impl Into<String>) -> LinkConfig {
        LinkConfig {
            instance: instance.into(),
            client: client.into(),
            heartbeat: Duration::from_secs(15),
            misses: 3,
            request_timeout: Duration::from_secs(60),
        }
    }
}

pub enum Inbound {
    Request(Request),
    Oneway(Msg),
}

pub struct Request {
    pub id: u64,
    pub msg: Msg,
    link: Link,
}

impl Request {
    pub fn link(&self) -> &Link {
        &self.link
    }

    pub fn reply(self, msg: Msg) -> Result<(), ProtoError> {
        let ty = msg.ty();
        let answers = msg.fam() == self.msg.fam()
            && (ty.t == "err" || self.msg.ty().reply == Some(ty.t))
            && ty.sent_by(self.link.shared.side);
        if !answers {
            return Err(ProtoError::new(
                PROTO_UNKNOWN_MESSAGE,
                format!(
                    "{}.{} cannot answer {}.{}",
                    msg.fam(),
                    ty.t,
                    self.msg.fam(),
                    self.msg.t()
                ),
            )
            .at(msg.fam(), ty.t));
        }
        let id = self.link.shared.next_id();
        self.link.shared.enqueue(encode(id, Some(self.id), &msg)?)
    }

    pub fn fail(self, err: ErrBody) -> Result<(), ProtoError> {
        let msg = Msg::err(self.msg.fam(), err)?;
        self.reply(msg)
    }
}

pub struct Incoming {
    rx: mpsc::UnboundedReceiver<Inbound>,
}

impl Incoming {
    pub async fn next(&mut self) -> Option<Inbound> {
        self.rx.recv().await
    }
}

enum Outgoing {
    Frame(Frame),
    Close,
}

struct Pending {
    ty: &'static MsgType,
    done: oneshot::Sender<Result<Msg, ProtoError>>,
}

struct Shared {
    side: Side,
    config: LinkConfig,
    caps: Vec<String>,
    out: mpsc::UnboundedSender<Outgoing>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, Pending>>,
    closed: CancellationToken,
    flushed: CancellationToken,
    reason: Mutex<Option<ProtoError>>,
    last_rx: Mutex<Instant>,
    incoming: Mutex<Option<Incoming>>,
}

#[derive(Clone)]
pub struct Link {
    shared: Arc<Shared>,
}

impl Shared {
    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    fn enqueue(&self, frame: Frame) -> Result<(), ProtoError> {
        if self.closed.is_cancelled() {
            return Err(self.closed_error());
        }
        self.out
            .send(Outgoing::Frame(frame))
            .map_err(|_| self.closed_error())
    }

    fn closed_error(&self) -> ProtoError {
        let reason = self.reason.lock().expect("link reason mutex poisoned");
        match reason.as_ref() {
            Some(reason) => ProtoError::new(LINK_CLOSED, format!("the link closed: {reason}")),
            None => ProtoError::new(LINK_CLOSED, "the link closed"),
        }
    }

    fn close_with(&self, err: ProtoError, send_bye: bool) {
        {
            let mut reason = self.reason.lock().expect("link reason mutex poisoned");
            if reason.is_some() {
                return;
            }
            *reason = Some(err.clone());
        }
        let mut queued = Ok(());
        if send_bye {
            queued = Msg::new(
                "link",
                "bye",
                Bye {
                    reason: err.to_string(),
                },
            )
            .and_then(|bye| encode(self.next_id(), None, &bye))
            .and_then(|frame| {
                self.out
                    .send(Outgoing::Frame(frame))
                    .map_err(|_| ProtoError::new(LINK_CLOSED, "the writer already stopped"))
            });
        }
        let stopped = self.out.send(Outgoing::Close).is_err();
        self.closed.cancel();
        if stopped {
            self.flushed.cancel();
        }
        let pending: Vec<Pending> = self
            .pending
            .lock()
            .expect("link pending mutex poisoned")
            .drain()
            .map(|(_, pending)| pending)
            .collect();
        for pending in pending {
            if pending
                .done
                .send(Err(ProtoError::new(
                    LINK_CLOSED,
                    format!("the link closed before the response: {err}"),
                )))
                .is_err()
            {
                tracing::debug!(
                    event = "link.request_abandoned",
                    instance = %self.config.instance,
                    client = %self.config.client,
                );
            }
        }
        tracing::info!(
            event = "link.closed",
            instance = %self.config.instance,
            client = %self.config.client,
            side = self.side.name(),
            code = %err.code,
            reason = %err,
            bye_queued = send_bye && queued.is_ok(),
        );
    }

    fn violation(&self, err: &ProtoError) {
        log_violation(&self.config, self.side, err);
    }

    fn reply_error(&self, err: &ProtoError) -> Result<(), ProtoError> {
        let Some(id) = err.request else {
            return Ok(());
        };
        let fam = registry::family(&err.fam).unwrap_or("link");
        let msg = Msg::err(fam, err.body())?;
        self.enqueue(encode(self.next_id(), Some(id), &msg)?)
    }
}

struct PendingGuard<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.shared
            .pending
            .lock()
            .expect("link pending mutex poisoned")
            .remove(&self.id);
    }
}

impl Link {
    pub fn side(&self) -> Side {
        self.shared.side
    }

    pub fn client(&self) -> &str {
        &self.shared.config.client
    }

    pub fn caps(&self) -> &[String] {
        &self.shared.caps
    }

    pub fn incoming(&self) -> Incoming {
        self.shared
            .incoming
            .lock()
            .expect("link incoming mutex poisoned")
            .take()
            .expect("Link::incoming is taken once per link")
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.is_cancelled()
    }

    pub fn close_reason(&self) -> Option<ProtoError> {
        self.shared
            .reason
            .lock()
            .expect("link reason mutex poisoned")
            .clone()
    }

    pub async fn closed(&self) -> ProtoError {
        self.shared.closed.cancelled().await;
        self.close_reason()
            .expect("a cancelled link always records its reason")
    }

    pub async fn close(&self, reason: &str) {
        self.shared
            .close_with(ProtoError::new(LINK_CLOSED, reason), true);
        self.shared.flushed.cancelled().await;
    }

    fn check_outgoing(&self, msg: &Msg, kind: Kind) -> Result<(), ProtoError> {
        let ty = msg.ty();
        if ty.kind != kind || !ty.sent_by(self.shared.side) {
            return Err(ProtoError::new(
                PROTO_UNKNOWN_MESSAGE,
                format!(
                    "the {} does not send this type as a {kind:?}",
                    self.shared.side.name()
                ),
            )
            .at(msg.fam(), ty.t));
        }
        if let Some(cap) = ty.cap
            && !self.shared.caps.iter().any(|have| have == cap)
        {
            return Err(ProtoError::new(
                CAPABILITY_NOT_NEGOTIATED,
                format!("capability {cap} was not negotiated for this link"),
            )
            .at(msg.fam(), ty.t));
        }
        Ok(())
    }

    pub async fn request(&self, msg: Msg) -> Result<Msg, ProtoError> {
        self.check_outgoing(&msg, Kind::Request)?;
        let shared = &*self.shared;
        let id = shared.next_id();
        let (done, answer) = oneshot::channel();
        shared
            .pending
            .lock()
            .expect("link pending mutex poisoned")
            .insert(
                id,
                Pending {
                    ty: msg.ty(),
                    done,
                },
            );
        let _guard = PendingGuard { shared, id };
        if shared.closed.is_cancelled() {
            return Err(shared.closed_error());
        }
        shared.enqueue(encode(id, None, &msg)?)?;
        let wait = async {
            match answer.await {
                Ok(result) => result,
                Err(_) => Err(shared.closed_error()),
            }
        };
        if msg.ty().long {
            return wait.await;
        }
        match tokio::time::timeout(shared.config.request_timeout, wait).await {
            Ok(result) => result,
            Err(_) => Err(ProtoError::new(
                LINK_TIMEOUT,
                format!(
                    "no response within {} s",
                    shared.config.request_timeout.as_secs()
                ),
            )
            .at(msg.fam(), msg.t())),
        }
    }

    pub fn send(&self, msg: Msg) -> Result<(), ProtoError> {
        self.check_outgoing(&msg, Kind::Oneway)?;
        self.shared
            .enqueue(encode(self.shared.next_id(), None, &msg)?)
    }

    fn start(
        side: Side,
        config: LinkConfig,
        caps: Vec<String>,
        sink: FrameSink,
        stream: FrameStream,
        decoder: Decoder,
        next_id: u64,
    ) -> Link {
        let (out, out_rx) = mpsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            side,
            config,
            caps,
            out,
            next_id: AtomicU64::new(next_id),
            pending: Mutex::new(HashMap::new()),
            closed: CancellationToken::new(),
            flushed: CancellationToken::new(),
            reason: Mutex::new(None),
            last_rx: Mutex::new(Instant::now()),
            incoming: Mutex::new(Some(Incoming { rx: in_rx })),
        });
        let link = Link { shared };
        tokio::spawn(write_loop(link.shared.clone(), sink, out_rx));
        tokio::spawn(read_loop(link.clone(), stream, decoder, in_tx));
        match side {
            Side::Daemon => tokio::spawn(heartbeat_loop(link.clone())),
            Side::Desk => tokio::spawn(watchdog_loop(link.shared.clone())),
        };
        link
    }
}

async fn write_loop(
    shared: Arc<Shared>,
    mut sink: FrameSink,
    mut out: mpsc::UnboundedReceiver<Outgoing>,
) {
    let mut broken = false;
    while let Some(next) = out.recv().await {
        match next {
            Outgoing::Frame(frame) => {
                if broken {
                    continue;
                }
                if let Err(e) = sink.send(frame).await {
                    broken = true;
                    shared.close_with(e, false);
                }
            }
            Outgoing::Close => break,
        }
    }
    if !broken && let Err(e) = sink.close().await {
        tracing::debug!(
            event = "link.close_flush_failed",
            instance = %shared.config.instance,
            client = %shared.config.client,
            detail = %e,
        );
    }
    shared.flushed.cancel();
}

async fn read_loop(
    link: Link,
    mut stream: FrameStream,
    decoder: Decoder,
    incoming: mpsc::UnboundedSender<Inbound>,
) {
    let shared = &*link.shared;
    loop {
        let item = tokio::select! {
            _ = shared.closed.cancelled() => return,
            item = stream.next() => item,
        };
        let frame = match item {
            None => {
                shared.close_with(
                    ProtoError::new(LINK_CLOSED, "the peer closed the connection"),
                    false,
                );
                return;
            }
            Some(Err(e)) => {
                let closing = e.closes();
                if closing {
                    shared.violation(&e);
                }
                shared.close_with(e, closing);
                return;
            }
            Some(Ok(frame)) => frame,
        };
        *shared.last_rx.lock().expect("link clock mutex poisoned") = Instant::now();
        let awaiting = |re: u64| {
            shared
                .pending
                .lock()
                .expect("link pending mutex poisoned")
                .get(&re)
                .map(|pending| pending.ty)
        };
        let decoded = match decoder.decode(&frame, &awaiting) {
            Ok(decoded) => decoded,
            Err(e) => {
                shared.violation(&e);
                if let Err(reply) = shared.reply_error(&e) {
                    shared.close_with(reply, false);
                    return;
                }
                if e.code == PROTO_UNMATCHED_RESPONSE || e.code == CAPABILITY_NOT_NEGOTIATED {
                    continue;
                }
                shared.close_with(e, true);
                return;
            }
        };
        match decoded {
            Decoded::Response { re, msg } => {
                let pending = shared
                    .pending
                    .lock()
                    .expect("link pending mutex poisoned")
                    .remove(&re);
                let result = if msg.t() == "err" {
                    msg.parse::<ErrBody>().map(ProtoError::remote).and_then(Err)
                } else {
                    Ok(msg)
                };
                if let Some(pending) = pending
                    && pending.done.send(result).is_err()
                {
                    tracing::debug!(
                        event = "link.request_abandoned",
                        instance = %shared.config.instance,
                        client = %shared.config.client,
                        re,
                    );
                }
            }
            Decoded::Oneway { msg, .. } if msg.fam() == "link" && msg.t() == "bye" => {
                let reason = match msg.parse::<Bye>() {
                    Ok(bye) => bye.reason,
                    Err(e) => e.to_string(),
                };
                shared.close_with(
                    ProtoError::new(LINK_CLOSED, format!("the peer said bye: {reason}")),
                    false,
                );
                return;
            }
            Decoded::Request { id, msg }
                if msg.fam() == "link" && msg.t() == "ping" && shared.side == Side::Desk =>
            {
                let pong = Msg::new("link", "pong", Empty {})
                    .and_then(|pong| encode(shared.next_id(), Some(id), &pong))
                    .and_then(|frame| shared.enqueue(frame));
                if let Err(e) = pong {
                    shared.close_with(e, false);
                    return;
                }
            }
            Decoded::Request { id, msg } => {
                let request = Request {
                    id,
                    msg,
                    link: link.clone(),
                };
                if incoming.send(Inbound::Request(request)).is_err() {
                    shared.close_with(
                        ProtoError::new(LINK_CLOSED, "nothing reads the incoming messages"),
                        true,
                    );
                    return;
                }
            }
            Decoded::Oneway { msg, .. } => {
                if incoming.send(Inbound::Oneway(msg)).is_err() {
                    shared.close_with(
                        ProtoError::new(LINK_CLOSED, "nothing reads the incoming messages"),
                        true,
                    );
                    return;
                }
            }
        }
    }
}

async fn heartbeat_loop(link: Link) {
    let shared = &*link.shared;
    let interval = shared.config.heartbeat;
    let mut misses = 0;
    loop {
        tokio::select! {
            _ = shared.closed.cancelled() => return,
            _ = tokio::time::sleep(interval) => {}
        }
        let ping = match Msg::new("link", "ping", Empty {}) {
            Ok(ping) => ping,
            Err(e) => {
                shared.close_with(e, true);
                return;
            }
        };
        match tokio::time::timeout(interval, link.request(ping)).await {
            Ok(Ok(_)) => misses = 0,
            Ok(Err(e)) => {
                shared.close_with(e, true);
                return;
            }
            Err(_) => {
                misses += 1;
                if misses >= shared.config.misses {
                    shared.close_with(
                        ProtoError::new(
                            LINK_TIMEOUT,
                            format!("{misses} heartbeats in a row got no pong"),
                        ),
                        true,
                    );
                    return;
                }
            }
        }
    }
}

async fn watchdog_loop(shared: Arc<Shared>) {
    let interval = shared.config.heartbeat;
    let limit = interval * shared.config.misses;
    loop {
        tokio::select! {
            _ = shared.closed.cancelled() => return,
            _ = tokio::time::sleep(interval) => {}
        }
        let silent = shared
            .last_rx
            .lock()
            .expect("link clock mutex poisoned")
            .elapsed();
        if silent > limit {
            shared.close_with(
                ProtoError::new(
                    LINK_TIMEOUT,
                    format!("no frame from the daemon for {} ms", silent.as_millis()),
                ),
                true,
            );
            return;
        }
    }
}

async fn send_now(sink: &mut FrameSink, id: u64, re: Option<u64>, msg: &Msg) -> Result<(), ProtoError> {
    sink.send(encode(id, re, msg)?).await
}

async fn refuse(
    config: &LinkConfig,
    side: Side,
    sink: &mut FrameSink,
    next_id: &mut u64,
    err: &ProtoError,
) {
    let mut frames = Vec::new();
    if let Some(id) = err.request {
        let fam = registry::family(&err.fam).unwrap_or("link");
        frames.push((Some(id), Msg::err(fam, err.body())));
    }
    frames.push((
        None,
        Msg::new(
            "link",
            "bye",
            Bye {
                reason: err.to_string(),
            },
        ),
    ));
    for (re, msg) in frames {
        let sent = match msg {
            Ok(msg) => {
                let id = *next_id;
                *next_id += 1;
                send_now(sink, id, re, &msg).await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = sent {
            tracing::debug!(
                event = "link.refusal_unsent",
                instance = %config.instance,
                client = %config.client,
                side = side.name(),
                detail = %e,
            );
            break;
        }
    }
    if let Err(e) = sink.close().await {
        tracing::debug!(
            event = "link.close_flush_failed",
            instance = %config.instance,
            client = %config.client,
            detail = %e,
        );
    }
}

async fn first_frame(
    stream: &mut FrameStream,
    timeout: Duration,
) -> Result<Frame, ProtoError> {
    match tokio::time::timeout(timeout, stream.next()).await {
        Err(_) => Err(ProtoError::new(
            LINK_TIMEOUT,
            format!("no handshake frame within {} s", timeout.as_secs()),
        )),
        Ok(None) => Err(ProtoError::new(
            LINK_CLOSED,
            "the peer closed the connection during the handshake",
        )),
        Ok(Some(frame)) => frame,
    }
}

fn rejected(config: &LinkConfig, side: Side, err: &ProtoError) {
    tracing::warn!(
        event = "link.rejected",
        instance = %config.instance,
        client = %config.client,
        side = side.name(),
        code = %err.code,
        detail = %err.message,
    );
}

fn handshake_logged(config: &LinkConfig, side: Side, hello: &Hello, welcome: &Welcome) {
    tracing::info!(
        event = "link.handshake",
        instance = %config.instance,
        client = %config.client,
        side = side.name(),
        proto = welcome.proto,
        caps_offered = %hello.capabilities.join(","),
        caps_accepted = %welcome.capabilities.join(","),
        binary = %hello.binary,
        harnesses = %hello
            .harnesses
            .iter()
            .map(|h| format!("{}@{}", h.name, h.version))
            .collect::<Vec<_>>()
            .join(","),
    );
}

pub async fn connect(
    transport: Box<dyn Transport>,
    hello: Hello,
    config: LinkConfig,
) -> Result<(Link, Welcome), ProtoError> {
    let side = Side::Daemon;
    let (mut sink, mut stream) = transport.split();
    let mut next_id = 1;
    let hello_id = next_id;
    next_id += 1;
    let hello_msg = Msg::new("link", "hello", &hello)?;
    let hello_ty = hello_msg.ty();
    send_now(&mut sink, hello_id, None, &hello_msg).await?;
    let decoder = Decoder::new(side);
    let awaiting = |re: u64| (re == hello_id).then_some(hello_ty);
    let decoded = first_frame(&mut stream, config.request_timeout)
        .await
        .and_then(|frame| decoder.decode(&frame, &awaiting));
    let msg = match decoded {
        Ok(Decoded::Response { msg, .. }) => msg,
        Ok(Decoded::Oneway { msg, .. }) => {
            let reason = match msg.parse::<Bye>() {
                Ok(bye) => bye.reason,
                Err(e) => e.to_string(),
            };
            let err = ProtoError::new(LINK_CLOSED, format!("the desk said bye: {reason}"));
            rejected(&config, side, &err);
            return Err(err);
        }
        Ok(Decoded::Request { .. }) => {
            unreachable!("a daemon decoder never yields requests before the handshake")
        }
        Err(err) => return Err(fail_handshake(&config, side, &mut sink, &mut next_id, err).await),
    };
    if msg.t() == "err" {
        let err = ProtoError::remote(msg.parse::<ErrBody>()?);
        return Err(fail_handshake(&config, side, &mut sink, &mut next_id, err).await);
    }
    let welcome: Welcome = msg.parse()?;
    if let Err(err) = check_welcome(&hello, &welcome) {
        return Err(fail_handshake(&config, side, &mut sink, &mut next_id, err).await);
    }
    handshake_logged(&config, side, &hello, &welcome);
    let mut decoder = decoder;
    decoder.finish_handshake(&welcome.capabilities);
    let link = Link::start(
        side,
        config,
        welcome.capabilities.clone(),
        sink,
        stream,
        decoder,
        next_id,
    );
    Ok((link, welcome))
}

async fn fail_handshake(
    config: &LinkConfig,
    side: Side,
    sink: &mut FrameSink,
    next_id: &mut u64,
    err: ProtoError,
) -> ProtoError {
    if err.closes() {
        log_violation(config, side, &err);
    } else {
        rejected(config, side, &err);
    }
    refuse(config, side, sink, next_id, &err).await;
    err
}

fn log_violation(config: &LinkConfig, side: Side, err: &ProtoError) {
    tracing::warn!(
        event = "link.protocol_violation",
        instance = %config.instance,
        client = %config.client,
        side = side.name(),
        code = %err.code,
        fam = %err.fam,
        t = %err.t,
        detail = %err.message,
    );
}

fn check_welcome(hello: &Hello, welcome: &Welcome) -> Result<(), ProtoError> {
    if welcome.proto < hello.proto.min || welcome.proto > hello.proto.max {
        return Err(ProtoError::new(
            PROTO_DECODE_ERROR,
            format!(
                "welcome selected protocol {} outside the offered {}..={}",
                welcome.proto, hello.proto.min, hello.proto.max
            ),
        )
        .at("link", "welcome"));
    }
    if let Some(extra) = welcome
        .capabilities
        .iter()
        .find(|cap| !hello.capabilities.contains(cap))
    {
        return Err(ProtoError::new(
            PROTO_DECODE_ERROR,
            format!("welcome accepted capability {extra} that was not offered"),
        )
        .at("link", "welcome"));
    }
    Ok(())
}

pub fn offered_range() -> ProtoRange {
    ProtoRange {
        min: PROTO_MIN,
        max: PROTO_MAX,
    }
}

pub fn negotiate(hello: &Hello) -> Result<(u32, Vec<String>), ErrBody> {
    let low = hello.proto.min.max(PROTO_MIN);
    let high = hello.proto.max.min(PROTO_MAX);
    if low > high {
        return Err(ErrBody::new(
            crate::error::PROTO_VERSION_UNSUPPORTED,
            format!(
                "the daemon speaks {}..={}, the desk {PROTO_MIN}..={PROTO_MAX}",
                hello.proto.min, hello.proto.max
            ),
        ));
    }
    let caps: Vec<String> = CAPABILITIES
        .iter()
        .filter(|cap| hello.capabilities.iter().any(|offered| offered == *cap))
        .map(|cap| cap.to_string())
        .collect();
    Ok((high, caps))
}

pub async fn accept<P>(
    transport: Box<dyn Transport>,
    policy: P,
    config: LinkConfig,
) -> Result<(Link, Hello), ProtoError>
where
    P: FnOnce(&Hello) -> Result<Welcome, ErrBody>,
{
    let side = Side::Desk;
    let (mut sink, mut stream) = transport.split();
    let mut next_id = 1;
    let decoder = Decoder::new(side);
    let decoded = first_frame(&mut stream, config.request_timeout)
        .await
        .and_then(|frame| decoder.decode(&frame, &|_| None));
    let (hello_id, msg) = match decoded {
        Ok(Decoded::Request { id, msg }) => (id, msg),
        Ok(Decoded::Oneway { msg, .. }) => {
            let reason = match msg.parse::<Bye>() {
                Ok(bye) => bye.reason,
                Err(e) => e.to_string(),
            };
            let err = ProtoError::new(LINK_CLOSED, format!("the daemon said bye: {reason}"));
            rejected(&config, side, &err);
            return Err(err);
        }
        Ok(Decoded::Response { .. }) => {
            unreachable!("a desk decoder never yields responses before the handshake")
        }
        Err(err) => return Err(fail_handshake(&config, side, &mut sink, &mut next_id, err).await),
    };
    let hello: Hello = msg.parse()?;
    let welcome = match policy(&hello) {
        Ok(welcome) => welcome,
        Err(body) => {
            let err = ProtoError::new(&body.code, body.message.clone())
                .at("link", "hello")
                .for_request(Some(hello_id));
            return Err(fail_handshake(&config, side, &mut sink, &mut next_id, err).await);
        }
    };
    let welcome_msg = Msg::new("link", "welcome", &welcome)?;
    let welcome_id = next_id;
    next_id += 1;
    if let Err(err) = send_now(&mut sink, welcome_id, Some(hello_id), &welcome_msg).await {
        rejected(&config, side, &err);
        return Err(err);
    }
    handshake_logged(&config, side, &hello, &welcome);
    let mut decoder = decoder;
    decoder.finish_handshake(&welcome.capabilities);
    let link = Link::start(
        side,
        config,
        welcome.capabilities.clone(),
        sink,
        stream,
        decoder,
        next_id,
    );
    Ok((link, hello))
}
