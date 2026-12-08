mod support;

use std::path::Path;

use ail_desk::Plane;
use ail_testkit::{route_contracts, temp_dir};
use serde_json::json;

use support::{config, data_dir, four_planes_toml, open_page, request_from, start, LOOPBACK};

const FOREIGN: &str = "http://evil.example";

fn rows(data: &Path) -> Vec<(String, i64)> {
    let mut counts = Vec::new();
    for (db, tables) in [
        ("desk.db", &["clients", "projects", "ui_bundles", "sessions", "join_codes"][..]),
        ("cfg.db", &["desk_state", "harness_bindings", "resource_capacity", "plugin_envelopes"][..]),
    ] {
        let conn = rusqlite::Connection::open(data.join(db)).unwrap_or_else(|e| panic!("open {db}: {e}"));
        for table in tables {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))
                .unwrap_or_else(|e| panic!("count {db} {table}: {e}"));
            counts.push((format!("{db} {table}"), count));
        }
    }
    counts
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_6_foreign_origin_writes_and_upgrades_are_refused() {
    let root = temp_dir();
    let handle = start(config(root.path(), "dev-e016-origin", &four_planes_toml(&[]))).await;
    let control = handle.addrs(Plane::Control)[0];
    let readonly = handle.addrs(Plane::Readonly)[0];
    let data = data_dir(root.path());
    let before = rows(&data);
    let writes: Vec<_> = route_contracts()
        .into_iter()
        .filter(|route| route.write && route.on("control"))
        .collect();
    assert!(!writes.is_empty(), "routes.yaml lists control writes");
    for route in &writes {
        let mut headers = vec![("Origin", FOREIGN), ("Content-Type", "application/json")];
        if route.method == "GET" {
            headers.extend([
                ("Connection", "Upgrade"),
                ("Upgrade", "websocket"),
                ("Sec-WebSocket-Version", "13"),
                ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ]);
        }
        let response = request_from(LOOPBACK, control, &route.method, &route.sample_path(), &headers).await;
        assert_eq!(response.status, 403, "{route} from {FOREIGN}: {}", response.body);
        assert_eq!(response.json()["code"], json!("ORIGIN_FORBIDDEN"), "{route}: {}", response.body);
    }
    assert_eq!(rows(&data), before, "foreign writes change nothing");

    for plane_addr in [control, readonly] {
        assert_eq!(open_page(plane_addr, Some(FOREIGN)).await.err(), Some(403), "/api/live upgrade from {FOREIGN} on {plane_addr}");
        let same = format!("http://{plane_addr}");
        let mut page = open_page(plane_addr, Some(&same)).await.unwrap_or_else(|status| panic!("same-origin upgrade answered {status}"));
        assert_eq!(page.expect("hello").await["t"], "hello");
        let mut page = open_page(plane_addr, None).await.unwrap_or_else(|status| panic!("upgrade without Origin answered {status}"));
        assert_eq!(page.expect("hello").await["t"], "hello");
    }

    let same = format!("http://{control}");
    for headers in [vec![], vec![("Origin", same.as_str())]] {
        let mut headers = headers;
        headers.push(("Content-Type", "application/json"));
        let stream = ail_testkit::connect_from(LOOPBACK, control).await;
        let response = ail_testkit::http_send(stream, &control.to_string(), "PUT", "/api/state/t/o/k", &headers, br#"{"value":1}"#).await;
        assert_eq!(response.status, 200, "{headers:?}: {}", response.body);
    }
    let read = request_from(LOOPBACK, control, "GET", "/api/state/t/o/k", &[("Origin", FOREIGN)]).await;
    assert_eq!(read.status, 200, "reads ignore Origin: {}", read.body);
    handle.shutdown().await.expect("shutdown");
}
