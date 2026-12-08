mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ail_daemon::IDENTITY_DIR;
use ail_desk::{Desk, DeskConfig, DeskHandle, Plane, UiAssets};
use ail_proto::{Identity, cert_from_pem, client_config, key_from_pem, pairing_config, server_name};
use ail_testkit::{
    HttpResponse, TarEntry, UI_MANIFEST, assert_event_contract, capture, contract_yaml, http_get, http_put, http_send,
    tar_gz, temp_dir, ui_fixture_shell, ui_manifest, write_desk_toml,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use support::{issue_code, join, join_addr};

const DESK_TOML: &str = "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\nshare = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
const BIG_FILE: usize = 6 * 1024 * 1024;
const PLANES: [(&str, Plane); 3] = [("control", Plane::Control), ("readonly", Plane::Readonly), ("share", Plane::Share)];

struct Stage {
    desk: DeskHandle,
    desk_dir: PathBuf,
    main: TlsConnector,
    other: TlsConnector,
    anonymous: TlsConnector,
}

fn fixture_assets() -> UiAssets {
    UiAssets {
        shell: Some(ui_fixture_shell()),
        binary: String::new(),
    }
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

async fn start(desk_dir: &Path, instance: &str) -> DeskHandle {
    write_desk_toml(desk_dir, DESK_TOML);
    let mut config = DeskConfig::load(desk_dir, instance).expect("load desk.toml");
    config.ui = fixture_assets();
    Desk::start(config).await.expect("start the desk")
}

impl Stage {
    async fn open(root: &Path, instance: &str) -> Stage {
        let desk_dir = root.join("desk");
        let desk = start(&desk_dir, instance).await;
        let mut certified = Vec::new();
        for name in ["main", "other"] {
            let code = issue_code(&desk).await;
            let state_dir = join(&desk, &code, name, root, instance).await.expect("join the desk");
            let config = client_config(&identity(&state_dir, &desk_dir)).expect("client TLS config");
            certified.push(TlsConnector::from(config));
        }
        let control = desk.addrs(Plane::Control)[0];
        let registered = http_put(control, "/api/main-repo", &json!({ "client": "main", "name": "main" })).await;
        assert_eq!(registered.status, 200, "{}", registered.body);
        let (pairing, _pinned) = pairing_config(desk.ca_fingerprint()).expect("pairing TLS config");
        let other = certified.pop().expect("other");
        let main = certified.pop().expect("main");
        Stage {
            desk,
            desk_dir,
            main,
            other,
            anonymous: TlsConnector::from(pairing),
        }
    }

    async fn upload(
        &self,
        who: &TlsConnector,
        plugin: &str,
        archive: &[u8],
        sha256: &str,
        source: Option<&str>,
    ) -> HttpResponse {
        let addr = join_addr(&self.desk);
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect join {addr}: {e}"));
        let tls = who.connect(server_name(), tcp).await.unwrap_or_else(|e| panic!("TLS to {addr}: {e}"));
        let mut headers = vec![("X-Bundle-Sha256", sha256), ("Content-Type", "application/gzip")];
        if let Some(source) = source {
            headers.push(("X-Bundle-Source", source));
        }
        http_send(tls, "ail-desk", "PUT", &format!("/ui-bundles/{plugin}"), &headers, archive).await
    }

    async fn accepted(&self, plugin: &str, salt: &str) -> (Value, String) {
        let (bytes, manifest) = archive(plugin, &json!({}), salt);
        let response = self.upload(&self.main, plugin, &bytes, &sha256(&bytes), Some("prebuilt")).await;
        assert_eq!(response.status, 200, "{plugin}: {}", response.body);
        (manifest, response.json()["build"].as_str().expect("build in the reply").to_string())
    }

    async fn get(&self, plane: Plane, path: &str) -> HttpResponse {
        http_get(self.desk.addrs(plane)[0], path).await
    }

    async fn listing(&self) -> Vec<Value> {
        listing(&self.desk).await
    }

    async fn listed(&self, plugin: &str) -> Value {
        let plugins = self.listing().await;
        plugins
            .iter()
            .find(|item| item["id"] == json!(plugin))
            .unwrap_or_else(|| panic!("{plugin} is not listed: {plugins:?}"))
            .clone()
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.desk_dir.join("desk.db")).expect("open desk.db")
    }

    fn rows(&self, plugin: &str) -> u64 {
        let count: i64 = self
            .db()
            .query_row("SELECT COUNT(*) FROM ui_bundles WHERE plugin = ?1", [plugin], |row| row.get(0))
            .expect("count ui_bundles rows");
        count as u64
    }

    fn active_row(&self, plugin: &str) -> Value {
        self.db()
            .query_row(
                "SELECT host_api, source FROM ui_bundles WHERE plugin = ?1 AND active = 1",
                [plugin],
                |row| Ok(json!({ "host_api": row.get::<_, i64>(0)?, "source": row.get::<_, String>(1)? })),
            )
            .unwrap_or_else(|e| panic!("the active ui_bundles row of {plugin}: {e}"))
    }

    fn builds_on_disk(&self, plugin: &str) -> Vec<String> {
        match fs::read_dir(self.desk_dir.join("ui-bundles").join(plugin)) {
            Err(_) => Vec::new(),
            Ok(entries) => entries
                .map(|entry| entry.expect("read a bundle dir entry").file_name().to_string_lossy().into_owned())
                .collect(),
        }
    }
}

async fn listing(desk: &DeskHandle) -> Vec<Value> {
    let response = http_get(desk.addrs(Plane::Control)[0], "/api/ui/plugins").await;
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["plugins"].as_array().expect("plugins list").clone()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn content(path: &str, salt: &str) -> Vec<u8> {
    if path.ends_with(".css") {
        return format!("body {{ --salt: \"{path} {salt}\"; }}").into_bytes();
    }
    format!("export function register() {{ return {{}}; }}\nexport const salt = \"{path} {salt}\";\n").into_bytes()
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .map(|names| names.iter().map(|name| name.as_str().expect("file name")).collect())
        .unwrap_or_default()
}

fn archive(plugin: &str, bundle: &Value, salt: &str) -> (Vec<u8>, Value) {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let declared = if bundle["files"].is_null() { vec!["entry.js"] } else { names(&bundle["files"]) };
    for name in declared {
        files.insert(name.to_string(), content(name, salt));
    }
    if let Some(count) = bundle["file_count"].as_u64() {
        while (files.len() as u64) + 1 < count {
            let name = format!("chunk-{}.js", files.len());
            files.insert(name.clone(), content(&name, salt));
        }
    }
    if let Some(total) = bundle["total_bytes"].as_u64() {
        let mut left = total as usize;
        while left > 0 {
            let size = left.min(BIG_FILE);
            files.insert(format!("chunk-big-{}.js", files.len()), vec![b' '; size]);
            left -= size;
        }
    }
    let mut listed = files.clone();
    for name in names(&bundle["declared_but_absent"]) {
        listed.insert(name.to_string(), content(name, salt));
    }
    let mut manifest = ui_manifest(plugin, &bundle["manifest"], &listed);
    if let Some(path) = bundle["manifest_files_tampered"].as_str() {
        manifest["files"][path]["sha256"] = json!("0".repeat(64));
    }
    if let Some(path) = bundle["manifest_bytes_tampered"].as_str() {
        let bytes = manifest["files"][path]["bytes"].as_u64().expect("listed bytes");
        manifest["files"][path]["bytes"] = json!(bytes + 1);
    }
    for name in names(&bundle["extra_undeclared"]) {
        files.insert(name.to_string(), content(name, salt));
    }
    if let Some(extra) = bundle["extra_files"].as_object() {
        for (name, text) in extra {
            files.insert(name.clone(), text.as_str().expect("extra file text").as_bytes().to_vec());
        }
    }
    if bundle["no_manifest_json"] != json!(true) {
        files.insert(UI_MANIFEST.to_string(), manifest.to_string().into_bytes());
    }
    let mut entries: Vec<TarEntry<'_>> = files.iter().map(|(path, bytes)| TarEntry::File(path, bytes)).collect();
    if let Some(path) = bundle["extra_entry"].as_str() {
        entries.push(TarEntry::UncheckedPath(path, b"export const escaped = true;"));
    }
    if let Some(link) = bundle["extra_symlink"].as_str() {
        let (path, target) = link.split_once(" -> ").expect("extra_symlink is '<path> -> <target>'");
        entries.push(TarEntry::Symlink(path, target));
    }
    (tar_gz(&entries), manifest)
}

fn placeholders(expected: &Value, plugin: &str, build: &str) -> Value {
    match expected {
        Value::String(text) => json!(text.replace("<id>", plugin).replace("<构建号>", build)),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), placeholders(value, plugin, build)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn assert_listed(id: &str, item: &Value, wanted: &Value) {
    for (key, want) in wanted.as_object().expect("listed is a map") {
        let have = match key.strip_prefix("manifest_") {
            Some(path) => item["manifest"].pointer(&format!("/{}", path.replace('_', "/"))),
            None => item.get(key),
        };
        assert_eq!(have, Some(want), "{id}: listed {key} of {item}");
    }
}

fn header_source(case: &Value) -> Option<&str> {
    match case["header_source"].as_str() {
        None => Some("prebuilt"),
        Some("none") => None,
        Some(source) => Some(source),
    }
}

fn uploads(case: &Value) -> Vec<String> {
    if let Some(steps) = case["upload_sequence"].as_array() {
        return steps
            .iter()
            .map(|step| step["entry_js"].as_str().expect("entry_js").to_string())
            .collect();
    }
    if let Some(count) = case["upload_sequence_count"].as_u64() {
        return (0..count).map(|n| format!("v{n}")).collect();
    }
    if case["upload_twice"] == json!(true) {
        return vec!["same".to_string(), "same".to_string()];
    }
    vec!["same".to_string()]
}

async fn upload_case(stage: &Stage, case: &Value) {
    let id = case["id"].as_str().expect("case id");
    let plugin = case["url_plugin"].as_str().map_or_else(|| format!("p-{id}"), str::to_string);
    let bundle = &case["bundle"];
    let expect = &case["expect"];
    let who = match case["uploader"].as_str() {
        None => &stage.main,
        Some("non_main_client_cert") => &stage.other,
        Some("none") => &stage.anonymous,
        Some(other) => panic!("{id}: unknown uploader {other}"),
    };
    let mut builds = Vec::new();
    let mut last = None;
    for salt in uploads(case) {
        let (bytes, _) = archive(&plugin, bundle, &salt);
        let declared = match case["header_sha256"].as_str() {
            Some("wrong") => sha256(b"not the archive"),
            _ => sha256(&bytes),
        };
        let response = stage.upload(who, &plugin, &bytes, &declared, header_source(case)).await;
        if response.status == 200 {
            builds.push(response.json()["build"].as_str().expect("build in the reply").to_string());
        }
        last = Some(response);
    }
    let response = last.expect("at least one upload");
    let status = expect["status"].as_u64().unwrap_or(200);
    assert_eq!(u64::from(response.status), status, "{id}: {}", response.body);
    if let Some(code) = expect["code"].as_str() {
        assert_eq!(response.json()["code"], json!(code), "{id}: {}", response.body);
    }
    if let Some(text) = expect["message_contains"].as_str() {
        let message = response.json()["message"].as_str().unwrap_or_default().to_string();
        assert!(message.contains(text), "{id}: {}", response.body);
    }
    let build = builds.last().cloned().unwrap_or_default();
    match expect["stored"].as_str() {
        Some("nothing") => {
            assert!(stage.builds_on_disk(&plugin).is_empty(), "{id}: nothing is stored");
            assert_eq!(stage.rows(&plugin), 0, "{id}: no ui_bundles row");
        }
        Some(stored) => {
            let dir = stage.desk_dir.join(stored.replace("<id>", &plugin).replace("<构建号>", &build));
            assert!(dir.join(UI_MANIFEST).is_file(), "{id}: {} holds the bundle", dir.display());
        }
        None => {}
    }
    if expect["file_outside_written"] == json!(false) {
        for path in ["escape.js", "ui-bundles/escape.js"] {
            assert!(!stage.desk_dir.join(path).exists(), "{id}: {path} was written");
        }
        assert!(stage.builds_on_disk(&plugin).is_empty(), "{id}: nothing is stored");
    }
    if !expect["row"].is_null() {
        let row = stage.active_row(&plugin);
        for (key, want) in expect["row"].as_object().expect("row is a map") {
            assert_eq!(&row[key], want, "{id}: ui_bundles.{key}");
        }
    }
    if !expect["listed"].is_null() {
        let item = stage.listed(&plugin).await;
        assert_listed(id, &item, &placeholders(&expect["listed"], &plugin, &build));
    }
    if let Some(rows) = expect["rows"].as_u64() {
        assert_eq!(stage.rows(&plugin), rows, "{id}: ui_bundles rows");
    }
    if let Some(source) = expect["row_source"].as_str() {
        assert_eq!(stage.active_row(&plugin)["source"], json!(source), "{id}: ui_bundles.source");
    }
    if expect["active_build"] == json!("second") {
        assert_ne!(builds[0], builds[1], "{id}: new content gives a new build");
        assert_eq!(stage.listed(&plugin).await["build"], json!(builds[1]), "{id}");
    }
    if expect["first_build_files_still_served"] == json!(true) {
        let old = stage.get(Plane::Control, &format!("/plugins/{plugin}/{}/entry.js", builds[0])).await;
        assert_eq!(old.status, 200, "{id}: the first build stays served: {}", old.body);
    }
    if let Some(kept) = expect["builds_on_disk"].as_u64() {
        let on_disk = stage.builds_on_disk(&plugin);
        assert_eq!(on_disk.len() as u64, kept, "{id}: {on_disk:?}");
        assert_eq!(stage.rows(&plugin), kept, "{id}: the rows follow the kept builds");
        if expect["oldest_removed"] == json!(true) {
            assert!(!on_disk.contains(&builds[0]), "{id}: the oldest build {} is gone", builds[0]);
            let oldest = stage.get(Plane::Control, &format!("/plugins/{plugin}/{}/entry.js", builds[0])).await;
            assert_eq!(oldest.status, 404, "{id}: {}", oldest.body);
        }
    }
}

async fn listing_case(stage: &Stage, case: &Value, theme_plugin: &str) {
    let id = case["id"].as_str().expect("case id");
    let expect = &case["expect"];
    match id {
        "empty-without-uploads" => {
            let root = temp_dir();
            let desk = start(&root.path().join("desk"), "dev-contract-ui-empty").await;
            assert_eq!(json!({ "plugins": listing(&desk).await }), *expect, "{id}");
            desk.shutdown().await.expect("shut down the desk");
        }
        "fields-exact" => {
            let mut manifests = BTreeMap::new();
            for plugin in names(&case["setup"]["uploaded"]) {
                manifests.insert(plugin.to_string(), stage.accepted(plugin, id).await.0);
            }
            let plugins = stage.listing().await;
            let ids: Vec<&str> = plugins.iter().map(|item| item["id"].as_str().expect("id")).collect();
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            assert_eq!(ids, sorted, "{id}: the plugins are in id order");
            let order: Vec<&str> = ids.iter().copied().filter(|plugin| manifests.contains_key(*plugin)).collect();
            assert_eq!(order, names(&expect["order"]), "{id}");
            let keys: Vec<&str> = names(&expect["every_item_keys"]);
            for item in &plugins {
                let mut have: Vec<&str> = item.as_object().expect("item").keys().map(String::as_str).collect();
                let mut want = keys.clone();
                have.sort_unstable();
                want.sort_unstable();
                assert_eq!(have, want, "{id}: {item}");
            }
            if expect["manifest_verbatim"] == json!(true) {
                for (plugin, manifest) in &manifests {
                    assert_eq!(&stage.listed(plugin).await["manifest"], manifest, "{id}: {plugin}");
                }
            }
        }
        "stored-legacy-build-skipped" => legacy_case(case).await,
        "build-file-immutable" => {
            let build = stage.listed(theme_plugin).await["build"].as_str().expect("build").to_string();
            let path = case["request"]
                .as_str()
                .expect("request")
                .strip_prefix("GET ")
                .expect("a GET request")
                .replace("<id>", theme_plugin)
                .replace("<构建号>", &build);
            let file = stage.get(Plane::Control, &path).await;
            assert_eq!(u64::from(file.status), expect["status"].as_u64().expect("status"), "{}", file.body);
            assert_eq!(file.header("cache-control"), expect["cache_control"].as_str());
            let unknown = stage.get(Plane::Control, &path.replace(&build, "000000000000")).await;
            assert_eq!(u64::from(unknown.status), expect["unknown_build_status"].as_u64().expect("status"));
        }
        "shell-static-no-cache-on-three-planes" | "plugin-static-404-everywhere" => {
            let path = case["request"]
                .as_str()
                .expect("request")
                .strip_prefix("GET ")
                .expect("a GET request")
                .replace("<id>", theme_plugin);
            for plane in names(&case["planes"]) {
                let (_, plane) = PLANES
                    .into_iter()
                    .find(|(name, _)| *name == plane)
                    .unwrap_or_else(|| panic!("{id}: unknown plane {plane}"));
                let file = stage.get(plane, &path).await;
                assert_eq!(u64::from(file.status), expect["status"].as_u64().expect("status"), "{id} on {}: {}", plane.name(), file.body);
                if let Some(cache) = expect["cache_control"].as_str() {
                    assert_eq!(file.header("cache-control"), Some(cache), "{id} on {}", plane.name());
                }
            }
        }
        other => panic!("ui/cases.yaml listing case {other} has no test"),
    }
}

async fn legacy_case(case: &Value) {
    let id = case["id"].as_str().expect("case id");
    let only = case["setup"]["data_dir_has_active_build_with_only"].as_str().expect("the only file");
    let logs = capture();
    let instance = "dev-contract-ui-legacy";
    let root = temp_dir();
    let desk_dir = root.path().join("desk");
    start(&desk_dir, instance).await.shutdown().await.expect("shut down the desk");
    let build = "0123456789ab";
    let dir = desk_dir.join("ui-bundles").join("legacy").join(build);
    fs::create_dir_all(&dir).expect("create the stored build");
    fs::write(dir.join(only), r#"{"id":"legacy","kind":"views"}"#).expect("write the legacy file");
    fs::write(dir.join("index.js"), "export function mount() {}").expect("write the legacy entry");
    rusqlite::Connection::open(desk_dir.join("desk.db"))
        .expect("open desk.db")
        .execute(
            "INSERT INTO ui_bundles (plugin, version, sha256, host_api, source, stored_at, active) \
             VALUES ('legacy', ?1, ?2, 1, 'prebuilt', 1, 1)",
            [format!("1.0.0+{build}"), "0".repeat(64)],
        )
        .expect("insert the active legacy build");

    let desk = start(&desk_dir, instance).await;
    let expect = &case["expect"];
    assert_eq!(expect["desk_starts"], json!(true), "{id}");
    let listed = listing(&desk).await.iter().any(|item| item["id"] == json!("legacy"));
    assert_eq!(json!(listed), expect["listed"], "{id}");
    let served = http_get(desk.addrs(Plane::Control)[0], &format!("/plugins/legacy/{build}/index.js")).await;
    assert_eq!(served.status, 404, "{id}: a rejected build is not served: {}", served.body);
    let log = &expect["log"];
    let event = log["event"].as_str().expect("log event");
    let record = logs
        .named(instance, event)
        .into_iter()
        .find(|record| record.get("plugin") == Some(&json!("legacy")))
        .unwrap_or_else(|| panic!("{id}: no {event} for legacy: {:?}", logs.events(instance)));
    assert_event_contract(&record, event);
    let reason = record.get("reason").and_then(Value::as_str).unwrap_or_default();
    assert!(reason.contains(log["reason_contains"].as_str().expect("reason_contains")), "{id}: {record:?}");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_upload_and_listing_cases() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-contract-ui").await;
    let cases = serde_json::to_value(contract_yaml("ui/cases.yaml")).expect("ui/cases.yaml as JSON");
    for case in cases["upload_cases"].as_array().expect("upload_cases") {
        upload_case(&stage, case).await;
    }
    for case in cases["listing_cases"].as_array().expect("listing_cases") {
        listing_case(&stage, case, "p-accept-theme").await;
    }
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_ui_source_cases() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-contract-ui-source").await;
    let cases = serde_json::to_value(contract_yaml("ui/cases.yaml")).expect("ui/cases.yaml as JSON");
    let cases = cases["source_cases"].as_array().expect("source_cases");
    assert!(!cases.is_empty(), "ui/cases.yaml has source cases");
    for case in cases {
        upload_case(&stage, case).await;
    }
    stage.desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_ui_events_carry_their_fields() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-ui-events";
    let stage = Stage::open(root.path(), instance).await;
    let (good, _) = archive("panels", &json!({}), "good");
    let response = stage.upload(&stage.main, "panels", &good, &sha256(&good), Some("prebuilt")).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let (built, _) = archive("built", &json!({}), "built");
    let response = stage.upload(&stage.main, "built", &built, &sha256(&built), Some("client_build")).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let (bad, _) = archive("broken", &json!({ "manifest": { "entry": "main.js" } }), "bad");
    let response = stage.upload(&stage.main, "broken", &bad, &sha256(&bad), Some("prebuilt")).await;
    assert_eq!(response.status, 400, "{}", response.body);

    let shell = logs.wait_for(instance, "ui.shell_loaded", Duration::from_secs(5));
    assert_event_contract(&shell, "ui.shell_loaded");
    let accepted = logs.named(instance, "ui.plugin_accepted");
    let modes: Vec<&Value> = accepted.iter().filter_map(|record| record.get("mode")).collect();
    assert_eq!(modes, [&json!("prebuilt"), &json!("client_build")], "{accepted:?}");
    for record in &accepted {
        assert_event_contract(record, "ui.plugin_accepted");
    }
    let rejected = logs.named(instance, "ui.plugin_rejected");
    let refused = rejected
        .iter()
        .find(|record| record.get("plugin") == Some(&json!("broken")))
        .unwrap_or_else(|| panic!("no ui.plugin_rejected for the broken bundle: {rejected:?}"));
    assert_event_contract(refused, "ui.plugin_rejected");

    stage.desk.shutdown().await.expect("shut down the desk");
}
