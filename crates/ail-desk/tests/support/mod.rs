#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ail_desk::{Desk, DeskConfig, DeskError, DeskHandle, Plane, UiAssets};
use ail_proto::{pairing_config, server_name};
use ail_testkit::{HttpResponse, connect_from, contract_yaml, http_request, ui_fixture_shell, write_desk_toml};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub fn ui_assets() -> UiAssets {
    UiAssets {
        shell: Some(ui_fixture_shell()),
        binary: String::new(),
    }
}

pub fn config_with_ui(root: &Path, instance: &str, toml: &str) -> DeskConfig {
    let mut config = config(root, instance, toml);
    config.ui = ui_assets();
    config
}

pub struct Page {
    ws: WebSocketStream<TcpStream>,
}

pub async fn open_page(addr: SocketAddr, origin: Option<&str>) -> Result<Page, u16> {
    let mut request = format!("ws://{addr}/api/live")
        .into_client_request()
        .expect("a ws:// address is a client request");
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("Origin", origin.parse().expect("an origin is a header value"));
    }
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    match tokio_tungstenite::client_async(request, tcp).await {
        Ok((ws, _)) => Ok(Page { ws }),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Err(response.status().as_u16()),
        Err(e) => panic!("WebSocket handshake with {addr}: {e}"),
    }
}

impl Page {
    pub async fn recv(&mut self, wait: Duration) -> Option<Value> {
        loop {
            let next = tokio::time::timeout(wait, self.ws.next()).await.ok()??;
            match next.unwrap_or_else(|e| panic!("read /api/live: {e}")) {
                Message::Text(text) => {
                    let value: Value = serde_json::from_str(text.as_str())
                        .unwrap_or_else(|e| panic!("/api/live sent non-JSON ({e}): {text}"));
                    if value["t"] != "ping" {
                        return Some(value);
                    }
                }
                Message::Close(_) => return None,
                _ => {}
            }
        }
    }

    pub async fn expect(&mut self, what: &str) -> Value {
        self.recv(Duration::from_secs(10))
            .await
            .unwrap_or_else(|| panic!("/api/live sent no message: expected {what}"))
    }

    pub async fn send(&mut self, message: Value) {
        self.ws
            .send(Message::Text(message.to_string().into()))
            .await
            .unwrap_or_else(|e| panic!("send {message} on /api/live: {e}"));
    }

    pub async fn collect(&mut self, quiet: Duration, keep: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut kept = Vec::new();
        while let Some(message) = self.recv(quiet).await {
            if keep(&message) {
                kept.push(message);
            }
        }
        kept
    }
}

pub fn seed_session(data: &Path, session: &str) {
    let db = rusqlite::Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch("PRAGMA foreign_keys = OFF;").expect("foreign keys off");
    db.execute(
        "INSERT INTO sessions (id, owner, role, permissions, harness, client, machine_set, interactive, cwd, status, schedulable, process_alive, created_at) \
         VALUES (?1, 'user', 'direct', '[]', 'claude', 'c1', '[]', 1, '.', 'ready', 0, 0, 0)",
        [session],
    )
    .expect("insert a session");
}

pub fn hot_transcripts(data: &Path) -> PathBuf {
    let mut shards: Vec<PathBuf> = std::fs::read_dir(data)
        .expect("read the data dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("transcripts-") && name.ends_with(".db"))
        })
        .collect();
    shards.sort();
    shards.pop().expect("a transcripts shard")
}

pub fn append_blocks(data: &Path, session: &str, seqs: std::ops::RangeInclusive<i64>) {
    let db = rusqlite::Connection::open(hot_transcripts(data)).expect("open the hot transcripts shard");
    for seq in seqs {
        let content = serde_json::Value::String(format!("block {seq} of {session}")).to_string();
        let hash = ail_store::content_hash(content.as_bytes());
        db.execute(
            "INSERT OR IGNORE INTO blobs (hash, codec, size, data) VALUES (?1, 'raw', ?2, ?3)",
            rusqlite::params![hash, content.len() as i64, content.as_bytes()],
        )
        .expect("insert a blob");
        db.execute(
            "INSERT INTO chat_blocks (session_id, seq, turn_id, context_epoch, kind, origin_kind, summary, content_hash, at) \
             VALUES (?1, ?2, 't1', 0, 'assistant_message', NULL, ?3, ?4, ?2)",
            rusqlite::params![session, seq, format!("b{seq}"), hash],
        )
        .expect("insert a chat block");
    }
}

pub const HTTP_PLANES: [Plane; 3] = [Plane::Control, Plane::Readonly, Plane::Share];
pub const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
pub const OTHER_LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2));

pub fn four_planes_toml(allow: &[(&str, &str)]) -> String {
    let mut text = listen_toml(&[
        ("control", "127.0.0.1:0"),
        ("readonly", "127.0.0.1:0"),
        ("share", "127.0.0.1:0"),
        ("join", "127.0.0.1:0"),
    ]);
    if !allow.is_empty() {
        text.push_str("[allow]\n");
        for (plane, cidr) in allow {
            text.push_str(&format!("{plane} = [\"{cidr}\"]\n"));
        }
    }
    text
}

pub async fn request_from(
    local: IpAddr,
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> HttpResponse {
    let stream = connect_from(local, addr).await;
    http_request(stream, &addr.to_string(), method, path, headers).await
}

pub async fn request(addr: SocketAddr, method: &str, path: &str) -> HttpResponse {
    request_from(LOOPBACK, addr, method, path, &[]).await
}

pub async fn join_request_from(
    local: IpAddr,
    handle: &DeskHandle,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> HttpResponse {
    let addr = handle.addrs(Plane::Join)[0];
    let (config, _pinned) = pairing_config(handle.ca_fingerprint()).expect("pairing TLS config");
    let tcp: TcpStream = connect_from(local, addr).await;
    let tls = TlsConnector::from(config)
        .connect(server_name(), tcp)
        .await
        .unwrap_or_else(|e| panic!("TLS without a client certificate to {addr}: {e}"));
    http_request(tls, "ail-desk", method, path, headers).await
}

pub fn data_dir(root: &Path) -> PathBuf {
    root.join("data")
}

pub fn config(root: &Path, instance: &str, toml: &str) -> DeskConfig {
    let data = data_dir(root);
    write_desk_toml(&data, toml);
    DeskConfig::load(&data, instance).unwrap_or_else(|e| panic!("load desk.toml: {e}\n{toml}"))
}

pub fn listen_toml(planes: &[(&str, &str)]) -> String {
    let mut lines = vec!["[listen]".to_string()];
    for (plane, addr) in planes {
        lines.push(format!("{plane} = [\"{addr}\"]"));
    }
    lines.join("\n") + "\n"
}

pub async fn start(config: DeskConfig) -> DeskHandle {
    Desk::start(config)
        .await
        .unwrap_or_else(|e| panic!("start desk: {e}"))
}

pub async fn refused(config: DeskConfig) -> DeskError {
    match Desk::start(config).await {
        Ok(handle) => {
            handle.shutdown().await.expect("shut down unexpected desk");
            panic!("the desk started although it should have been refused")
        }
        Err(err) => err,
    }
}

pub fn planes_json(handle: &DeskHandle) -> serde_json::Value {
    let planes: BTreeMap<&str, Vec<String>> = handle
        .planes()
        .iter()
        .map(|(plane, addrs)| {
            (
                plane.name(),
                addrs.iter().map(SocketAddr::to_string).collect(),
            )
        })
        .collect();
    serde_json::to_value(planes).expect("encode planes")
}

pub fn route_note(method: &str, path: &str) -> String {
    let doc = contract_yaml("api/routes.yaml");
    let route = doc["routes"]
        .as_sequence()
        .expect("routes list")
        .iter()
        .find(|route| {
            route["method"].as_str() == Some(method) && route["path"].as_str() == Some(path)
        })
        .unwrap_or_else(|| panic!("routes.yaml has no {method} {path}"));
    let planes: Vec<&str> = route["planes"]
        .as_sequence()
        .expect("planes list")
        .iter()
        .filter_map(|plane| plane.as_str())
        .collect();
    assert!(
        planes.contains(&"control"),
        "{method} {path} is a control route"
    );
    assert_eq!(
        route["stage"].as_str(),
        Some("m1"),
        "{method} {path} is due in m1"
    );
    route["note"].as_str().expect("route note").to_string()
}

pub fn note_fields(note: &str) -> Vec<(String, String)> {
    let inner = note
        .trim()
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or_else(|| panic!("route note is not a braced field list: {note}"));
    let mut fields = Vec::new();
    let mut depth = 0;
    let mut current = String::new();
    for ch in inner.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                fields.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    fields.push(current);
    fields
        .into_iter()
        .map(|field| match field.split_once(':') {
            Some((key, value)) => (key.trim().to_string(), value.trim().to_string()),
            None => (field.trim().to_string(), String::new()),
        })
        .collect()
}
