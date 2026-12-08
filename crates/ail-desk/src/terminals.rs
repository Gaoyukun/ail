mod history;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ail_proto::fam::term as wire;
use ail_proto::{
    CAPABILITY_NOT_NEGOTIATED, ErrBody, Frame, FrameSink, FrameStream, LINK_CLOSED, LINK_TIMEOUT, Link, Msg,
    ProtoError, Transport, WsTransport, hex,
};
use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use crate::api::{ControlApi, Page, error, limit_of};
use crate::hub::{CLIENT_OFFLINE, CLIENT_UNKNOWN, Hub, INVALID_ARGUMENT, now_ms};
use crate::live;
use crate::push::ChangeKind;
use history::History;

const ID_BYTES: usize = 16;
const INPUT_BYTES: usize = 64 * 1024;
const CLOSE_WAIT: Duration = Duration::from_secs(10);
const IO_PATH: &str = "/api/terminals/{id}/io";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenBody {
    client: String,
    shell: Option<String>,
    cwd: Option<String>,
    cols: u16,
    rows: u16,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
enum FromPage {
    Resize { cols: u16, rows: u16 },
}

#[derive(Serialize)]
struct Item {
    id: String,
    client: String,
    shell: String,
    cwd: String,
    cols: u16,
    rows: u16,
    attached: bool,
    created_at: i64,
    last_activity_at: i64,
}

#[derive(Default)]
pub(crate) struct Terminals {
    entries: Mutex<HashMap<String, Arc<Terminal>>>,
    pages: AtomicU64,
}

struct Terminal {
    id: String,
    client: String,
    created_at: i64,
    link: Link,
    state: Mutex<Inner>,
    changed: Notify,
    ended: CancellationToken,
}

struct Inner {
    opened: Option<wire::Opened>,
    cols: u16,
    rows: u16,
    page: Option<u64>,
    last_activity_at: i64,
    history: History,
    end: Option<Result<u32, ErrBody>>,
}

struct Cursor {
    at: u64,
    replay: Option<u64>,
    prefix: Option<Vec<u8>>,
}

enum Step {
    Bytes(Vec<u8>),
    Event(Value),
    Last(Value),
    Wait,
}

impl Terminals {
    fn entries(&self) -> MutexGuard<'_, HashMap<String, Arc<Terminal>>> {
        self.entries.lock().expect("terminal registry poisoned")
    }

    fn get(&self, id: &str) -> Option<Arc<Terminal>> {
        self.entries()
            .get(id)
            .filter(|terminal| terminal.state().opened.is_some())
            .cloned()
    }

    fn list(&self, limit: u32) -> Vec<Item> {
        let mut items: Vec<Item> = self
            .entries()
            .values()
            .filter_map(|terminal| terminal.item())
            .collect();
        items.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        items.truncate(limit as usize);
        items
    }

    fn end(&self, hub: &Hub, client: &str, id: &str, end: Result<u32, ErrBody>) {
        let terminal = {
            let mut entries = self.entries();
            if entries.get(id).is_some_and(|terminal| terminal.client == client) {
                entries.remove(id)
            } else {
                None
            }
        };
        let Some(terminal) = terminal else {
            tracing::warn!(
                event = "terminal.end_unknown",
                instance = %hub.instance(),
                client,
                terminal = id,
            );
            return;
        };
        let listed = {
            let mut state = terminal.state();
            state.history.finish_output();
            state.end = Some(end.clone());
            state.opened.is_some()
        };
        terminal.changed.notify_waiters();
        terminal.ended.cancel();
        match &end {
            Ok(code) => tracing::info!(
                event = "terminal.exited",
                instance = %hub.instance(),
                client,
                terminal = id,
                code,
            ),
            Err(err) => tracing::warn!(
                event = "terminal.ended",
                instance = %hub.instance(),
                client,
                terminal = id,
                code = %err.code,
                detail = %err.message,
            ),
        }
        if listed {
            hub.push().changed(ChangeKind::Terminals, None);
        }
    }

    fn attach(&self, hub: &Hub, terminal: &Terminal) -> u64 {
        let page = self.pages.fetch_add(1, Ordering::Relaxed);
        terminal.state().page = Some(page);
        terminal.changed.notify_waiters();
        hub.push().changed(ChangeKind::Terminals, None);
        page
    }

    fn detach(&self, hub: &Hub, terminal: &Terminal, page: u64) {
        let detached = {
            let mut state = terminal.state();
            let current = state.page == Some(page);
            if current {
                state.page = None;
            }
            current && state.end.is_none()
        };
        if detached {
            hub.push().changed(ChangeKind::Terminals, None);
        }
    }
}

impl Terminal {
    fn state(&self) -> MutexGuard<'_, Inner> {
        self.state.lock().expect("terminal state poisoned")
    }

    fn item(&self) -> Option<Item> {
        let state = self.state();
        let opened = state.opened.as_ref()?;
        Some(Item {
            id: self.id.clone(),
            client: self.client.clone(),
            shell: opened.shell.clone(),
            cwd: opened.cwd.clone(),
            cols: state.cols,
            rows: state.rows,
            attached: state.page.is_some(),
            created_at: self.created_at,
            last_activity_at: state.last_activity_at,
        })
    }

    fn output(&self, bytes: &[u8]) {
        {
            let mut state = self.state();
            state.history.push(bytes);
            state.last_activity_at = now_ms();
        }
        self.changed.notify_waiters();
    }

    fn cursor(&self) -> Cursor {
        let state = self.state();
        Cursor {
            at: state.history.start(),
            replay: Some(state.history.fence()),
            prefix: state.history.prefix(),
        }
    }

    fn step(&self, page: u64, cursor: &mut Cursor) -> Step {
        let state = self.state();
        if state.page != Some(page) {
            return Step::Last(json!({ "t": "replaced" }));
        }
        let history = &state.history;
        if cursor.at < history.start() {
            cursor.at = history.start();
            cursor.prefix = history.prefix();
            return Step::Event(json!({ "t": "skipped" }));
        }
        let replay_end = cursor.replay.map(|fence| history.replay_end(fence));
        if cursor.prefix.is_none() && replay_end.is_some_and(|fence| cursor.at >= fence) {
            cursor.replay = None;
            return Step::Event(json!({ "t": "replayed" }));
        }
        if let Some(prefix) = cursor.prefix.take() {
            return Step::Bytes(prefix);
        }
        while let Some((output, next)) = history.read(cursor.at, replay_end.filter(|&fence| cursor.at < fence)) {
            cursor.at = next;
            if !output.is_empty() {
                return Step::Bytes(output);
            }
        }
        match &state.end {
            None => Step::Wait,
            Some(Ok(code)) => Step::Last(json!({ "t": "exited", "code": code })),
            Some(Err(err)) => Step::Last(json!({ "t": "error", "code": err.code, "message": err.message })),
        }
    }

    fn input(&self, data: &[u8]) -> Result<(), ProtoError> {
        for chunk in data.chunks(INPUT_BYTES) {
            self.link
                .send(Msg::new("term", "input", wire::Input::new(&self.id, chunk))?)?;
        }
        self.state().last_activity_at = now_ms();
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), ErrBody> {
        if !wire::size_ok(cols, rows) {
            return Err(ErrBody::new(
                INVALID_ARGUMENT,
                format!("terminal size {cols}x{rows} is outside 1..={}", wire::SIZE_MAX),
            ));
        }
        let resize = wire::Resize {
            terminal: self.id.clone(),
            cols,
            rows,
        };
        Msg::new("term", "resize", resize)
            .and_then(|msg| self.link.send(msg))
            .map_err(|err| err.body())?;
        let mut state = self.state();
        state.cols = cols;
        state.rows = rows;
        Ok(())
    }
}

pub(crate) async fn list(State(api): State<Arc<ControlApi>>, page: Result<Query<Page>, QueryRejection>) -> Response {
    let page = match page {
        Ok(Query(page)) => page,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let limit = match limit_of(api.hub.instance(), "/api/terminals", page.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    Json(json!({ "items": api.hub.terminals().list(limit) })).into_response()
}

pub(crate) async fn open(State(api): State<Arc<ControlApi>>, parsed: Result<Json<OpenBody>, JsonRejection>) -> Response {
    let body = match parsed {
        Ok(Json(body)) => body,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    match start(&api.hub, body).await {
        Ok(item) => Json(item).into_response(),
        Err(err) => refused(err),
    }
}

async fn start(hub: &Arc<Hub>, body: OpenBody) -> Result<Item, ErrBody> {
    let link = hub.link(&body.client).await.map_err(|err| err.body())?;
    let mut bytes = [0u8; ID_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|e| ErrBody::new(wire::TERMINAL_FAILED, format!("draw a random terminal id: {e}")))?;
    let id = format!("pty_{}", hex(&bytes));
    let now = now_ms();
    let terminal = Arc::new(Terminal {
        id: id.clone(),
        client: body.client.clone(),
        created_at: now,
        link: link.clone(),
        state: Mutex::new(Inner {
            opened: None,
            cols: body.cols,
            rows: body.rows,
            page: None,
            last_activity_at: now,
            history: History::default(),
            end: None,
        }),
        changed: Notify::new(),
        ended: CancellationToken::new(),
    });
    hub.terminals().entries().insert(id.clone(), terminal.clone());
    let open = wire::Open {
        terminal: id.clone(),
        shell: body.shell,
        cwd: body.cwd,
        cols: body.cols,
        rows: body.rows,
        capacity: hub.domain().pty_capacity(&body.client),
    };
    let replied = match Msg::new("term", "open", open) {
        Ok(msg) => link.request(msg).await,
        Err(err) => Err(err),
    };
    let opened = match replied.and_then(|reply| reply.parse::<wire::Opened>()) {
        Ok(opened) => opened,
        Err(err) => {
            hub.terminals().entries().remove(&id);
            terminal.ended.cancel();
            return Err(err.body());
        }
    };
    terminal.state().opened = Some(opened);
    let item = terminal.item().expect("an opened terminal has an item");
    tracing::info!(
        event = "terminal.opened",
        instance = %hub.instance(),
        client = %item.client,
        terminal = %item.id,
        shell = %item.shell,
        cwd = %item.cwd,
    );
    watch(hub, terminal);
    hub.push().changed(ChangeKind::Terminals, None);
    Ok(item)
}

fn watch(hub: &Arc<Hub>, terminal: Arc<Terminal>) {
    let watching = hub.clone();
    hub.spawn(async move {
        tokio::select! {
            () = terminal.ended.cancelled() => {}
            closed = terminal.link.closed() => {
                let end = Err(ErrBody::new(
                    LINK_CLOSED,
                    format!("the link to {} closed: {}", terminal.client, closed.message),
                ));
                watching.terminals().end(&watching, &terminal.client, &terminal.id, end);
            }
        }
    });
}

pub(crate) async fn close(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    match stop(&api.hub, &id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => refused(err),
    }
}

async fn stop(hub: &Arc<Hub>, id: &str) -> Result<(), ErrBody> {
    let terminal = hub.terminals().get(id).ok_or_else(|| not_found(id))?;
    let close = wire::Close {
        terminal: id.to_string(),
    };
    let msg = Msg::new("term", "close", close).map_err(|err| err.body())?;
    terminal.link.request(msg).await.map_err(|err| err.body())?;
    tokio::time::timeout(CLOSE_WAIT, terminal.ended.cancelled())
        .await
        .map_err(|_| {
            ErrBody::new(
                wire::TERMINAL_FAILED,
                format!(
                    "{} closed terminal {id} but its exit did not arrive within {} s",
                    terminal.client,
                    CLOSE_WAIT.as_secs()
                ),
            )
        })
}

pub(crate) async fn io(State(api): State<Arc<ControlApi>>, Path(id): Path<String>, mut request: Request) -> Response {
    let hub = api.hub.clone();
    let Some(terminal) = hub.terminals().get(&id) else {
        return refused(not_found(&id));
    };
    let (upgrade, response) = match live::accept(&mut request, IO_PATH) {
        Ok(accepted) => accepted,
        Err(response) => return response,
    };
    let page = hub.terminals().attach(&hub, &terminal);
    let serving = hub.clone();
    hub.spawn(async move {
        match upgrade.await {
            Ok(upgraded) => {
                let transport = WsTransport::server(TokioIo::new(upgraded)).await;
                serve_page(&serving, &terminal, page, Box::new(transport)).await;
            }
            Err(e) => tracing::warn!(
                event = "terminal.page_closed",
                instance = %serving.instance(),
                terminal = %terminal.id,
                reason = %format!("websocket upgrade failed: {e}"),
            ),
        }
        serving.terminals().detach(&serving, &terminal, page);
    });
    response
}

async fn serve_page(hub: &Hub, terminal: &Terminal, page: u64, transport: Box<dyn Transport>) {
    let (sink, stream) = transport.split();
    let (events, inbox) = mpsc::unbounded_channel();
    let done = CancellationToken::new();
    tokio::join!(
        read_page(hub, terminal, stream, events, &done),
        write_page(hub, terminal, page, sink, inbox, &done),
    );
}

async fn read_page(
    hub: &Hub,
    terminal: &Terminal,
    mut stream: FrameStream,
    events: mpsc::UnboundedSender<Value>,
    done: &CancellationToken,
) {
    loop {
        let frame = tokio::select! {
            () = done.cancelled() => return,
            () = hub.stopped() => return,
            frame = stream.next() => frame,
        };
        let failed = match frame {
            None => return,
            Some(Err(e)) => {
                tracing::debug!(
                    event = "terminal.page_closed",
                    instance = %hub.instance(),
                    terminal = %terminal.id,
                    reason = %e,
                );
                return;
            }
            Some(Ok(Frame::Binary(data))) => terminal.input(&data).err().map(|err| err.body()),
            Some(Ok(Frame::Text(text))) => match serde_json::from_str::<FromPage>(&text) {
                Ok(FromPage::Resize { cols, rows }) => match terminal.resize(cols, rows) {
                    Ok(()) => {
                        hub.push().changed(ChangeKind::Terminals, None);
                        None
                    }
                    Err(err) => Some(err),
                },
                Err(e) => Some(ErrBody::new(INVALID_ARGUMENT, format!("not a resize message: {e}"))),
            },
        };
        if let Some(err) = failed {
            if events
                .send(json!({ "t": "error", "code": err.code, "message": err.message }))
                .is_err()
            {
                tracing::debug!(
                    event = "terminal.page_error_dropped",
                    instance = %hub.instance(),
                    terminal = %terminal.id,
                    code = %err.code,
                );
            }
            return;
        }
    }
}

async fn write_page(
    hub: &Hub,
    terminal: &Terminal,
    page: u64,
    mut sink: FrameSink,
    mut inbox: mpsc::UnboundedReceiver<Value>,
    done: &CancellationToken,
) {
    let mut cursor = terminal.cursor();
    let reason = loop {
        match inbox.try_recv() {
            Ok(event) => break sink.send(Frame::Text(event.to_string())).await.err(),
            Err(TryRecvError::Disconnected) => break None,
            Err(TryRecvError::Empty) => {}
        }
        let notified = terminal.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let sent = match terminal.step(page, &mut cursor) {
            Step::Bytes(bytes) => sink.send(Frame::Binary(bytes)).await,
            Step::Event(event) => sink.send(Frame::Text(event.to_string())).await,
            Step::Last(event) => break sink.send(Frame::Text(event.to_string())).await.err(),
            Step::Wait => tokio::select! {
                () = notified.as_mut() => Ok(()),
                () = hub.stopped() => break None,
                event = inbox.recv() => match event {
                    Some(event) => break sink.send(Frame::Text(event.to_string())).await.err(),
                    None => break None,
                },
            },
        };
        if let Err(err) = sent {
            break Some(err);
        }
    };
    done.cancel();
    let closed = sink.close().await.err();
    tracing::debug!(
        event = "terminal.page_closed",
        instance = %hub.instance(),
        terminal = %terminal.id,
        send_error = ?reason.map(|err| err.message),
        close_error = ?closed.map(|err| err.message),
    );
}

pub(crate) fn output(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let received = msg
        .parse::<wire::Output>()
        .and_then(|output| output.bytes().map(|bytes| (output.terminal, bytes)));
    let (id, bytes) = match received {
        Ok(received) => received,
        Err(err) => {
            tracing::warn!(
                event = "terminal.output_invalid",
                instance = %hub.instance(),
                client,
                code = %err.code,
                detail = %err.message,
            );
            return;
        }
    };
    let terminal = hub
        .terminals()
        .entries()
        .get(&id)
        .filter(|terminal| terminal.client == client)
        .cloned();
    match terminal {
        Some(terminal) => terminal.output(&bytes),
        None => tracing::warn!(
            event = "terminal.output_unknown",
            instance = %hub.instance(),
            client,
            terminal = %id,
            bytes = bytes.len(),
        ),
    }
}

pub(crate) fn exit(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let exit = match msg.parse::<wire::Exit>() {
        Ok(exit) => exit,
        Err(err) => {
            tracing::warn!(
                event = "terminal.exit_invalid",
                instance = %hub.instance(),
                client,
                code = %err.code,
                detail = %err.message,
            );
            return;
        }
    };
    let end = match (exit.code, exit.error) {
        (Some(code), None) => Ok(code),
        (None, Some(err)) => Err(err),
        (code, err) => Err(ErrBody::new(
            wire::TERMINAL_FAILED,
            format!("term.exit carries code {code:?} and error {err:?}; exactly one is expected"),
        )),
    };
    hub.terminals().end(hub, client, &exit.terminal, end);
}

fn not_found(id: &str) -> ErrBody {
    ErrBody::new(wire::TERMINAL_NOT_FOUND, format!("no terminal {id} is open"))
}

fn refused(err: ErrBody) -> Response {
    let status = match err.code.as_str() {
        INVALID_ARGUMENT => StatusCode::BAD_REQUEST,
        wire::TERMINAL_NOT_FOUND => StatusCode::NOT_FOUND,
        wire::PTY_CAPACITY => StatusCode::CONFLICT,
        CLIENT_UNKNOWN | CLIENT_OFFLINE | CAPABILITY_NOT_NEGOTIATED | wire::SHELL_NOT_AVAILABLE => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        LINK_CLOSED => StatusCode::BAD_GATEWAY,
        LINK_TIMEOUT => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error(status, &err.code, err.message)
}
