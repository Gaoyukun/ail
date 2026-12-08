use std::time::Duration;

use ail_proto::{
    Decoded, Decoder, ErrBody, Frame, FrameSink, FrameStream, Hello, LINK_TIMEOUT, Link,
    LinkConfig, MemTransport, Msg, Side, Transport, Welcome, accept, connect, encode,
    offered_range,
};
use ail_testkit::contract_yaml;
use futures_util::{SinkExt, StreamExt};
use serde_json::Map;

const BEAT: Duration = Duration::from_millis(200);
const WAIT: Duration = Duration::from_secs(10);

fn short(client: &str) -> LinkConfig {
    let mut config = LinkConfig::new("dev-contract-heartbeat", client);
    config.heartbeat = BEAT;
    config.request_timeout = WAIT;
    config
}

fn hello() -> Hello {
    Hello {
        proto: offered_range(),
        binary: "0.0.0".to_string(),
        client_name: "c1".to_string(),
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
        capabilities: Vec::new(),
        harnesses: Vec::new(),
        switch_id: None,
        home: "/home/c1".to_string(),
    }
}

fn welcome() -> Welcome {
    Welcome {
        proto: offered_range().max,
        capabilities: Vec::new(),
        capacity: Map::new(),
        config: Map::new(),
    }
}

fn halves(transport: MemTransport) -> (FrameSink, FrameStream) {
    Box::new(transport).split()
}

async fn next_frame(stream: &mut FrameStream) -> Frame {
    tokio::time::timeout(WAIT, stream.next())
        .await
        .expect("a frame within the wait")
        .expect("the peer is still connected")
        .expect("a well-formed frame")
}

async fn closed_code(link: &Link) -> String {
    tokio::time::timeout(WAIT, link.closed())
        .await
        .expect("the link closes within the wait")
        .code
}

#[test]
fn contract_proto_heartbeat_defaults_follow_families_yaml() {
    let doc = contract_yaml("proto/families.yaml");
    let heartbeat = &doc["envelope"]["heartbeat"];
    let config = LinkConfig::new("dev-contract-heartbeat", "c1");
    assert_eq!(
        config.heartbeat,
        Duration::from_secs(heartbeat["interval_s"].as_u64().expect("interval_s"))
    );
    assert_eq!(
        u64::from(config.misses),
        heartbeat["misses_before_timeout"]
            .as_u64()
            .expect("misses_before_timeout")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_proto_heartbeat_keeps_an_answering_link_open() {
    let (daemon_side, desk_side) = MemTransport::pair();
    let desk = tokio::spawn(accept(
        Box::new(desk_side),
        |_: &Hello| -> Result<Welcome, ErrBody> { Ok(welcome()) },
        short("c1"),
    ));
    let (daemon, _) = connect(Box::new(daemon_side), hello(), short("c1"))
        .await
        .expect("handshake");
    let (desk, _) = desk.await.expect("accept task").expect("accept");
    tokio::time::sleep(BEAT * 12).await;
    assert!(!daemon.is_closed(), "{:?}", daemon.close_reason());
    assert!(!desk.is_closed(), "{:?}", desk.close_reason());
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_proto_heartbeat_daemon_times_out_after_missed_pongs() {
    let (daemon_side, desk_side) = MemTransport::pair();
    let silent_desk = tokio::spawn(async move {
        let (mut sink, mut stream) = halves(desk_side);
        let decoder = Decoder::new(Side::Desk);
        let frame = next_frame(&mut stream).await;
        let Decoded::Request { id, .. } = decoder.decode(&frame, &|_| None).expect("hello") else {
            panic!("the first daemon frame is the hello request");
        };
        let reply = Msg::new("link", "welcome", welcome()).expect("welcome");
        sink.send(encode(1, Some(id), &reply).expect("encode welcome"))
            .await
            .expect("send welcome");
        let mut pings = 0;
        while let Some(frame) = stream.next().await {
            if let Frame::Text(text) = frame.expect("a frame") {
                pings += usize::from(text.contains(r#""t":"ping""#));
            }
        }
        pings
    });
    let (daemon, _) = connect(Box::new(daemon_side), hello(), short("c1"))
        .await
        .expect("handshake");
    assert_eq!(closed_code(&daemon).await, LINK_TIMEOUT);
    let pings = tokio::time::timeout(WAIT, silent_desk)
        .await
        .expect("the daemon hangs up")
        .expect("silent desk task");
    assert!(pings >= 3, "{pings} pings before the timeout");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_proto_heartbeat_desk_closes_a_silent_daemon() {
    let (daemon_side, desk_side) = MemTransport::pair();
    let desk = tokio::spawn(accept(
        Box::new(desk_side),
        |_: &Hello| -> Result<Welcome, ErrBody> { Ok(welcome()) },
        short("c1"),
    ));
    let (mut sink, mut stream) = halves(daemon_side);
    let request = Msg::new("link", "hello", hello()).expect("hello");
    sink.send(encode(1, None, &request).expect("encode hello"))
        .await
        .expect("send hello");
    next_frame(&mut stream).await;
    let (desk, _) = desk.await.expect("accept task").expect("accept");
    assert_eq!(closed_code(&desk).await, LINK_TIMEOUT);
    drop((sink, stream));
}
