use std::fmt::Debug;

use ail_proto::fam::tool::{
    Acquire, Chunk, CopyRead, CopyWrite, Exec, Grant, JobEnded, JobKill, JobOutput, JobStarted,
    JobState, Release, ResourceRule,
};
use ail_proto::{Decoded, Decoder, Dir, Kind, Msg, MsgType, Side, encode, lookup, types};
use ail_testkit::contract_yaml;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

const AWAITED: u64 = 5;

fn request_answered_by(t: &str) -> &'static MsgType {
    types()
        .find(|ty| ty.fam == "tool" && ty.reply == Some(t))
        .unwrap_or_else(|| panic!("no tool request is answered by {t}"))
}

fn round_trip<T>(t: &str, samples: Vec<T>)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let ty = lookup("tool", t).unwrap_or_else(|| panic!("tool.{t} is registered"));
    let side = match ty.dir {
        Dir::DaemonToDesk => Side::Desk,
        Dir::DeskToDaemon => Side::Daemon,
        Dir::Both => panic!("tool.{t}: an rc type has one direction"),
    };
    let mut decoder = Decoder::new(side);
    decoder.finish_handshake(&[]);
    let (re, awaited) = match ty.kind {
        Kind::Response => (Some(AWAITED), Some(request_answered_by(t))),
        Kind::Request | Kind::Oneway => (None, None),
    };
    for sample in samples {
        let msg = Msg::new("tool", t, &sample).unwrap_or_else(|e| panic!("tool.{t} encodes {sample:?}: {e}"));
        let frame = encode(9, re, &msg).unwrap_or_else(|e| panic!("tool.{t} frames: {e}"));
        let decoded = decoder
            .decode(&frame, &|id| awaited.filter(|_| id == AWAITED))
            .unwrap_or_else(|e| panic!("tool.{t} decodes {frame:?}: {e}"));
        let kind = match &decoded {
            Decoded::Request { .. } => Kind::Request,
            Decoded::Response { .. } => Kind::Response,
            Decoded::Oneway { .. } => Kind::Oneway,
        };
        assert_eq!(kind, ty.kind, "tool.{t} decodes as its kind");
        assert_eq!((decoded.msg().fam(), decoded.msg().t()), ("tool", t));
        let parsed: T = decoded
            .msg()
            .parse()
            .unwrap_or_else(|e| panic!("tool.{t} parses back: {e}"));
        assert_eq!(parsed, sample, "tool.{t} round trip");
        let mut extra: Map<String, Value> = decoded.msg().body().clone();
        extra.insert("unexpected".to_string(), json!(1));
        let refused = Msg::new("tool", t, Value::Object(extra))
            .expect("any object is a body")
            .parse::<T>();
        assert!(refused.is_err(), "tool.{t} refuses an unknown field");
    }
}

fn args() -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("path".to_string(), json!("src/中文.txt"));
    args
}

fn round_trip_samples(t: &str) {
    match t {
        "exec" => round_trip(
            t,
            vec![
                Exec {
                    effect_id: "fx_exec_1".to_string(),
                    session_id: Some("s1".to_string()),
                    tool: "view".to_string(),
                    args: args(),
                    cwd: "/home/user/work".to_string(),
                    permissions: vec!["workspace_read".to_string()],
                    resources: vec![ResourceRule {
                        key: "plugin:tools:rust-test".to_string(),
                        matches: vec!["cargo\\s+test".to_string()],
                        capacity: 1,
                    }],
                },
                Exec {
                    effect_id: "fx_exec_2".to_string(),
                    session_id: None,
                    tool: "view".to_string(),
                    args: args(),
                    cwd: "C:/Users/user".to_string(),
                    permissions: Vec::new(),
                    resources: Vec::new(),
                },
            ],
        ),
        "acquire" => round_trip(
            t,
            vec![Acquire {
                session_id: "s1".to_string(),
                resource: "tools:gpu".to_string(),
                request_id: "rq1".to_string(),
            }],
        ),
        "grant" => round_trip(t, vec![Grant { request_id: "rq1".to_string() }]),
        "release" => round_trip(
            t,
            vec![Release {
                session_id: "s1".to_string(),
                resource: "tools:gpu".to_string(),
                request_id: "rq1".to_string(),
            }],
        ),
        "job_started" => round_trip(
            t,
            vec![
                JobStarted {
                    job_id: "j1".to_string(),
                    session_id: "s1".to_string(),
                    call_id: "c1".to_string(),
                    command: "cargo test".to_string(),
                    resource: Some("tools:gpu".to_string()),
                    state: JobState::Queued,
                    age_ms: 0,
                },
                JobStarted {
                    job_id: "j2".to_string(),
                    session_id: "s1".to_string(),
                    call_id: "c2".to_string(),
                    command: "sleep 60".to_string(),
                    resource: None,
                    state: JobState::Running,
                    age_ms: 1500,
                },
            ],
        ),
        "job_output" => round_trip(
            t,
            vec![JobOutput {
                job_id: "j1".to_string(),
                session_id: "s1".to_string(),
                offset: 4096,
                data: "aGVsbG8K".to_string(),
            }],
        ),
        "job_ended" => round_trip(
            t,
            vec![
                JobEnded {
                    job_id: "j1".to_string(),
                    session_id: "s1".to_string(),
                    state: JobState::Exited,
                    exit_code: Some(-1073741510),
                    age_ms: 61000,
                    notify: true,
                },
                JobEnded {
                    job_id: "j2".to_string(),
                    session_id: "s1".to_string(),
                    state: JobState::Killed,
                    exit_code: None,
                    age_ms: 2000,
                    notify: false,
                },
                JobEnded {
                    job_id: "j3".to_string(),
                    session_id: "s1".to_string(),
                    state: JobState::Lost,
                    exit_code: None,
                    age_ms: 0,
                    notify: true,
                },
            ],
        ),
        "job_kill" => round_trip(
            t,
            vec![JobKill {
                effect_id: "fx_kill_j1".to_string(),
                job_id: "j1".to_string(),
                session_id: "s1".to_string(),
            }],
        ),
        "copy_read" => round_trip(
            t,
            vec![CopyRead {
                transfer_id: "t1".to_string(),
                path: "/home/user/a.bin".to_string(),
                offset: 1048576,
            }],
        ),
        "chunk" => round_trip(
            t,
            vec![
                Chunk {
                    transfer_id: "t1".to_string(),
                    offset: 0,
                    data: "AAEC".to_string(),
                    eof: false,
                    sha256: None,
                },
                Chunk {
                    transfer_id: "t1".to_string(),
                    offset: 3,
                    data: String::new(),
                    eof: true,
                    sha256: Some("ae4b3280e56e2faf83f414a6e3dabe9d5fbe18976544c05fed121accb85b53fc".to_string()),
                },
            ],
        ),
        "copy_write" => round_trip(
            t,
            vec![
                CopyWrite {
                    transfer_id: "t1".to_string(),
                    path: "D:/work/a.bin".to_string(),
                    offset: 0,
                    data: "AAEC".to_string(),
                    eof: false,
                    sha256: None,
                },
                CopyWrite {
                    transfer_id: "t1".to_string(),
                    path: "D:/work/a.bin".to_string(),
                    offset: 3,
                    data: String::new(),
                    eof: true,
                    sha256: Some("ae4b3280e56e2faf83f414a6e3dabe9d5fbe18976544c05fed121accb85b53fc".to_string()),
                },
            ],
        ),
        other => panic!("tool.{other} is an rc type of families.yaml without a payload sample in this test"),
    }
}

#[test]
fn contract_proto_tool_rc_payloads_round_trip() {
    let doc = contract_yaml("proto/families.yaml");
    let entries = doc["families"]["tool"].as_sequence().expect("the tool family");
    let rc: Vec<&str> = entries
        .iter()
        .filter(|entry| entry["stage"].as_str() == Some("rc"))
        .map(|entry| entry["t"].as_str().expect("type name"))
        .collect();
    assert!(!rc.is_empty(), "the tool family has rc types");
    for t in rc {
        round_trip_samples(t);
    }
}
