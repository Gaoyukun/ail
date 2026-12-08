mod support;

use std::sync::Arc;

use ail_daemon::{Daemon, DaemonConfig};
use ail_proto::{
    ErrBody, Frame, Hello, LinkConfig, MemTransport, Transport, Welcome, WsDialer, accept,
};
use ail_testkit::{assert_event_contract, capture, contract_yaml, temp_dir};
use futures_util::SinkExt;
use serde_json::{Value, json};

use support::{get_link_without_cert, issue_code, join, join_request, start_desk, wait_client};

const DESK: &str = "dev-x2-link-desk";
const DAEMON: &str = "dev-x2-link-daemon";
const PROTO: &str = "dev-x2-link-proto";

fn m1_link_events() -> Vec<String> {
    contract_yaml("logs/events.yaml")["events"]
        .as_sequence()
        .expect("events list")
        .iter()
        .filter(|entry| entry["stage"].as_str() == Some("m1"))
        .filter_map(|entry| entry["event"].as_str())
        .filter(|name| name.starts_with("link."))
        .map(str::to_string)
        .collect()
}

async fn protocol_violation() {
    let (desk_side, peer) = MemTransport::pair();
    let accepted = tokio::spawn(accept(
        Box::new(desk_side),
        |_: &Hello| -> Result<Welcome, ErrBody> { unreachable!("garbage never reaches the policy") },
        LinkConfig::new(PROTO, "x2-garbage"),
    ));
    let (mut sink, _stream) = Box::new(peer).split();
    sink.send(Frame::Text("not json".to_string()))
        .await
        .expect("send garbage");
    let refused = accepted.await.expect("accept task");
    let err = match refused {
        Ok(_) => panic!("the desk accepted a garbage first frame"),
        Err(err) => err,
    };
    assert_eq!(err.code, "PROTO_DECODE_ERROR", "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_every_m1_link_event_is_logged_with_its_fields() {
    let logs = capture();
    let root = temp_dir();
    let desk = start_desk(&root.path().join("desk"), DESK).await;

    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, "c1", root.path(), DAEMON)
        .await
        .expect("join the desk");
    let reused = ail_daemon::join(join_request(&desk, &code, "c2", root.path(), DAEMON)).await;
    assert_eq!(
        reused.expect_err("a used code is refused").code(),
        "JOIN_CODE_INVALID"
    );

    let mut config = DaemonConfig::new(&state_dir, DAEMON);
    config.dialer = Arc::new(WsDialer);
    let daemon = Daemon::start(config).await.expect("start the daemon");
    wait_client(&desk, "c1", true).await;
    daemon.shutdown().await.expect("shut down the daemon");
    wait_client(&desk, "c1", false).await;

    let answer = get_link_without_cert(&desk).await;
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");

    protocol_violation().await;
    desk.shutdown().await.expect("shut down the desk");

    let events = m1_link_events();
    assert!(!events.is_empty(), "events.yaml lists m1 link events");
    for event in &events {
        let records: Vec<_> = [DESK, DAEMON, PROTO]
            .iter()
            .flat_map(|instance| logs.named(instance, event))
            .collect();
        assert!(!records.is_empty(), "no {event} was logged");
        for record in &records {
            assert_event_contract(record, event);
        }
    }

    let handshakes = logs.named(DESK, "link.handshake");
    assert!(
        handshakes
            .iter()
            .any(|record| record["client"] == json!("c1") && record["side"] == json!("desk")),
        "{handshakes:?}"
    );
    let daemon_handshake = logs.named(DAEMON, "link.handshake");
    assert!(
        daemon_handshake
            .iter()
            .any(|record| record["side"] == json!("daemon")),
        "{daemon_handshake:?}"
    );
    let (_, secret) = code.split_once('.').expect("code has fingerprint and secret");
    for record in logs.events(DESK).iter().chain(logs.events(DAEMON).iter()) {
        let text = Value::Object(record.clone()).to_string();
        assert!(
            !text.contains(secret),
            "a log record carries the join code secret: {text}"
        );
    }
}
