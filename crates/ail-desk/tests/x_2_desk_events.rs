mod support;

use std::time::Duration;

use ail_desk::Plane;
use ail_testkit::{assert_event_contract, capture, http_get, temp_dir};
use serde_json::{Value, json};

use support::{
    OTHER_LOOPBACK, config, four_planes_toml, listen_toml, note_fields, planes_json, refused,
    request_from, route_note, start,
};

const WAIT: Duration = Duration::from_secs(10);

#[tokio::test(flavor = "multi_thread")]
async fn x_2_desk_logs_bound_and_ready_and_serves_health() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-desk-ready";
    let handle = start(config(
        root.path(),
        instance,
        &listen_toml(&[
            ("control", "127.0.0.1:0"),
            ("readonly", "127.0.0.1:0"),
            ("join", "127.0.0.1:0"),
        ]),
    ))
    .await;

    let bound = logs.named(instance, "desk.listen.bound");
    for (plane, addrs) in handle.planes() {
        for addr in addrs {
            let record = bound
                .iter()
                .find(|record| {
                    record["plane"] == json!(plane.name())
                        && record["addr"] == json!(addr.to_string())
                })
                .unwrap_or_else(|| panic!("no desk.listen.bound for {plane:?} {addr}: {bound:?}"));
            assert_event_contract(record, "desk.listen.bound");
        }
    }
    let ready = logs.wait_for(instance, "desk.ready", WAIT);
    assert_event_contract(&ready, "desk.ready");
    let planes: Value = serde_json::from_str(ready["planes"].as_str().expect("planes text"))
        .expect("planes is JSON");
    assert_eq!(planes, planes_json(&handle));
    assert_eq!(ready["version"], json!(env!("CARGO_PKG_VERSION")));

    let control = handle.addrs(Plane::Control)[0];
    let health = http_get(control, "/api/health").await;
    assert_eq!(health.status, 200, "{}", health.body);
    let body = health.json();
    let mut keys: Vec<String> = body.as_object().expect("object").keys().cloned().collect();
    let mut want: Vec<String> = note_fields(&route_note("GET", "/api/health"))
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    keys.sort();
    want.sort();
    assert_eq!(keys, want, "health body fields follow routes.yaml");
    assert_eq!(body["status"], json!("ok"));
    assert_eq!(body["instance"], json!(instance));
    assert_eq!(body["version"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(body["telemetry_degraded"], json!(false));
    assert_eq!(body["planes"], planes_json(&handle));

    let capabilities = http_get(control, "/api/capabilities").await;
    assert_eq!(capabilities.status, 200, "{}", capabilities.body);
    let body = capabilities.json();
    let fields = note_fields(&route_note("GET", "/api/capabilities"));
    assert_eq!(body.as_object().expect("object").len(), fields.len());
    for (key, values) in fields {
        let allowed: Vec<&str> = values.split('|').map(str::trim).collect();
        assert!(allowed.contains(&"control"), "{key}: {values}");
        assert_eq!(
            body[&key],
            json!("control"),
            "control plane answers {key} = control"
        );
    }

    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_desk_listen_rejected_is_logged() {
    let logs = capture();
    let instance = "dev-x2-desk-rejected";
    let root = temp_dir();
    let err = refused(config(
        root.path(),
        instance,
        &listen_toml(&[("control", "0.0.0.0:0"), ("join", "127.0.0.1:0")]),
    ))
    .await;
    assert_eq!(err.code(), "WILDCARD_BIND_FORBIDDEN");
    let shared = "127.0.0.1:47001";
    let root = temp_dir();
    let err = refused(config(
        root.path(),
        instance,
        &listen_toml(&[("control", shared), ("join", shared)]),
    ))
    .await;
    assert_eq!(err.code(), "LISTENER_ADDRESS_CONFLICT");

    let rejected = logs.named(instance, "desk.listen.rejected");
    let seen: Vec<(Value, Value, Value)> = rejected
        .iter()
        .map(|record| {
            assert_event_contract(record, "desk.listen.rejected");
            (
                record["plane"].clone(),
                record["addr"].clone(),
                record["code"].clone(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (
                json!("control"),
                json!("0.0.0.0:0"),
                json!("WILDCARD_BIND_FORBIDDEN")
            ),
            (
                json!("join"),
                json!(shared),
                json!("LISTENER_ADDRESS_CONFLICT")
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_cidr_denied_is_logged_without_the_share_token() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-cidr-denied";
    let handle = start(config(
        root.path(),
        instance,
        &four_planes_toml(&[("readonly", "127.0.0.1/32"), ("share", "127.0.0.1/32")]),
    ))
    .await;
    let forged = [("X-Forwarded-For", "127.0.0.1")];
    for (plane, path) in [
        (Plane::Readonly, "/api/health?limit=1"),
        (Plane::Share, "/s/secret-e01-token"),
    ] {
        let response =
            request_from(OTHER_LOOPBACK, handle.addrs(plane)[0], "GET", path, &forged).await;
        assert_eq!(response.status, 403, "{}", response.body);
    }

    let denied = logs.named(instance, "http.cidr_denied");
    assert_eq!(denied.len(), 2, "{denied:?}");
    for (record, (plane, path)) in denied
        .iter()
        .zip([("readonly", "/api/health"), ("share", "/s/{token}")])
    {
        assert_event_contract(record, "http.cidr_denied");
        assert_eq!(record["plane"], json!(plane));
        assert_eq!(record["path"], json!(path));
        let peer = record["peer_addr"].as_str().expect("peer_addr text");
        assert!(peer.starts_with("127.0.0.2:"), "{record:?}");
        assert!(
            !format!("{record:?}").contains("secret-e01-token"),
            "the share token stays out of the log: {record:?}"
        );
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_second_desk_on_a_held_dir_logs_lock_conflict_until_shutdown() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-desk-lock";
    let toml = listen_toml(&[("control", "127.0.0.1:0"), ("join", "127.0.0.1:0")]);
    let first = start(config(root.path(), instance, &toml)).await;
    let err = refused(config(root.path(), instance, &toml)).await;
    assert_eq!(err.code(), "DATA_DIR_LOCKED", "{err}");
    let record = logs.wait_for(instance, "dir.lock_conflict", WAIT);
    assert_event_contract(&record, "dir.lock_conflict");
    assert_eq!(record["code"], json!("DATA_DIR_LOCKED"));

    first.shutdown().await.expect("shutdown the first desk");
    let second = start(config(root.path(), instance, &toml)).await;
    let health = http_get(second.addrs(Plane::Control)[0], "/api/health").await;
    assert_eq!(health.status, 200);
    second.shutdown().await.expect("shutdown the second desk");
}
