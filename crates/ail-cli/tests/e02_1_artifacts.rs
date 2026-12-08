mod support;

use std::collections::BTreeSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ail_daemon::IDENTITY_DIR;
use ail_desk::DeskHandle;
use ail_proto::{Identity, cert_from_pem, client_config, key_from_pem, pairing_config, server_name};
use ail_testkit::{HttpResponse, http_get, http_request, http_send, temp_dir};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use support::{WAIT, control, issue_code, join, join_addr, start_desk};

const DECLARED: &str = "version=0.1.0&os=linux&arch=x86_64";
const TIB: u64 = 1 << 40;

struct Stage {
    desk: DeskHandle,
    desk_dir: PathBuf,
    certified: TlsConnector,
    anonymous: TlsConnector,
}

fn identity(state_dir: &Path, desk_dir: &Path) -> Identity {
    let read = |path: &Path| fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let dir = state_dir.join(IDENTITY_DIR);
    Identity {
        cert: cert_from_pem(&read(&dir.join("client.pem"))).expect("client cert"),
        key: key_from_pem(&read(&dir.join("client.key"))).expect("client key"),
        ca: cert_from_pem(&read(&desk_dir.join("tls").join("ca.pem"))).expect("desk CA"),
    }
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        let desk_dir = root.join("desk");
        let desk = start_desk(&desk_dir, instance).await;
        let code = issue_code(&desk).await;
        let state_dir = join(&desk, &code, "c1", root, instance).await.expect("join the desk");
        let certified = TlsConnector::from(client_config(&identity(&state_dir, &desk_dir)).expect("client TLS config"));
        let (pairing, _pinned) = pairing_config(desk.ca_fingerprint()).expect("pairing TLS config");
        Stage {
            desk,
            desk_dir,
            certified,
            anonymous: TlsConnector::from(pairing),
        }
    }

    fn control(&self) -> SocketAddr {
        control(&self.desk)
    }

    async fn upload(&self, query: &str, bytes: &[u8]) -> HttpResponse {
        let addr = self.control();
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let headers = [("Content-Type", "application/octet-stream")];
        http_send(tcp, &addr.to_string(), "POST", &format!("/api/artifacts?{query}"), &headers, bytes).await
    }

    async fn listing(&self, query: &str) -> Vec<Value> {
        let response = http_get(self.control(), &format!("/api/artifacts{query}")).await;
        assert_eq!(response.status, 200, "{}", response.body);
        response.json()["items"].as_array().expect("items list").clone()
    }

    async fn download(&self, tls: &TlsConnector, path: &str) -> HttpResponse {
        let addr = join_addr(&self.desk);
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect join {addr}: {e}"));
        let stream = tls.connect(server_name(), tcp).await.unwrap_or_else(|e| panic!("TLS to {addr}: {e}"));
        http_request(stream, "ail-desk", "GET", path, &[]).await
    }

    fn entries(&self) -> BTreeSet<String> {
        let dir = self.desk_dir.join("artifacts");
        match fs::read_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(e) => panic!("read {}: {e}", dir.display()),
            Ok(entries) => entries
                .map(|entry| entry.expect("read an artifacts entry").file_name().to_string_lossy().into_owned())
                .collect(),
        }
    }

    async fn post_head(&self, content_length: u64, body: &[u8]) -> TcpStream {
        let addr = self.control();
        let mut stream = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect control {addr}: {e}"));
        let head = format!(
            "POST /api/artifacts?{DECLARED} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {content_length}\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.expect("send the request head");
        stream.write_all(body).await.expect("send part of the body");
        stream
    }
}

async fn reply(mut stream: TcpStream) -> (u16, Value) {
    let mut raw = Vec::new();
    tokio::time::timeout(WAIT, stream.read_to_end(&mut raw))
        .await
        .expect("the desk answers in time")
        .expect("read the answer");
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no response head in {}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status in {head}"));
    let body = serde_json::from_slice(&raw[split + 4..])
        .unwrap_or_else(|e| panic!("the answer is not JSON ({e}): {}", String::from_utf8_lossy(&raw)));
    (status, body)
}

async fn wait_until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn content(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        })
        .collect()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_uploaded_artifact_is_listed_with_its_fields_and_downloads_byte_for_byte() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e021-roundtrip").await;
    let bytes = content(3 * 1024 * 1024 + 7, 1);
    let sha = sha256(&bytes);

    let uploaded = stage.upload(DECLARED, &bytes).await;
    assert_eq!(uploaded.status, 200, "{}", uploaded.body);
    let record = uploaded.json();
    let keys: BTreeSet<&str> = record.as_object().expect("a record object").keys().map(String::as_str).collect();
    assert_eq!(keys, BTreeSet::from(["sha256", "size", "uploaded_at", "version", "os", "arch"]));
    assert_eq!(record["sha256"], json!(sha));
    assert_eq!(record["size"], json!(bytes.len()));
    assert_eq!(record["version"], json!("0.1.0"));
    assert_eq!(record["os"], json!("linux"));
    assert_eq!(record["arch"], json!("x86_64"));
    assert!(record["uploaded_at"].as_i64().is_some_and(|at| at > 0), "{record}");

    assert_eq!(stage.listing("").await, vec![record.clone()]);
    assert_eq!(stage.entries(), BTreeSet::from([sha.clone()]), "only the stored artifact, no staging left");

    let downloaded = stage.download(&stage.certified, &format!("/artifacts/{sha}")).await;
    assert_eq!(downloaded.status, 200, "{}", downloaded.body);
    assert_eq!(downloaded.header("content-length"), Some(bytes.len().to_string().as_str()));
    assert_eq!(downloaded.header("content-type"), Some("application/octet-stream"));
    assert_eq!(sha256(&downloaded.bytes), sha);
    assert!(downloaded.bytes == bytes, "the downloaded bytes are the uploaded ones");
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_same_content_uploaded_twice_is_stored_once() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e021-twice").await;
    let first = content(64 * 1024, 2);
    let sha = sha256(&first);

    let once = stage.upload(DECLARED, &first).await;
    assert_eq!(once.status, 200, "{}", once.body);
    let again = stage.upload(DECLARED, &first).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.json(), once.json(), "the second upload answers the stored record");
    assert_eq!(stage.entries(), BTreeSet::from([sha.clone()]));
    assert_eq!(stage.listing("").await.len(), 1);

    let relabeled = stage.upload("version=0.1.0&os=windows&arch=x86_64", &first).await;
    assert_eq!(relabeled.status, 409, "{}", relabeled.body);
    assert_eq!(relabeled.json()["code"], json!("ARTIFACT_CONFLICT"));
    assert_eq!(stage.entries(), BTreeSet::from([sha.clone()]));

    tokio::time::sleep(Duration::from_millis(5)).await;
    let second = content(64 * 1024, 3);
    let newer = stage.upload("version=0.1.1&os=windows&arch=x86_64", &second).await;
    assert_eq!(newer.status, 200, "{}", newer.body);
    let listed = stage.listing("").await;
    assert_eq!(listed, vec![newer.json(), once.json()], "newest first");
    assert_eq!(stage.listing("?limit=1").await, vec![newer.json()]);
    let over = http_get(stage.control(), "/api/artifacts?limit=201").await;
    assert_eq!(over.status, 400, "{}", over.body);
    assert_eq!(over.json()["code"], json!("PAGE_LIMIT_EXCEEDED"));
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_oversized_invalid_or_broken_off_uploads_leave_no_file() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e021-refused").await;

    let (status, body) = reply(stage.post_head(TIB, b"").await).await;
    assert_eq!(status, 413, "{body}");
    assert_eq!(body["code"], json!("ARTIFACT_TOO_LARGE"));
    let max = body["details"]["max_bytes"].as_u64().unwrap_or_else(|| panic!("max_bytes in {body}"));
    assert!(max >= 64 * 1024 * 1024, "the limit holds a release build of ail: {max}");
    let (status, body) = reply(stage.post_head(max + 1, b"").await).await;
    assert_eq!(status, 413, "one byte over the limit: {body}");
    assert_eq!(body["code"], json!("ARTIFACT_TOO_LARGE"));

    for (query, bytes) in [
        ("", &b"ail"[..]),
        ("version=0.1.0&os=linux", b"ail"),
        ("version=0.1.0&os=lin%20ux&arch=x86_64", b"ail"),
        (DECLARED, b""),
    ] {
        let refused = stage.upload(query, bytes).await;
        assert_eq!(refused.status, 400, "{query:?} with {} bytes: {}", bytes.len(), refused.body);
        assert_eq!(refused.json()["code"], json!("INVALID_ARGUMENT"));
    }
    assert_eq!(stage.entries(), BTreeSet::new(), "refused uploads leave no file");

    let mut broken = stage.post_head(1024 * 1024, &content(1000, 4)).await;
    wait_until("the upload is staged", || stage.entries().iter().any(|name| name.starts_with(".tmp-"))).await;
    assert!(stage.listing("").await.is_empty(), "a staged upload is not listed");
    broken.shutdown().await.expect("break the upload off");
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(WAIT, broken.read_to_end(&mut rest)).await;
    wait_until("the staged upload is removed", || stage.entries().is_empty()).await;
    assert!(stage.listing("").await.is_empty());
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_1_download_is_404_for_an_unknown_sha256_and_401_without_a_certificate() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e021-download").await;
    let bytes = content(4096, 5);
    let sha = sha256(&bytes);
    let uploaded = stage.upload(DECLARED, &bytes).await;
    assert_eq!(uploaded.status, 200, "{}", uploaded.body);

    let anonymous = stage.download(&stage.anonymous, &format!("/artifacts/{sha}")).await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    assert_eq!(anonymous.json()["code"], json!("LINK_CERT_REQUIRED"));

    let unknown = sha256(b"never uploaded");
    let missing = stage.download(&stage.certified, &format!("/artifacts/{unknown}")).await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    assert_eq!(missing.json()["code"], json!("NOT_FOUND"));

    for malformed in ["not-a-sha256".to_string(), sha.to_uppercase(), sha[..63].to_string()] {
        let refused = stage.download(&stage.certified, &format!("/artifacts/{malformed}")).await;
        assert_eq!(refused.status, 400, "{malformed}: {}", refused.body);
        assert_eq!(refused.json()["code"], json!("INVALID_ARGUMENT"));
    }

    let stored = stage.download(&stage.certified, &format!("/artifacts/{sha}")).await;
    assert_eq!(stored.status, 200, "{}", stored.body);
    assert!(stored.bytes == bytes);
    stage.desk.shutdown().await.expect("shut down the desk");
}
