mod support;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ail_daemon::{CONFIG_FILE, Daemon, DaemonConfig, DaemonHandle};
use ail_desk::{DeskHandle, Plane};
use ail_proto::{cert_from_pem, key_from_pem, server_config};
use ail_testkit::{
    LogCapture, assert_event_contract, capture, commit_files, free_loopback_port, http_get, http_put, init_repo,
    temp_dir, ui_manifest, ui_source_manifest,
};
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use support::{WAIT, control, issue_code, join, join_addr, start_desk_with, wait_client};

const CLIENT: &str = "c1";
const DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
const ENTRY: &str = "export function register() { return { views: {} }; }\n";
const STYLE: &str = "body { margin: 0; }\n";
const BUILD_WAIT: Duration = Duration::from_secs(300);
const SOURCE_PACKAGE: &str = "{\"name\": \"sourced\", \"private\": true, \"type\": \"module\", \
     \"peerDependencies\": {\"@ail/ui-sdk\": \"^1.0.0\", \"react\": \"^19.0.0\", \"react-dom\": \"^19.0.0\"}}\n";
const PEERS_PACKAGE: &str = "{\"name\": \"peers\", \"private\": true, \"type\": \"module\", \
     \"dependencies\": {\"local-dep\": \"file:./local-dep\"}, \
     \"peerDependencies\": {\"@ail/ui-sdk\": \"^1.0.0\", \"react\": \"^19.0.0\", \"react-dom\": \"^19.0.0\"}}\n";

fn source(text: &str) -> String {
    format!(
        "import {{ useState }} from \"react\";\n\
         import {{ useAccessMode }} from \"@ail/ui-sdk\";\n\
         import \"./style.css\";\n\
         function Main() {{\n  const [count] = useState(0);\n  return <p data-mode={{useAccessMode()}}>{{\"{text}\"}} {{count}}</p>;\n}}\n\
         export function register() {{\n  return {{ views: {{ main: Main }} }};\n}}\n"
    )
}

fn themed_manifest(id: &str) -> Value {
    let mut manifest = ui_source_manifest(id);
    manifest["contributes"]["themes"] =
        json!([{ "id": "plain", "label": { "zh": "素", "en": "Plain" }, "layout": "skin", "stylesheet": "theme.css" }]);
    manifest
}

fn prebuilt_manifest(id: &str, files: &[(&str, &str)], overrides: &Value) -> String {
    let files: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
        .collect();
    ui_manifest(id, overrides, &files).to_string()
}

fn remote(root: &Path, name: &str, files: &[(&str, &str)]) -> String {
    let dir = root.join("remotes").join(name);
    init_repo(&dir);
    commit_files(&dir, files, "initial");
    dir.to_string_lossy().replace('\\', "/")
}

fn prebuilt_remote(root: &Path) -> String {
    let manifest = prebuilt_manifest("panels", &[("entry.js", ENTRY)], &json!({}));
    remote(
        root,
        "panels",
        &[
            (".ail/plugin.yaml", "version: 1\nui: {path: ui/dist}\n"),
            ("ui/dist/manifest.json", &manifest),
            ("ui/dist/entry.js", ENTRY),
        ],
    )
}

fn sourced_remote(root: &Path, name: &str, manifest: &Value, files: &[(&str, &str)]) -> String {
    let manifest = manifest.to_string();
    let mut all = vec![
        (".ail/plugin.yaml", "version: 1\nui: {path: ui}\n"),
        ("ui/manifest.json", manifest.as_str()),
    ];
    all.extend_from_slice(files);
    remote(root, name, &all)
}

struct Stage {
    desk: DeskHandle,
    desk_dir: PathBuf,
    state_dir: PathBuf,
    logs: LogCapture,
    instance: &'static str,
}

impl Stage {
    async fn open(root: &Path, instance: &'static str) -> Stage {
        let logs = capture();
        let desk_dir = root.join("desk");
        let desk = start_desk_with(&desk_dir, instance, DESK_TOML).await;
        let code = issue_code(&desk).await;
        let state_dir = join(&desk, &code, CLIENT, root, instance).await.expect("join the desk");
        Stage {
            desk,
            desk_dir,
            state_dir,
            logs,
            instance,
        }
    }

    fn config(&self) -> DaemonConfig {
        let mut config = DaemonConfig::new(&self.state_dir, self.instance);
        config.dialer = Arc::new(self.desk.mem_dialer());
        config.reconnect_min = Duration::from_millis(50);
        config.reconnect_max = Duration::from_millis(400);
        config.config_poll = Duration::from_millis(300);
        config
    }

    async fn start(&self, config: DaemonConfig) -> DaemonHandle {
        let daemon = Daemon::start(config).await.expect("start the daemon");
        wait_client(&self.desk, CLIENT, true).await;
        let bindings = json!({ "items": [{ "scope": "tier", "key": "default", "harness": "claude" }] });
        let bound = http_put(control(&self.desk), "/api/cfg/harness-bindings", &bindings).await;
        assert_eq!(bound.status, 200, "{}", bound.body);
        daemon
    }

    async fn main_repo(&self, root: &Path, plugins: &[(&str, &str)]) {
        let mut main_yaml = "version: 1\nprojects:\n  - {name: main, kind: main}\n".to_string();
        for (name, remote) in plugins {
            main_yaml.push_str(&format!("  - {{name: {name}, kind: plugin, remote: '{remote}'}}\n"));
        }
        let main_dir = root.join(format!("projects-{CLIENT}")).join("main");
        init_repo(&main_dir);
        commit_files(&main_dir, &[(".ail/main.yaml", &main_yaml)], "main config");
        let registered = http_put(control(&self.desk), "/api/main-repo", &json!({ "client": CLIENT, "name": "main" })).await;
        assert_eq!(registered.status, 200, "{}", registered.body);
    }

    async fn listed(&self, plugin: &str, wait: Duration, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + wait;
        loop {
            let response = http_get(control(&self.desk), "/api/ui/plugins").await;
            assert_eq!(response.status, 200, "{}", response.body);
            let plugins = response.json()["plugins"].as_array().expect("plugins list").clone();
            if let Some(item) = plugins.iter().find(|item| item["id"] == json!(plugin) && wanted(item)) {
                return item.clone();
            }
            if Instant::now() >= deadline {
                let events: Vec<_> = self
                    .logs
                    .events(self.instance)
                    .into_iter()
                    .filter(|record| {
                        let event = record.get("event").and_then(Value::as_str).unwrap_or_default();
                        event.starts_with("config.") || event.starts_with("ui.") || event.starts_with("project")
                    })
                    .collect();
                panic!("{plugin} is not listed as wanted within {wait:?}: {plugins:?}; events: {events:#?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn file(&self, item: &Value, name: &str) -> String {
        let base = item["base_url"].as_str().unwrap_or_else(|| panic!("{item} has no base_url"));
        let path = format!("{base}{name}");
        let file = http_get(self.desk.addrs(Plane::Readonly)[0], &path).await;
        assert_eq!(file.status, 200, "{path}: {}", file.body);
        file.body
    }

    fn wait_named(&self, event: &str, count: usize, wait: Duration) -> Vec<Map<String, Value>> {
        let deadline = Instant::now() + wait;
        loop {
            let records = self.logs.named(self.instance, event);
            if records.len() >= count {
                return records;
            }
            assert!(Instant::now() < deadline, "{count} {event} not seen within {wait:?}: {records:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn rows(&self, plugin: &str) -> Vec<(String, String, i64)> {
        let db = rusqlite::Connection::open(self.desk_dir.join("desk.db")).expect("open desk.db");
        let mut statement = db
            .prepare("SELECT version, source, active FROM ui_bundles WHERE plugin = ?1 ORDER BY stored_at")
            .expect("prepare the ui_bundles query");
        let rows = statement
            .query_map([plugin], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("query ui_bundles");
        rows.collect::<Result<_, _>>().expect("read ui_bundles rows")
    }
}

type Live = WebSocketStream<TcpStream>;

async fn next_message(live: &mut Live) -> Value {
    loop {
        let frame = live
            .next()
            .await
            .expect("/api/live stays open")
            .unwrap_or_else(|e| panic!("read /api/live: {e}"));
        if let Message::Text(text) = frame {
            return serde_json::from_str(text.as_str()).unwrap_or_else(|e| panic!("/api/live sent no JSON ({e}): {text}"));
        }
    }
}

async fn live(addr: SocketAddr) -> Live {
    let url = format!("ws://{addr}/api/live");
    let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect readonly {addr}: {e}"));
    let (mut live, _) = tokio_tungstenite::client_async(url.as_str(), tcp)
        .await
        .unwrap_or_else(|e| panic!("open {url}: {e}"));
    let hello = tokio::time::timeout(WAIT, next_message(&mut live)).await.expect("the hello of /api/live");
    assert_eq!(hello["t"], json!("hello"), "{hello}");
    live
}

async fn ui_changed(live: &mut Live) {
    let deadline = tokio::time::Instant::now() + BUILD_WAIT;
    loop {
        let message = tokio::time::timeout_at(deadline, next_message(live))
            .await
            .unwrap_or_else(|_| panic!("no changed {{kind: ui}} on /api/live within {BUILD_WAIT:?}"));
        if message["t"] == json!("changed") && message["kind"] == json!("ui") {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_4_main_client_uploads_committed_prebuilt_ui_plugins_after_the_config_push() {
    let root = temp_dir();
    let root = root.path();
    let stage = Stage::open(root, "dev-x4-ui-upload").await;
    let mut config = stage.config();
    config.node.path = Some(OsString::new());
    let daemon = stage.start(config).await;

    let built = [("entry.js", ENTRY), ("style.css", STYLE)];
    let manifest = prebuilt_manifest("panels", &built, &json!({ "styles": ["style.css"] }));
    let panels = remote(
        root,
        "panels",
        &[
            (".ail/plugin.yaml", "version: 1\nui: {path: ui/dist}\n"),
            ("ui/dist/manifest.json", &manifest),
            ("ui/dist/entry.js", ENTRY),
            ("ui/dist/style.css", STYLE),
        ],
    );
    let sourced = sourced_remote(
        root,
        "sourced",
        &ui_source_manifest("sourced"),
        &[("ui/package.json", SOURCE_PACKAGE), ("ui/src/index.tsx", &source("never built"))],
    );
    stage.main_repo(root, &[("panels", &panels), ("sourced", &sourced)]).await;

    let item = stage.listed("panels", WAIT, |_| true).await;
    let build = item["build"].as_str().expect("build").to_string();
    assert_eq!(item["source"], json!("prebuilt"), "{item}");
    assert_eq!(item["base_url"], json!(format!("/plugins/panels/{build}/")), "{item}");
    let uploaded: Value = serde_json::from_str(&manifest).expect("the manifest is JSON");
    assert_eq!(item["manifest"], uploaded, "the manifest is listed as uploaded");
    assert_eq!(stage.file(&item, "entry.js").await, ENTRY);
    assert_eq!(stage.file(&item, "style.css").await, STYLE);

    let failed = stage.logs.wait_for(stage.instance, "ui.build_failed", WAIT);
    assert_eq!(failed.get("project"), Some(&json!("sourced")), "{failed:?}");
    assert_eq!(failed.get("code"), Some(&json!("UI_NODE_NOT_FOUND")), "{failed:?}");
    let uploaded = stage.logs.wait_for(stage.instance, "ui.uploaded", WAIT);
    assert_eq!(uploaded.get("build"), Some(&json!(build)), "{uploaded:?}");
    assert_eq!(uploaded.get("source"), Some(&json!("prebuilt")), "{uploaded:?}");

    assert_eq!(stage.rows("panels"), vec![(format!("1.0.0+{build}"), "prebuilt".to_string(), 1)]);
    assert!(stage.rows("sourced").is_empty(), "a source directory that did not build is not uploaded");

    daemon.shutdown().await.expect("shut down the daemon");
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_4_main_client_builds_source_ui_plugins_uploads_them_as_client_build_and_rebuilds_on_commit() {
    let root = temp_dir();
    let root = root.path();
    let stage = Stage::open(root, "dev-x4-ui-build").await;
    let mut config = stage.config();
    config.node.cache = Some(Path::new(env!("CARGO_TARGET_TMPDIR")).join("x4-npm-cache"));
    let daemon = stage.start(config).await;

    let first_source = source("source v1");
    let sourced = sourced_remote(
        root,
        "sourced",
        &themed_manifest("sourced"),
        &[
            ("ui/package.json", SOURCE_PACKAGE),
            ("ui/src/index.tsx", &first_source),
            ("ui/src/style.css", STYLE),
            ("ui/public/theme.css", ":root { --plain: 1; }\n"),
        ],
    );
    stage.main_repo(root, &[("sourced", &sourced)]).await;

    let item = stage.listed("sourced", BUILD_WAIT, |_| true).await;
    assert_eq!(item["source"], json!("client_build"), "{item}");
    let first = item["build"].as_str().expect("build").to_string();
    let manifest = &item["manifest"];
    assert_eq!(manifest["entry"], json!("entry.js"), "{manifest}");
    assert_eq!(manifest["styles"], json!(["style.css"]), "{manifest}");
    assert_eq!(manifest["contributes"]["themes"][0]["stylesheet"], json!("theme.css"), "{manifest}");
    let files: Vec<&String> = manifest["files"].as_object().expect("files").keys().collect();
    assert!(files.iter().any(|path| *path == "theme.css"), "public/ is copied as it is: {manifest}");
    assert_eq!(stage.file(&item, "theme.css").await, ":root { --plain: 1; }\n");
    let entry = stage.file(&item, "entry.js").await;
    assert!(entry.contains("source v1"), "{entry}");
    for name in ["react", "react/jsx-runtime", "@ail/ui-sdk"] {
        assert!(entry.contains(&format!("from \"{name}\"")), "{name} is imported from the shell: {entry}");
    }
    assert!(ail_daemon::check_built(&BTreeMap::from([("entry.js".to_string(), entry.into_bytes())])).is_ok());
    let built = stage.logs.wait_for(stage.instance, "ui.built", WAIT);
    assert_eq!(built.get("plugin"), Some(&json!("sourced")), "{built:?}");
    let uploaded = stage.logs.wait_for(stage.instance, "ui.uploaded", WAIT);
    assert_eq!(uploaded.get("build"), Some(&json!(first)), "{uploaded:?}");
    assert_eq!(uploaded.get("source"), Some(&json!("client_build")), "{uploaded:?}");
    assert_eq!(stage.rows("sourced"), vec![(format!("1.0.0+{first}"), "client_build".to_string(), 1)]);

    let mut changes = live(stage.desk.addrs(Plane::Readonly)[0]).await;
    let clone = root.join(format!("projects-{CLIENT}")).join("sourced");
    commit_files(&clone, &[("ui/src/index.tsx", &source("source v2"))], "v2");
    ui_changed(&mut changes).await;
    let item = stage.listed("sourced", BUILD_WAIT, |item| item["build"] != json!(first)).await;
    let second = item["build"].as_str().expect("build").to_string();
    let entry = stage.file(&item, "entry.js").await;
    assert!(entry.contains("source v2"), "{entry}");
    assert_eq!(
        stage.rows("sourced"),
        vec![
            (format!("1.0.0+{first}"), "client_build".to_string(), 0),
            (format!("1.0.0+{second}"), "client_build".to_string(), 1),
        ]
    );

    daemon.shutdown().await.expect("shut down the daemon");
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_4_source_builds_that_bundle_react_or_the_sdk_or_import_foreign_modules_are_refused_before_upload() {
    let root = temp_dir();
    let root = root.path();
    let stage = Stage::open(root, "dev-x4-ui-misbundled").await;
    let mut config = stage.config();
    config.node.cache = Some(Path::new(env!("CARGO_TARGET_TMPDIR")).join("x4-npm-cache"));
    let daemon = stage.start(config).await;

    let index = "import { mark } from \"./vendor.js\";\nexport function register() { return { views: { main: () => mark } }; }\n";
    let cases = [
        (
            "bundles-react",
            vec![("ui/src/vendor.js", "export const mark = \"__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE\";\n")],
            ["entry.js", "__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE"],
        ),
        (
            "bundles-sdk",
            vec![("ui/src/vendor.js", "export const mark = \"__AIL_UI_SDK_RUNTIME__\";\n")],
            ["entry.js", "__AIL_UI_SDK_RUNTIME__"],
        ),
        (
            "foreign-import",
            vec![
                ("ui/src/vendor.js", "export const mark = \"plain\";\n"),
                ("ui/public/legacy.js", "import \"left-pad\";\nimport \"https://cdn.example.com/x.js\";\n"),
            ],
            ["legacy.js", "\"left-pad\""],
        ),
    ];
    let mut projects = Vec::new();
    for (name, files, _) in &cases {
        let mut files = files.clone();
        files.push(("ui/package.json", SOURCE_PACKAGE));
        files.push(("ui/src/index.tsx", index));
        projects.push((*name, sourced_remote(root, name, &ui_source_manifest(name), &files)));
    }
    let listed: Vec<(&str, &str)> = projects.iter().map(|(name, remote)| (*name, remote.as_str())).collect();
    stage.main_repo(root, &listed).await;

    let rejected = stage.wait_named("ui.plugin_rejected", cases.len(), BUILD_WAIT);
    for (name, _, hits) in &cases {
        let record = rejected
            .iter()
            .find(|record| record.get("plugin") == Some(&json!(name)))
            .unwrap_or_else(|| panic!("{name} is not refused: {rejected:?}"));
        assert_event_contract(record, "ui.plugin_rejected");
        let reason = record.get("reason").and_then(Value::as_str).unwrap_or_default();
        for hit in hits {
            assert!(reason.contains(hit), "{name}: the reason names {hit}: {reason}");
        }
        assert!(stage.rows(name).is_empty(), "{name} is not uploaded");
    }
    let foreign = rejected
        .iter()
        .find(|record| record.get("plugin") == Some(&json!("foreign-import")))
        .and_then(|record| record.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(foreign.contains("https://cdn.example.com/x.js"), "{foreign}");
    assert!(stage.logs.named(stage.instance, "ui.built").is_empty(), "nothing refused is reported built");
    let response = http_get(control(&stage.desk), "/api/ui/plugins").await;
    assert_eq!(response.json()["plugins"], json!([]), "{}", response.body);

    daemon.shutdown().await.expect("shut down the daemon");
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_4_a_source_plugin_with_private_peer_dependencies_installs_without_the_network() {
    let root = temp_dir();
    let root = root.path();
    let stage = Stage::open(root, "dev-x4-ui-peers").await;
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("x4-npm-cache");
    let mut config = stage.config();
    config.node.cache = Some(cache.clone());
    let daemon = stage.start(config).await;
    let warm = sourced_remote(
        root,
        "warm",
        &ui_source_manifest("warm"),
        &[
            ("ui/package.json", SOURCE_PACKAGE),
            ("ui/src/index.tsx", &source("warm")),
            ("ui/src/style.css", STYLE),
        ],
    );
    stage.main_repo(root, &[("warm", &warm)]).await;
    stage.listed("warm", BUILD_WAIT, |_| true).await;
    daemon.shutdown().await.expect("shut down the daemon");

    let peers = sourced_remote(
        root,
        "peers",
        &ui_source_manifest("peers"),
        &[
            ("ui/package.json", PEERS_PACKAGE),
            ("ui/local-dep/package.json", "{\"name\": \"local-dep\", \"version\": \"1.0.0\", \"type\": \"module\", \"main\": \"index.js\"}\n"),
            ("ui/local-dep/index.js", "export function greet(text) { return `local ${text}`; }\n"),
            (
                "ui/src/index.tsx",
                "import { greet } from \"local-dep\";\nimport { useWorld } from \"@ail/ui-sdk\";\n\
                 export function register() { return { views: { main: () => greet(String(useWorld((world) => world.goals.length))) } }; }\n",
            ),
        ],
    );
    let main_dir = root.join(format!("projects-{CLIENT}")).join("main");
    let main_yaml = format!(
        "version: 1\nprojects:\n  - {{name: main, kind: main}}\n  - {{name: warm, kind: plugin, remote: '{warm}'}}\n  - {{name: peers, kind: plugin, remote: '{peers}'}}\n"
    );
    commit_files(&main_dir, &[(".ail/main.yaml", &main_yaml)], "add peers");
    let mut offline = stage.config();
    offline.node.cache = Some(cache);
    offline.node.registry = Some(format!("http://127.0.0.1:{}", free_loopback_port()));
    let daemon = stage.start(offline).await;

    let item = stage.listed("peers", BUILD_WAIT, |_| true).await;
    assert_eq!(item["source"], json!("client_build"), "{item}");
    let entry = stage.file(&item, "entry.js").await;
    assert!(entry.contains("local "), "the dependency is bundled: {entry}");
    assert!(entry.contains("from \"@ail/ui-sdk\""), "the private peer stays external: {entry}");

    daemon.shutdown().await.expect("shut down the daemon");
    stage.desk.shutdown().await.expect("shut down the desk");
}

struct Proxy {
    addr: SocketAddr,
    up: Arc<AtomicBool>,
    accepted: Arc<AtomicUsize>,
}

async fn proxy_down_until_up(to: SocketAddr) -> Proxy {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the proxy");
    let addr = listener.local_addr().expect("the proxy address");
    let up = Arc::new(AtomicBool::new(false));
    let accepted = Arc::new(AtomicUsize::new(0));
    let (open, count) = (up.clone(), accepted.clone());
    tokio::spawn(async move {
        loop {
            let (mut inbound, _) = listener.accept().await.expect("accept on the proxy");
            count.fetch_add(1, Ordering::SeqCst);
            if !open.load(Ordering::SeqCst) {
                drop(inbound);
                continue;
            }
            tokio::spawn(async move {
                let mut outbound = TcpStream::connect(to).await.unwrap_or_else(|e| panic!("connect {to}: {e}"));
                let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
            });
        }
    });
    Proxy { addr, up, accepted }
}

async fn desk_answering_without_a_build(desk_dir: &Path) -> (SocketAddr, Arc<AtomicUsize>) {
    let read = |name: &str| {
        fs::read_to_string(desk_dir.join("tls").join(name)).unwrap_or_else(|e| panic!("read tls/{name}: {e}"))
    };
    let config = server_config(
        &cert_from_pem(&read("ca.pem")).expect("desk CA"),
        vec![cert_from_pem(&read("server.pem")).expect("desk server certificate")],
        key_from_pem(&read("server.key")).expect("desk server key"),
    )
    .expect("server TLS config");
    let acceptor = TlsAcceptor::from(config);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the fake desk");
    let addr = listener.local_addr().expect("the fake desk address");
    let answered = Arc::new(AtomicUsize::new(0));
    let count = answered.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.expect("accept on the fake desk");
            let mut tls = acceptor.accept(tcp).await.expect("TLS on the fake desk");
            let mut request = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = tls.read(&mut buf).await.expect("read the upload");
                assert!(n > 0, "the upload ended before its body");
                request.extend_from_slice(&buf[..n]);
                let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |value| value.trim().parse().expect("a numeric content-length"));
                if request.len() >= end + 4 + length {
                    break;
                }
            }
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await
                .expect("answer the upload");
            tls.shutdown().await.expect("close the fake desk connection");
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    (addr, answered)
}

#[tokio::test(flavor = "multi_thread")]
async fn x_4_an_upload_answered_200_without_a_build_fails_and_is_not_sent_again() {
    let root = temp_dir();
    let root = root.path();
    let stage = Stage::open(root, "dev-x4-ui-no-build").await;
    let (fake, answered) = desk_answering_without_a_build(&stage.desk_dir).await;
    let toml_path = stage.state_dir.join(CONFIG_FILE);
    let text = fs::read_to_string(&toml_path).expect("read daemon.toml");
    let mut daemon_toml: toml::Table = toml::from_str(&text).expect("daemon.toml is TOML");
    daemon_toml.insert("desk".to_string(), toml::Value::String(fake.to_string()));
    fs::write(&toml_path, toml::to_string(&daemon_toml).expect("encode daemon.toml")).expect("point daemon.toml at the fake desk");
    let daemon = stage.start(stage.config()).await;

    let panels = prebuilt_remote(root);
    stage.main_repo(root, &[("panels", &panels)]).await;

    let failed = stage.logs.wait_for(stage.instance, "ui.upload_failed", WAIT);
    assert_eq!(failed.get("plugin"), Some(&json!("panels")), "{failed:?}");
    let detail = failed.get("detail").and_then(Value::as_str).unwrap_or_default();
    assert!(detail.contains("without a build"), "{failed:?}");
    assert_eq!(failed.get("retry_ms"), None, "a 200 without a build is not retried: {failed:?}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let events = upload_events(&stage);
    assert!(!events.iter().any(|(event, _)| event == "ui.uploaded"), "{events:?}");
    for stretch in between_pushes(&events) {
        assert!(failures(stretch).iter().all(Option::is_none), "{events:?}");
        assert!(failures(stretch).len() <= 1, "no upload is sent again without a config change: {events:?}");
    }
    let sent = events.iter().filter(|(event, _)| event == "ui.upload_failed").count();
    assert_eq!(answered.load(Ordering::SeqCst), sent, "{events:?}");

    daemon.shutdown().await.expect("shut down the daemon");
    stage.desk.shutdown().await.expect("shut down the desk");
}

fn upload_events(stage: &Stage) -> Vec<(String, Option<u64>)> {
    stage
        .logs
        .events(stage.instance)
        .iter()
        .filter_map(|record| {
            let event = record.get("event")?.as_str()?;
            matches!(event, "config.pushed" | "ui.upload_failed" | "ui.uploaded")
                .then(|| (event.to_string(), record.get("retry_ms").and_then(Value::as_u64)))
        })
        .collect()
}

fn between_pushes(events: &[(String, Option<u64>)]) -> Vec<&[(String, Option<u64>)]> {
    events.split(|(event, _)| event == "config.pushed").skip(1).collect()
}

fn failures(stretch: &[(String, Option<u64>)]) -> Vec<Option<u64>> {
    stretch
        .iter()
        .filter(|(event, _)| event == "ui.upload_failed")
        .map(|(_, retry_ms)| *retry_ms)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn x_4_a_failed_upload_is_sent_again_without_a_config_change() {
    let root = temp_dir();
    let root = root.path();
    let stage = Stage::open(root, "dev-x4-ui-retry").await;
    let proxy = proxy_down_until_up(join_addr(&stage.desk)).await;
    let toml_path = stage.state_dir.join(CONFIG_FILE);
    let text = fs::read_to_string(&toml_path).expect("read daemon.toml");
    let mut daemon_toml: toml::Table = toml::from_str(&text).expect("daemon.toml is TOML");
    daemon_toml.insert("desk".to_string(), toml::Value::String(proxy.addr.to_string()));
    let text = toml::to_string(&daemon_toml).expect("encode daemon.toml");
    fs::write(&toml_path, text).expect("point daemon.toml at the proxy");
    let daemon = stage.start(stage.config()).await;

    let panels = prebuilt_remote(root);
    stage.main_repo(root, &[("panels", &panels)]).await;

    let deadline = Instant::now() + WAIT;
    loop {
        let events = upload_events(&stage);
        if between_pushes(&events).iter().any(|stretch| failures(stretch).len() >= 2) {
            break;
        }
        assert!(Instant::now() < deadline, "no failed upload was sent again within {WAIT:?}: {events:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    proxy.up.store(true, Ordering::SeqCst);

    let item = stage.listed("panels", WAIT, |_| true).await;
    let build = item["build"].as_str().expect("build").to_string();
    let uploaded = stage.logs.wait_for(stage.instance, "ui.uploaded", WAIT);
    assert_eq!(uploaded.get("build"), Some(&json!(build)), "{uploaded:?}");
    let events = upload_events(&stage);
    assert_eq!(events.last().map(|(event, _)| event.as_str()), Some("ui.uploaded"), "{events:?}");
    assert_eq!(events.iter().filter(|(event, _)| event == "ui.uploaded").count(), 1, "{events:?}");
    for stretch in between_pushes(&events) {
        let backoff = failures(stretch);
        let expected: Vec<Option<u64>> = (0..backoff.len()).map(|at| Some((50u64 << at).min(400))).collect();
        assert_eq!(backoff, expected, "each failed upload is logged and sent again, the wait doubling up to reconnect_max: {events:?}");
    }

    tokio::time::sleep(Duration::from_secs(1)).await;
    let attempts = events.iter().filter(|(event, _)| event.starts_with("ui.upload")).count();
    assert_eq!(proxy.accepted.load(Ordering::SeqCst), attempts, "one connection per attempt, none after the upload: {events:?}");
    assert_eq!(upload_events(&stage), events, "nothing more is sent once the upload is taken");
    assert_eq!(stage.rows("panels"), vec![(format!("1.0.0+{build}"), "prebuilt".to_string(), 1)]);

    daemon.shutdown().await.expect("shut down the daemon");
    stage.desk.shutdown().await.expect("shut down the desk");
}
