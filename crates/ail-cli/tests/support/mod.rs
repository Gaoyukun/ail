#![allow(dead_code)]

pub mod jobs;
pub mod launcher;
pub mod live;
pub mod mcp;
pub mod switching;
pub mod terminals;
pub mod world;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ail_daemon::{Daemon, DaemonConfig, DaemonError, DaemonHandle, JoinRequest};
use ail_desk::{Desk, DeskConfig, DeskHandle, Plane};
use ail_proto::{
    DialTarget, Dialer, ErrBody, FrameSink, FrameStream, Hello, LINK_DIAL_FAILED, Link, LinkConfig,
    MemTransport, ProtoError, Transport, Welcome, accept, negotiate, pairing_config, post_json,
    server_name,
};
use ail_testkit::{
    DEFAULT_DESK_TOML, HttpResponse, LogCapture, http_get, http_request, write_desk_toml,
};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;

pub const WAIT: Duration = Duration::from_secs(30);

pub async fn start_desk(data_dir: &Path, instance: &str) -> DeskHandle {
    start_desk_with(data_dir, instance, DEFAULT_DESK_TOML).await
}

pub async fn start_desk_with(data_dir: &Path, instance: &str, desk_toml: &str) -> DeskHandle {
    write_desk_toml(data_dir, desk_toml);
    let config = DeskConfig::load(data_dir, instance)
        .unwrap_or_else(|e| panic!("load desk.toml in {}: {e}", data_dir.display()));
    Desk::start(config)
        .await
        .unwrap_or_else(|e| panic!("start desk {instance}: {e}"))
}

pub fn control(desk: &DeskHandle) -> SocketAddr {
    desk.addrs(Plane::Control)[0]
}

pub fn join_addr(desk: &DeskHandle) -> SocketAddr {
    desk.addrs(Plane::Join)[0]
}

pub async fn issue_code(desk: &DeskHandle) -> String {
    let addr = control(desk);
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
    let response = post_json(tcp, &addr.to_string(), "/api/join-codes", &json!({}))
        .await
        .unwrap_or_else(|e| panic!("POST /api/join-codes: {e}"));
    assert_eq!(response.status, 200, "{}", response.body);
    response.body["code"]
        .as_str()
        .expect("join code text")
        .to_string()
}

pub fn join_request(
    desk: &DeskHandle,
    code: &str,
    name: &str,
    root: &Path,
    instance: &str,
) -> JoinRequest {
    JoinRequest {
        desk: join_addr(desk).to_string(),
        code: code.to_string(),
        name: name.to_string(),
        state_dir: root.join(format!("state-{name}")),
        projects_dir: root.join(format!("projects-{name}")),
        instance: instance.to_string(),
    }
}

pub async fn join(
    desk: &DeskHandle,
    code: &str,
    name: &str,
    root: &Path,
    instance: &str,
) -> Result<PathBuf, DaemonError> {
    let request = join_request(desk, code, name, root, instance);
    let state_dir = request.state_dir.clone();
    ail_daemon::join(request).await?;
    Ok(state_dir)
}

pub async fn delete_client(desk: &DeskHandle, name: &str) -> HttpResponse {
    let addr = control(desk);
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
    http_request(tcp, &addr.to_string(), "DELETE", &format!("/api/clients/{name}"), &[]).await
}

pub async fn clients(desk: &DeskHandle) -> Vec<Value> {
    let response = http_get(control(desk), "/api/clients").await;
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["items"]
        .as_array()
        .expect("items array")
        .clone()
}

pub async fn wait_client(desk: &DeskHandle, name: &str, online: bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let items = clients(desk).await;
        if let Some(item) = items
            .iter()
            .find(|item| item["name"] == json!(name) && item["online"] == json!(online))
        {
            return item.clone();
        }
        assert!(
            Instant::now() < deadline,
            "client {name} not online={online} within {WAIT:?}: {items:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub async fn wait_coded(
    logs: &LogCapture,
    instance: &str,
    event: &str,
    code: &str,
) -> Map<String, Value> {
    let deadline = Instant::now() + WAIT;
    loop {
        let records = logs.named(instance, event);
        if let Some(record) = records.iter().find(|record| record["code"] == json!(code)) {
            return record.clone();
        }
        assert!(
            Instant::now() < deadline,
            "no {event} with code {code} for {instance} within {WAIT:?}: {records:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub fn contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected
            .iter()
            .all(|(key, want)| actual.get(key).is_some_and(|have| contains(have, want))),
        (Value::Array(actual), Value::Array(expected)) => expected
            .iter()
            .all(|want| actual.iter().any(|have| contains(have, want))),
        _ => actual == expected,
    }
}

pub async fn get_link_without_cert(desk: &DeskHandle) -> String {
    let addr = join_addr(desk);
    let (config, _pinned) = pairing_config(desk.ca_fingerprint()).expect("pairing TLS config");
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect join {addr}: {e}"));
    let mut tls = TlsConnector::from(config)
        .connect(server_name(), tcp)
        .await
        .unwrap_or_else(|e| panic!("TLS without a client certificate to {addr}: {e}"));
    tls.write_all(b"GET /link HTTP/1.1\r\nHost: ail-desk\r\nConnection: close\r\n\r\n")
        .await
        .expect("send GET /link");
    let mut raw = Vec::new();
    tls.read_to_end(&mut raw).await.expect("read the /link answer");
    String::from_utf8(raw).expect("HTTP answer is UTF-8")
}

pub struct FaultDialer {
    inner: Mutex<Arc<dyn Dialer>>,
    down: AtomicBool,
    cut: Mutex<CancellationToken>,
}

impl FaultDialer {
    pub fn new(inner: Arc<dyn Dialer>) -> Arc<FaultDialer> {
        Arc::new(FaultDialer {
            inner: Mutex::new(inner),
            down: AtomicBool::new(false),
            cut: Mutex::new(CancellationToken::new()),
        })
    }

    pub fn retarget(&self, inner: Arc<dyn Dialer>) {
        *self.inner.lock().expect("fault dialer mutex") = inner;
    }

    pub fn sever(&self) {
        self.down.store(true, Ordering::SeqCst);
        let old = std::mem::replace(
            &mut *self.cut.lock().expect("fault dialer mutex"),
            CancellationToken::new(),
        );
        old.cancel();
    }

    pub fn restore(&self) {
        self.down.store(false, Ordering::SeqCst);
    }
}

impl Dialer for FaultDialer {
    fn dial<'a>(
        &'a self,
        target: &'a DialTarget,
    ) -> BoxFuture<'a, Result<Box<dyn Transport>, ProtoError>> {
        Box::pin(async move {
            if self.down.load(Ordering::SeqCst) {
                return Err(ProtoError::new(
                    LINK_DIAL_FAILED,
                    "the test has severed the network",
                ));
            }
            let dialer = self.inner.lock().expect("fault dialer mutex").clone();
            let inner = dialer.dial(target).await?;
            let cut = self.cut.lock().expect("fault dialer mutex").clone();
            Ok(Box::new(Severable { inner, cut }) as Box<dyn Transport>)
        })
    }
}

struct Severable {
    inner: Box<dyn Transport>,
    cut: CancellationToken,
}

impl Transport for Severable {
    fn split(self: Box<Self>) -> (FrameSink, FrameStream) {
        let (sink, stream) = self.inner.split();
        (sink, Box::pin(stream.take_until(self.cut.cancelled_owned())))
    }
}

struct StandInDesk(mpsc::UnboundedSender<MemTransport>);

impl Dialer for StandInDesk {
    fn dial<'a>(&'a self, _target: &'a DialTarget) -> BoxFuture<'a, Result<Box<dyn Transport>, ProtoError>> {
        Box::pin(async move {
            let (daemon_side, desk_side) = MemTransport::pair();
            self.0
                .send(desk_side)
                .expect("the test takes the desk side of the link");
            Ok(Box::new(daemon_side) as Box<dyn Transport>)
        })
    }
}

fn stand_in_welcome(hello: &Hello) -> Result<Welcome, ErrBody> {
    let (proto, capabilities) = negotiate(hello)?;
    Ok(Welcome {
        proto,
        capabilities,
        capacity: Map::new(),
        config: json!({ "projects": [] }).as_object().cloned().expect("an object"),
    })
}

pub struct StandIn {
    pub daemon: DaemonHandle,
    pub link: Link,
    pub state_dir: PathBuf,
    pub projects_dir: PathBuf,
}

pub async fn joined_offline(root: &Path, instance: &str, client: &str) -> (PathBuf, PathBuf) {
    let desk = start_desk(&root.join("desk"), instance).await;
    let code = issue_code(&desk).await;
    let request = join_request(&desk, &code, client, root, instance);
    let (state_dir, projects_dir) = (request.state_dir.clone(), request.projects_dir.clone());
    ail_daemon::join(request).await.expect("join the desk");
    desk.shutdown().await.expect("shut down the desk");
    (state_dir, projects_dir)
}

pub async fn start_stand_in(
    state_dir: &Path,
    instance: &str,
    configure: impl FnOnce(&mut DaemonConfig),
) -> (DaemonHandle, MemTransport) {
    let (dialed, mut links) = mpsc::unbounded_channel();
    let mut config = DaemonConfig::new(state_dir, instance);
    config.dialer = Arc::new(StandInDesk(dialed));
    configure(&mut config);
    let daemon = Daemon::start(config).await.expect("start the daemon");
    let desk_side = links.recv().await.expect("the daemon dials");
    (daemon, desk_side)
}

pub async fn stand_in(
    root: &Path,
    instance: &str,
    client: &str,
    configure: impl FnOnce(&mut DaemonConfig),
) -> StandIn {
    let (state_dir, projects_dir) = joined_offline(root, instance, client).await;
    let (daemon, desk_side) = start_stand_in(&state_dir, instance, configure).await;
    let (link, _hello) = accept(Box::new(desk_side), stand_in_welcome, LinkConfig::new(instance, client))
        .await
        .expect("the daemon shakes hands");
    StandIn {
        daemon,
        link,
        state_dir,
        projects_dir,
    }
}
