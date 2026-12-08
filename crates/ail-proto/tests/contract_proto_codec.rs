use std::collections::HashMap;

use ail_proto::{
    Decoder, FRAME_MAX_BYTES, Frame, HarnessInfo, Hello, MsgType, Side, Welcome, lookup,
    offered_range,
};
use ail_testkit::contract_yaml;
use serde_json::{Map, Value, json};
use serde_yaml::Value as Yaml;

fn valid_body(fam: &str, t: &str) -> Value {
    let ty = lookup(fam, t).unwrap_or_else(|| panic!("{fam}.{t} is registered"));
    match (fam, t) {
        ("link", "hello") => serde_json::to_value(Hello {
            proto: offered_range(),
            binary: "0.1.0-rc".to_string(),
            client_name: "c1".to_string(),
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            capabilities: vec!["git".to_string()],
            harnesses: vec![HarnessInfo {
                name: "script-engine".to_string(),
                version: "0.1.0-rc".to_string(),
            }],
            switch_id: None,
            home: "/home/c1".to_string(),
        })
        .expect("encode hello"),
        ("link", "welcome") => serde_json::to_value(Welcome {
            proto: 1,
            capabilities: vec!["git".to_string()],
            capacity: Map::new(),
            config: Map::new(),
        })
        .expect("encode welcome"),
        ("link", "bye") => json!({"reason": "done"}),
        _ if ty.effect => json!({"effect_id": "e_contract"}),
        _ => json!({}),
    }
}

fn quoted(frame: &str, key: &str) -> String {
    let marker = format!("\"{key}\":\"");
    let start = frame
        .find(&marker)
        .unwrap_or_else(|| panic!("frame {frame} has no {key}"))
        + marker.len();
    let end = start + frame[start..].find('"').expect("closing quote");
    frame[start..end].to_string()
}

fn bye_frame(size: usize) -> String {
    let empty = r#"{"v":1,"id":1,"re":null,"fam":"link","t":"bye","b":{"reason":""}}"#;
    let pad = size
        .checked_sub(empty.len())
        .expect("frame size covers the envelope");
    format!(
        r#"{{"v":1,"id":1,"re":null,"fam":"link","t":"bye","b":{{"reason":"{}"}}}}"#,
        "x".repeat(pad)
    )
}

fn frame_of(id: &str, case: &Yaml) -> Frame {
    if let Some(hex) = case.get("frame_binary_hex") {
        let hex = hex.as_str().expect("hex text");
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex byte"))
            .collect();
        return Frame::Binary(bytes);
    }
    if let Some(size) = case.get("frame_size_bytes") {
        let size = usize::try_from(size.as_u64().expect("frame size")).expect("frame size fits");
        let text = bye_frame(size);
        assert_eq!(text.len(), size, "{id}: built frame size");
        return Frame::Text(text);
    }
    let raw = case["frame"].as_str().expect("frame text");
    if !raw.contains("<valid-body>") {
        return Frame::Text(raw.to_string());
    }
    let body = valid_body(&quoted(raw, "fam"), &quoted(raw, "t"));
    Frame::Text(raw.replace("<valid-body>", &body.to_string()))
}

fn decoder_of(case: &Yaml) -> Decoder {
    let side = match case["side"].as_str().expect("side") {
        "desk" => Side::Desk,
        "daemon" => Side::Daemon,
        other => panic!("unknown side {other}"),
    };
    let mut decoder = Decoder::new(side);
    let handshake_done = case
        .get("handshake_done")
        .map(|done| done.as_bool().expect("handshake_done flag"))
        .unwrap_or(true);
    let caps: Vec<String> = match case.get("caps") {
        Some(caps) => caps
            .as_sequence()
            .expect("caps list")
            .iter()
            .map(|cap| cap.as_str().expect("cap name").to_string())
            .collect(),
        None => vec!["git".to_string(), "pty".to_string()],
    };
    if handshake_done {
        decoder.finish_handshake(&caps);
    }
    decoder
}

fn awaiting_of(case: &Yaml) -> HashMap<u64, &'static MsgType> {
    let mut awaiting = HashMap::new();
    if let Some(map) = case.get("awaiting") {
        for (id, pair) in map.as_mapping().expect("awaiting map") {
            let id: u64 = id
                .as_str()
                .expect("awaiting id")
                .parse()
                .expect("numeric id");
            let pair = pair.as_sequence().expect("[fam, t]");
            let ty = lookup(
                pair[0].as_str().expect("fam"),
                pair[1].as_str().expect("t"),
            )
            .expect("awaited type is registered");
            awaiting.insert(id, ty);
        }
    }
    awaiting
}

#[test]
fn contract_proto_codec_cases() {
    let doc = contract_yaml("proto/codec.yaml");
    let cases = doc["cases"].as_sequence().expect("cases list");
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let decoder = decoder_of(case);
        let awaiting = awaiting_of(case);
        let frame = frame_of(id, case);
        let decoded = decoder.decode(&frame, &|re| awaiting.get(&re).copied());
        let expect = &case["expect"];
        let outcome = match (expect.get("ok"), expect.get("err"), decoded) {
            (Some(pair), None, Ok(decoded)) => {
                let pair = pair.as_sequence().expect("[fam, t]");
                let want = (
                    pair[0].as_str().expect("fam"),
                    pair[1].as_str().expect("t"),
                );
                let got = (decoded.msg().fam(), decoded.msg().t());
                (got == want).then_some(()).ok_or(format!("decoded {got:?}, want {want:?}"))
            }
            (None, Some(code), Err(err)) => {
                let code = code.as_str().expect("code");
                let close = expect["close"].as_bool().expect("close flag");
                if err.code != code {
                    Err(format!("error {err}, want {code}"))
                } else if err.closes() != close {
                    Err(format!("error {err} closes = {}, want {close}", err.closes()))
                } else {
                    Ok(())
                }
            }
            (_, _, Ok(decoded)) => Err(format!(
                "decoded {}.{} although an error was expected",
                decoded.msg().fam(),
                decoded.msg().t()
            )),
            (_, _, Err(err)) => Err(format!("failed with {err} although ok was expected")),
        };
        if let Err(why) = outcome {
            failures.push(format!("{id}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn contract_proto_codec_frame_limit_is_16_mib() {
    let doc = contract_yaml("proto/families.yaml");
    let limit = doc["envelope"]["frame_max_bytes"]
        .as_u64()
        .expect("frame_max_bytes");
    assert_eq!(FRAME_MAX_BYTES as u64, limit);
}
