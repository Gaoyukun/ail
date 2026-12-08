use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use ail_daemon::{Daemon, DaemonConfig, DaemonHandle, PtyGate};
use ail_desk::DeskHandle;
use ail_proto::fam::term::{Exit, Opened, Output};
use ail_proto::{ErrBody, Inbound, Link, Msg, post_json};
use ail_testkit::{http_get, http_request};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::mcp::link_with;
use super::{WAIT, control, issue_code, join, start_desk, wait_client};

pub static GATE: LazyLock<PtyGate> = LazyLock::new(PtyGate::default);

pub const CLIENT: &str = "pc";
pub const FAKE: &str = "fake";

pub async fn stage(root: &Path, instance: &str) -> (DeskHandle, DaemonHandle) {
    let desk = start_desk(&root.join("desk"), instance).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, CLIENT, root, instance)
        .await
        .expect("join the desk");
    let mut config = DaemonConfig::new(&state_dir, instance);
    config.dialer = Arc::new(desk.mem_dialer());
    config.pty_gate = GATE.clone();
    let daemon = Daemon::start(config).await.expect("start the daemon");
    wait_client(&desk, CLIENT, true).await;
    (desk, daemon)
}

pub async fn fake_stage(root: &Path, instance: &str) -> (DeskHandle, Link) {
    let desk = start_desk(&root.join("desk"), instance).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, FAKE, root, instance)
        .await
        .expect("join the desk");
    let link = link_with(&desk, &state_dir, FAKE, instance, vec!["pty".to_string()]).await;
    let mut incoming = link.incoming();
    tokio::spawn(async move {
        while let Some(inbound) = incoming.next().await {
            let Inbound::Request(request) = inbound else {
                continue;
            };
            if (request.msg.fam(), request.msg.t()) == ("term", "open") {
                let opened = Opened {
                    shell: "bash".to_string(),
                    cwd: "/fake".to_string(),
                };
                request
                    .reply(Msg::new("term", "ok", opened).expect("encode term.ok"))
                    .expect("answer term.open");
            } else {
                let refusal = ErrBody::new(
                    "FAKE_CLIENT",
                    format!("the fake client only opens terminals, not {}.{}", request.msg.fam(), request.msg.t()),
                );
                request.fail(refusal).expect("refuse the request");
            }
        }
    });
    wait_client(&desk, FAKE, true).await;
    (desk, link)
}

pub fn feed(link: &Link, terminal: &str, bytes: &[u8]) {
    link.send(Msg::new("term", "output", Output::new(terminal, bytes)).expect("encode term.output"))
        .expect("send term.output");
}

pub fn exit(link: &Link, terminal: &str, code: u32) {
    let exit = Exit {
        terminal: terminal.to_string(),
        code: Some(code),
        error: None,
    };
    link.send(Msg::new("term", "exit", exit).expect("encode term.exit"))
        .expect("send term.exit");
}

pub async fn post(desk: &DeskHandle, body: Value) -> (u16, Value) {
    let addr = control(desk);
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
    let response = post_json(tcp, &addr.to_string(), "/api/terminals", &body)
        .await
        .unwrap_or_else(|e| panic!("POST /api/terminals: {e}"));
    (response.status, response.body)
}

pub async fn open(desk: &DeskHandle, body: Value) -> Value {
    let (status, item) = post(desk, body.clone()).await;
    assert_eq!(status, 200, "POST /api/terminals {body}: {item}");
    item
}

pub async fn delete(desk: &DeskHandle, id: &str) -> (u16, String) {
    let addr = control(desk);
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
    let response = http_request(tcp, &addr.to_string(), "DELETE", &format!("/api/terminals/{id}"), &[]).await;
    (response.status, response.body)
}

pub async fn list(desk: &DeskHandle) -> Vec<Value> {
    let response = http_get(control(desk), "/api/terminals").await;
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["items"].as_array().expect("items array").clone()
}

pub fn find<'a>(items: &'a [Value], id: &str) -> Option<&'a Value> {
    items.iter().find(|item| item["id"] == json!(id))
}

pub fn id(item: &Value) -> String {
    item["id"].as_str().expect("terminal id").to_string()
}

pub async fn wait_gone(desk: &DeskHandle, id: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let items = list(desk).await;
        if find(&items, id).is_none() {
            return;
        }
        assert!(Instant::now() < deadline, "{id} still listed after {WAIT:?}: {items:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub struct Page {
    ws: WebSocketStream<TcpStream>,
    pub output: Vec<u8>,
    pub events: Vec<Value>,
    pub frames: Vec<Frame>,
    pub closed: bool,
}

pub enum Frame {
    Bytes(usize),
    Event(Value),
}

impl Page {
    pub async fn attach(desk: &DeskHandle, id: &str) -> Page {
        let addr = control(desk);
        let tcp = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let (ws, _) = tokio_tungstenite::client_async(format!("ws://{addr}/api/terminals/{id}/io"), tcp)
            .await
            .unwrap_or_else(|e| panic!("attach a page to {id}: {e}"));
        Page {
            ws,
            output: Vec::new(),
            events: Vec::new(),
            frames: Vec::new(),
            closed: false,
        }
    }

    pub async fn type_text(&mut self, text: &str) {
        self.ws
            .send(Message::binary(text.as_bytes().to_vec()))
            .await
            .expect("send input");
    }

    pub async fn control(&mut self, message: Value) {
        self.ws
            .send(Message::text(message.to_string()))
            .await
            .expect("send a control message");
    }

    pub fn saw(&self, marker: &str) -> bool {
        self.output
            .windows(marker.len())
            .any(|bytes| bytes == marker.as_bytes())
    }

    pub fn event(&self, kind: &str) -> Option<&Value> {
        self.events.iter().find(|event| event["t"] == json!(kind))
    }

    pub fn numbers(&self, prefix: &str, suffix: &str) -> Vec<u32> {
        let text = String::from_utf8_lossy(&self.output);
        text.match_indices(prefix)
            .filter_map(|(at, _)| {
                let rest = &text[at + prefix.len()..];
                let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                (digits > 0 && rest[digits..].starts_with(suffix)).then(|| rest[..digits].parse().expect("a PID fits u32"))
            })
            .collect()
    }

    pub async fn within(&mut self, wait: Duration, done: impl Fn(&Page) -> bool) -> bool {
        let deadline = Instant::now() + wait;
        while !done(self) {
            if self.closed {
                return false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(frame) = tokio::time::timeout(left, self.ws.next()).await else {
                return false;
            };
            match frame {
                Some(Ok(Message::Binary(bytes))) => {
                    self.frames.push(Frame::Bytes(bytes.len()));
                    self.output.extend_from_slice(&bytes);
                }
                Some(Ok(Message::Text(text))) => {
                    let event: Value = serde_json::from_str(text.as_str()).expect("control messages are JSON");
                    self.frames.push(Frame::Event(event.clone()));
                    self.events.push(event);
                }
                Some(Ok(Message::Close(_))) | None => self.closed = true,
                Some(Ok(_)) => {}
                Some(Err(e)) => panic!("page read failed: {e}"),
            }
        }
        true
    }

    pub async fn until(&mut self, what: &str, done: impl Fn(&Page) -> bool) {
        if !self.within(WAIT, done).await {
            panic!(
                "{what}: not within {WAIT:?} (closed {}); events {:?}; {} bytes ending {:?}",
                self.closed,
                self.events,
                self.output.len(),
                String::from_utf8_lossy(&self.output[self.output.len().saturating_sub(200)..])
            );
        }
    }

    pub async fn until_closed(&mut self, what: &str) {
        self.within(WAIT, |page| page.closed).await;
        assert!(self.closed, "{what}: the page stayed open; events {:?}", self.events);
    }
}

pub struct Live(WebSocketStream<TcpStream>);

impl Live {
    pub async fn open(desk: &DeskHandle) -> Live {
        let addr = control(desk);
        let tcp = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let (ws, _) = tokio_tungstenite::client_async(format!("ws://{addr}/api/live"), tcp)
            .await
            .unwrap_or_else(|e| panic!("open /api/live: {e}"));
        Live(ws)
    }

    pub async fn changed(&mut self, kind: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let frame = tokio::time::timeout(left, self.0.next())
                .await
                .unwrap_or_else(|_| panic!("no changed {kind} on /api/live within {WAIT:?}"));
            match frame {
                Some(Ok(Message::Text(text))) => {
                    let message: Value = serde_json::from_str(text.as_str()).expect("/api/live sends JSON");
                    if message["t"] == json!("changed") && message["kind"] == json!(kind) {
                        return;
                    }
                }
                Some(Ok(_)) => {}
                other => panic!("/api/live ended before changed {kind}: {other:?}"),
            }
        }
    }
}
