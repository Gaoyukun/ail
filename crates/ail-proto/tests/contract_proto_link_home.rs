use ail_proto::{HarnessInfo, Hello, Msg, offered_range};
use ail_testkit::contract_yaml;
use serde_json::{Value, json};

fn hello(home: &str) -> Hello {
    Hello {
        proto: offered_range(),
        binary: "0.1.0-rc".to_string(),
        client_name: "c1".to_string(),
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
        capabilities: Vec::new(),
        harnesses: vec![HarnessInfo {
            name: "script-engine".to_string(),
            version: "0.1.0-rc".to_string(),
        }],
        switch_id: None,
        home: home.to_string(),
    }
}

#[test]
fn contract_proto_link_hello_carries_the_daemon_home() {
    let families = contract_yaml("proto/families.yaml");
    let row = families["families"]["link"]
        .as_sequence()
        .expect("the link family")
        .iter()
        .find(|row| row["t"].as_str() == Some("hello"))
        .expect("link.hello");
    let body = row["body"].as_str().expect("the hello body");
    assert!(body.contains("home"), "link.hello names home: {body}");

    for home in ["/home/user", "C:\\Users\\user"] {
        let sample = hello(home);
        let msg = Msg::new("link", "hello", &sample).expect("hello encodes");
        assert_eq!(msg.body()["home"], json!(home));
        assert_eq!(msg.parse::<Hello>().expect("hello parses back"), sample);
    }
    let mut without = Msg::new("link", "hello", hello("/home/user")).expect("hello encodes").body().clone();
    without.remove("home");
    let refused = Msg::new("link", "hello", Value::Object(without))
        .expect("any object is a body")
        .parse::<Hello>();
    assert!(refused.is_err(), "a hello without home is refused");
}
