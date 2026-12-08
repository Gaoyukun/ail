mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use ail_desk::{DeskConfig, DeskHandle, Plane};
use ail_testkit::{
    HttpResponse, LogCapture, SHELL_META, TarEntry, api_contract, assert_event_contract, capture, contract_yaml,
    http_get, http_send, shell_meta, tar_gz, temp_dir, ui_fixture_shell,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;

use support::{config, data_dir, four_planes_toml, open_page, request, start, ui_assets};

const CASES: [&str; 10] = [
    "upload-activates",
    "old-assets-kept",
    "api-contract-mismatch",
    "invalid-bundle",
    "activate",
    "planes",
    "keeps-five",
    "binary-change-resets",
    "same-binary-keeps",
    "rejected-at-start",
];

struct Package {
    archive: Vec<u8>,
    sha256: String,
    asset: String,
}

const SHARED: &str = "assets/shared.js";

fn package_with(salt: &str, meta: Option<Vec<u8>>) -> Package {
    package_files(salt, meta, false)
}

fn package_files(salt: &str, meta: Option<Vec<u8>>, shared: bool) -> Package {
    let mut files: BTreeMap<String, Vec<u8>> = ui_fixture_shell();
    if shared {
        files.insert(SHARED.to_string(), b"export const shared = 1;".to_vec());
    }
    files.remove("assets/app.js");
    let asset = format!("assets/app-{salt}.js");
    files.insert(asset.clone(), format!("export const app = {salt:?};").into_bytes());
    files.insert("static/sdk.js".to_string(), format!("export const sdk = {salt:?};").into_bytes());
    match meta {
        Some(meta) => files.insert(SHELL_META.to_string(), meta),
        None => files.remove(SHELL_META),
    };
    let entries: Vec<TarEntry<'_>> = files.iter().map(|(path, bytes)| TarEntry::File(path, bytes)).collect();
    let archive = tar_gz(&entries);
    let sha256 = Sha256::digest(&archive).iter().map(|byte| format!("{byte:02x}")).collect();
    Package { archive, sha256, asset }
}

fn package(salt: &str) -> Package {
    package_with(salt, Some(shell_meta(&api_contract(), salt)))
}

fn desk_config(root: &Path, instance: &str, binary: &str) -> DeskConfig {
    let mut config = config(root, instance, &four_planes_toml(&[]));
    config.ui = ui_assets();
    config.ui.binary = binary.to_string();
    config
}

fn control(desk: &DeskHandle) -> std::net::SocketAddr {
    desk.addrs(Plane::Control)[0]
}

async fn put_shell(desk: &DeskHandle, package: &Package, sha256: &str) -> HttpResponse {
    let addr = control(desk);
    let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    http_send(
        tcp,
        &addr.to_string(),
        "PUT",
        &format!("/api/ui/shell?sha256={sha256}"),
        &[("Content-Type", "application/gzip")],
        &package.archive,
    )
    .await
}

async fn uploaded(desk: &DeskHandle, package: &Package) -> String {
    let response = put_shell(desk, package, &package.sha256).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let reply = response.json();
    assert_eq!(reply["source"], json!("uploaded"), "{reply}");
    reply["build"].as_str().expect("build in the reply").to_string()
}

async fn activate(desk: &DeskHandle, build: &str) -> HttpResponse {
    let addr = control(desk);
    let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    let body = json!({ "build": build }).to_string();
    http_send(
        tcp,
        &addr.to_string(),
        "POST",
        "/api/ui/shell/activate",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await
}

async fn status(desk: &DeskHandle) -> Value {
    let response = http_get(control(desk), "/api/ui/shell").await;
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()
}

async fn page_build(desk: &DeskHandle) -> String {
    let index = http_get(control(desk), "/").await;
    assert_eq!(index.status, 200, "{}", index.body);
    let marker = r#"<meta name="ail-shell-build" content=""#;
    let at = index.body.find(marker).unwrap_or_else(|| panic!("no shell build meta: {}", index.body)) + marker.len();
    index.body[at..at + 12].to_string()
}

fn embedded_build(status: &Value) -> String {
    status["embedded"]["build"].as_str().expect("an embedded shell").to_string()
}

fn event(logs: &LogCapture, instance: &str, name: &str) -> Map<String, Value> {
    let record = logs.wait_for(instance, name, Duration::from_secs(5));
    assert_event_contract(&record, name);
    record
}

#[test]
fn contract_ui_shell_cases_are_all_covered() {
    let contract = contract_yaml("ui/shell.yaml");
    let ids: Vec<&str> = contract["cases"]
        .as_sequence()
        .expect("cases")
        .iter()
        .map(|case| case["id"].as_str().expect("case id"))
        .collect();
    assert_eq!(ids, CASES, "ui/shell.yaml and this test list the same cases in the same order");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_upload_activates() {
    let logs = capture();
    let instance = "dev-ui-shell-upload";
    let root = temp_dir();
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    let mut page = open_page(control(&desk), None).await.expect("upgrade /api/live");
    page.expect("hello").await;
    let build = uploaded(&desk, &package("one")).await;
    let changed = page
        .collect(Duration::from_millis(500), |message| message["t"] == "changed" && message["kind"] == "ui")
        .await;
    assert!(!changed.is_empty(), "the upload pushes changed{{ui}}");
    assert_eq!(page_build(&desk).await, build);
    let plugins = http_get(control(&desk), "/api/ui/plugins").await.json();
    assert_eq!(plugins["shell_build"], json!(build), "{plugins}");
    let sdk = http_get(control(&desk), "/plugins/shell/static/sdk.js").await;
    assert_eq!(sdk.body, r#"export const sdk = "one";"#);
    let mut fresh = open_page(control(&desk), None).await.expect("upgrade /api/live");
    assert_eq!(fresh.expect("hello").await["shell_build"], json!(build));
    let shown = status(&desk).await;
    assert_eq!(shown["active"]["source"], json!("uploaded"), "{shown}");
    assert_eq!(shown["active"]["build"], json!(build), "{shown}");
    assert_eq!(shown["active"]["commit"], json!("one"), "{shown}");
    let accepted = event(&logs, instance, "ui.shell_accepted");
    assert_eq!(accepted["build"], json!(build), "{accepted:?}");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_old_assets_kept() {
    let root = temp_dir();
    let desk = start(desk_config(root.path(), "dev-ui-shell-assets", "ail a")).await;
    let first = package("first");
    uploaded(&desk, &first).await;
    let second = package("second");
    uploaded(&desk, &second).await;
    for asset in [&first.asset, &second.asset] {
        let response = http_get(control(&desk), &format!("/{asset}")).await;
        assert_eq!(response.status, 200, "{asset}: {}", response.body);
    }
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_api_contract_mismatch() {
    let logs = capture();
    let instance = "dev-ui-shell-contract";
    let root = temp_dir();
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    let before = page_build(&desk).await;
    let stale = package_with("stale", Some(shell_meta("000000000000", "stale")));
    let response = put_shell(&desk, &stale, &stale.sha256).await;
    assert_eq!(response.status, 400, "{}", response.body);
    assert_eq!(response.json()["code"], json!("SHELL_API_INCOMPATIBLE"), "{}", response.body);
    assert_eq!(page_build(&desk).await, before);
    let refused = event(&logs, instance, "ui.shell_refused");
    assert_eq!(refused["code"], json!("SHELL_API_INCOMPATIBLE"), "{refused:?}");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_invalid_bundle() {
    let root = temp_dir();
    let desk = start(desk_config(root.path(), "dev-ui-shell-invalid", "ail a")).await;
    let before = page_build(&desk).await;
    let bare = package_with("bare", None);
    let good = package("good");
    let zeros = "0".repeat(64);
    for (package, sha256) in [(&bare, bare.sha256.as_str()), (&good, zeros.as_str())] {
        let response = put_shell(&desk, package, sha256).await;
        assert_eq!(response.status, 400, "{}", response.body);
        assert_eq!(response.json()["code"], json!("INVALID_BUNDLE"), "{}", response.body);
    }
    assert_eq!(page_build(&desk).await, before);
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_activate() {
    let logs = capture();
    let instance = "dev-ui-shell-activate";
    let root = temp_dir();
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    let build = uploaded(&desk, &package("kept")).await;
    let embedded = embedded_build(&status(&desk).await);
    let mut page = open_page(control(&desk), None).await.expect("upgrade /api/live");
    page.expect("hello").await;
    for (target, expected, source) in [("embedded", &embedded, "embedded"), (build.as_str(), &build, "uploaded")] {
        let response = activate(&desk, target).await;
        assert_eq!(response.status, 200, "{target}: {}", response.body);
        assert_eq!(response.json(), json!({ "build": expected, "source": source }));
        assert_eq!(&page_build(&desk).await, expected, "{target}");
        let changed = page
            .collect(Duration::from_millis(500), |message| message["t"] == "changed" && message["kind"] == "ui")
            .await;
        assert!(!changed.is_empty(), "activating {target} pushes changed{{ui}}");
    }
    let activated = event(&logs, instance, "ui.shell_activated");
    assert_eq!(activated["source"], json!("embedded"), "{activated:?}");
    let missing = activate(&desk, "abcdefabcdef").await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    assert_eq!(missing.json()["code"], json!("NOT_FOUND"), "{}", missing.body);
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_planes() {
    let root = temp_dir();
    let desk = start(desk_config(root.path(), "dev-ui-shell-planes", "ail a")).await;
    let readonly = desk.addrs(Plane::Readonly)[0];
    let shown = http_get(readonly, "/api/ui/shell").await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    assert_eq!(shown.json(), status(&desk).await);
    let put = request(readonly, "PUT", "/api/ui/shell").await;
    assert!([404, 405].contains(&put.status), "readonly PUT answered {}: {}", put.status, put.body);
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_keeps_five() {
    let root = temp_dir();
    let desk = start(desk_config(root.path(), "dev-ui-shell-five", "ail a")).await;
    let mut builds = Vec::new();
    for salt in ["b1", "b2", "b3", "b4", "b5", "b6"] {
        let shared = matches!(salt, "b1" | "b2");
        let package = package_files(salt, Some(shell_meta(&api_contract(), salt)), shared);
        builds.push(uploaded(&desk, &package).await);
    }
    let shared = http_get(control(&desk), &format!("/{SHARED}")).await;
    assert_eq!(shared.status, 200, "b2 still holds {SHARED} after b1 is dropped: {}", shared.body);
    let shown = status(&desk).await;
    let kept: Vec<&str> = shown["uploaded"]
        .as_array()
        .expect("uploaded list")
        .iter()
        .map(|item| item["build"].as_str().expect("build"))
        .collect();
    let newest: Vec<&str> = builds[1..].iter().rev().map(String::as_str).collect();
    assert_eq!(kept, newest, "{shown}");
    let dir = data_dir(root.path()).join("ui-bundles").join("shell");
    assert!(!dir.join(&builds[0]).exists(), "the oldest build is removed");
    assert!(dir.join(&builds[5]).is_dir(), "the newest build is kept");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_binary_change_resets() {
    let logs = capture();
    let instance = "dev-ui-shell-reset";
    let root = temp_dir();
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    let build = uploaded(&desk, &package("old")).await;
    desk.shutdown().await.expect("shut down the desk");
    for _ in 0..2 {
        let desk = start(desk_config(root.path(), instance, "ail b")).await;
        let shown = status(&desk).await;
        assert_eq!(shown["active"]["source"], json!("embedded"), "{shown}");
        assert_eq!(page_build(&desk).await, embedded_build(&shown));
        desk.shutdown().await.expect("shut down the desk");
    }
    let reset = event(&logs, instance, "ui.shell_reset");
    assert_eq!(reset["build"], json!(build), "{reset:?}");
    assert_eq!(logs.named(instance, "ui.shell_reset").len(), 1, "the reset happens once");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_same_binary_keeps() {
    let logs = capture();
    let instance = "dev-ui-shell-keep";
    let root = temp_dir();
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    let build = uploaded(&desk, &package("stay")).await;
    desk.shutdown().await.expect("shut down the desk");
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    assert_eq!(page_build(&desk).await, build);
    let loaded = logs.named(instance, "ui.shell_loaded");
    let last = loaded.last().expect("ui.shell_loaded");
    assert_event_contract(last, "ui.shell_loaded");
    assert_eq!(last["source"], json!("uploaded"), "{last:?}");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_shell_rejected_at_start() {
    let logs = capture();
    let instance = "dev-ui-shell-rejected";
    let root = temp_dir();
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    let build = uploaded(&desk, &package("broken")).await;
    desk.shutdown().await.expect("shut down the desk");
    let meta = data_dir(root.path()).join("ui-bundles").join("shell").join(&build).join(SHELL_META);
    fs::write(&meta, b"{}").unwrap_or_else(|e| panic!("break {}: {e}", meta.display()));
    let desk = start(desk_config(root.path(), instance, "ail a")).await;
    let shown = status(&desk).await;
    assert_eq!(shown["active"]["source"], json!("embedded"), "{shown}");
    assert_eq!(shown["rejected"]["build"], json!(build), "{shown}");
    assert!(shown["rejected"]["reason"].as_str().is_some_and(|reason| reason.contains("INVALID_BUNDLE")), "{shown}");
    let rejected = event(&logs, instance, "ui.shell_rejected");
    assert_eq!(rejected["build"], json!(build), "{rejected:?}");
    desk.shutdown().await.expect("shut down the desk");
}
