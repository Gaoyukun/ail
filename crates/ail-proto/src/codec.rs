use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::error::{
    CAPABILITY_NOT_NEGOTIATED, PROTO_DECODE_ERROR, PROTO_FRAME_TOO_LARGE,
    PROTO_HANDSHAKE_REQUIRED, PROTO_UNKNOWN_MESSAGE, PROTO_UNMATCHED_RESPONSE,
    PROTO_VERSION_UNSUPPORTED, ProtoError,
};
use crate::msg::{EFFECT_ID, Msg, check_link_body};
use crate::registry::{self, FRAME_MAX_BYTES, Kind, MsgType, PROTOCOL_VERSION, Side};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    Request { id: u64, msg: Msg },
    Response { re: u64, msg: Msg },
    Oneway { id: u64, msg: Msg },
}

impl Decoded {
    pub fn msg(&self) -> &Msg {
        match self {
            Self::Request { msg, .. } | Self::Response { msg, .. } | Self::Oneway { msg, .. } => {
                msg
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Decoder {
    side: Side,
    handshake_done: bool,
    caps: BTreeSet<String>,
}

const ENVELOPE_KEYS: [&str; 6] = ["v", "id", "re", "fam", "t", "b"];

impl Decoder {
    pub fn new(side: Side) -> Decoder {
        Decoder {
            side,
            handshake_done: false,
            caps: BTreeSet::new(),
        }
    }

    pub fn side(&self) -> Side {
        self.side
    }

    pub fn finish_handshake(&mut self, caps: &[String]) {
        self.handshake_done = true;
        self.caps = caps.iter().cloned().collect();
    }

    pub fn has_cap(&self, cap: &str) -> bool {
        self.caps.contains(cap)
    }

    pub fn decode(
        &self,
        frame: &Frame,
        awaiting: &dyn Fn(u64) -> Option<&'static MsgType>,
    ) -> Result<Decoded, ProtoError> {
        let text = match frame {
            Frame::Text(text) => text,
            Frame::Binary(bytes) => {
                return Err(decode_error(format!(
                    "binary frame of {} bytes; the protocol only uses JSON text frames",
                    bytes.len()
                )));
            }
        };
        if text.len() > FRAME_MAX_BYTES {
            return Err(ProtoError::new(
                PROTO_FRAME_TOO_LARGE,
                format!(
                    "frame of {} bytes exceeds the {FRAME_MAX_BYTES} byte limit",
                    text.len()
                ),
            ));
        }
        let value: Value = serde_json::from_str(text)
            .map_err(|e| decode_error(format!("frame is not JSON: {e}")))?;
        let Value::Object(envelope) = value else {
            return Err(decode_error("the envelope is not a JSON object"));
        };
        if let Some(extra) = envelope
            .keys()
            .find(|key| !ENVELOPE_KEYS.contains(&key.as_str()))
        {
            return Err(decode_error(format!("unknown envelope key {extra:?}")));
        }
        let v = field(&envelope, "v")?
            .as_u64()
            .ok_or_else(|| decode_error("envelope v is not an unsigned integer"))?;
        let fam = text_field(&envelope, "fam")?;
        let t = text_field(&envelope, "t")?;
        let id = field(&envelope, "id")?
            .as_u64()
            .ok_or_else(|| decode_error("envelope id is not an unsigned integer").at(fam, t))?;
        let request_id = Some(id);
        if v != PROTOCOL_VERSION {
            return Err(ProtoError::new(
                PROTO_VERSION_UNSUPPORTED,
                format!("envelope v is {v}; this build speaks {PROTOCOL_VERSION}"),
            )
            .at(fam, t)
            .for_request(request_id));
        }
        let re = match field(&envelope, "re")? {
            Value::Null => None,
            other => Some(other.as_u64().ok_or_else(|| {
                decode_error("envelope re is neither null nor an unsigned integer").at(fam, t)
            })?),
        };
        let body = match field(&envelope, "b")? {
            Value::Object(body) => body.clone(),
            other => {
                return Err(
                    decode_error(format!("envelope b must be an object, not {other}"))
                        .at(fam, t)
                        .for_request(request_id),
                );
            }
        };
        let ty = registry::lookup(fam, t).ok_or_else(|| {
            ProtoError::new(PROTO_UNKNOWN_MESSAGE, "unknown family or type")
                .at(fam, t)
                .for_request(request_id)
        })?;
        let peer = self.side.peer();
        if !ty.sent_by(peer) {
            return Err(ProtoError::new(
                PROTO_UNKNOWN_MESSAGE,
                format!("this type is not sent by the {}", peer.name()),
            )
            .at(fam, t)
            .for_request(request_id));
        }
        let request_id = match ty.kind {
            Kind::Request => request_id,
            Kind::Response | Kind::Oneway => None,
        };
        match (ty.kind, re) {
            (Kind::Response, None) => {
                return Err(decode_error("a response must carry re").at(fam, t));
            }
            (Kind::Request | Kind::Oneway, Some(_)) => {
                return Err(decode_error("only responses carry re")
                    .at(fam, t)
                    .for_request(request_id));
            }
            _ => {}
        }
        if !self.handshake_done && !self.allowed_before_handshake(ty) {
            return Err(ProtoError::new(
                PROTO_HANDSHAKE_REQUIRED,
                "the handshake has not completed",
            )
            .at(fam, t)
            .for_request(request_id));
        }
        let fam = registry::family(fam).expect("a registered type has a registered family");
        let msg = Msg::from_parts(fam, ty, body);
        if let (Kind::Response, Some(re)) = (ty.kind, re) {
            let Some(request) = awaiting(re) else {
                return Err(ProtoError::new(
                    PROTO_UNMATCHED_RESPONSE,
                    format!("no request {re} is waiting for a response"),
                )
                .at(fam, ty.t));
            };
            if !answers(request, fam, ty) {
                return Err(decode_error(format!(
                    "{}.{} does not answer request {re} ({}.{})",
                    fam, ty.t, request.fam, request.t
                ))
                .at(fam, ty.t));
            }
            check_link_body(&msg)?;
            return Ok(Decoded::Response { re, msg });
        }
        if let Some(cap) = ty.cap
            && !self.caps.contains(cap)
        {
            return Err(ProtoError::new(
                CAPABILITY_NOT_NEGOTIATED,
                format!("capability {cap} was not negotiated for this link"),
            )
            .at(fam, ty.t)
            .for_request(request_id));
        }
        if ty.effect && !matches!(msg.effect_id(), Some(effect_id) if !effect_id.is_empty()) {
            return Err(decode_error(format!("b.{EFFECT_ID} must be a non-empty string"))
                .at(fam, ty.t)
                .for_request(request_id));
        }
        check_link_body(&msg).map_err(|e| e.for_request(request_id))?;
        Ok(match ty.kind {
            Kind::Request => Decoded::Request { id, msg },
            Kind::Oneway | Kind::Response => Decoded::Oneway { id, msg },
        })
    }

    fn allowed_before_handshake(&self, ty: &MsgType) -> bool {
        if ty.fam == "link" && ty.t == "bye" {
            return true;
        }
        match self.side {
            Side::Desk => ty.fam == "link" && ty.t == "hello",
            Side::Daemon => ty.kind == Kind::Response,
        }
    }
}

fn answers(request: &MsgType, fam: &str, response: &MsgType) -> bool {
    if request.fam != fam {
        return false;
    }
    match response.t {
        "err" => true,
        t => request.reply == Some(t),
    }
}

fn decode_error(message: impl Into<String>) -> ProtoError {
    ProtoError::new(PROTO_DECODE_ERROR, message)
}

fn field<'a>(envelope: &'a Map<String, Value>, key: &str) -> Result<&'a Value, ProtoError> {
    envelope
        .get(key)
        .ok_or_else(|| decode_error(format!("envelope lacks {key}")))
}

fn text_field<'a>(envelope: &'a Map<String, Value>, key: &str) -> Result<&'a str, ProtoError> {
    field(envelope, key)?
        .as_str()
        .ok_or_else(|| decode_error(format!("envelope {key} is not a string")))
}

#[derive(Serialize)]
struct Envelope<'a> {
    v: u64,
    id: u64,
    re: Option<u64>,
    fam: &'a str,
    t: &'a str,
    b: &'a Map<String, Value>,
}

pub fn encode(id: u64, re: Option<u64>, msg: &Msg) -> Result<Frame, ProtoError> {
    let text = serde_json::to_string(&Envelope {
        v: PROTOCOL_VERSION,
        id,
        re,
        fam: msg.fam(),
        t: msg.t(),
        b: msg.body(),
    })
    .map_err(|e| decode_error(format!("encode the envelope: {e}")).at(msg.fam(), msg.t()))?;
    if text.len() > FRAME_MAX_BYTES {
        return Err(ProtoError::new(
            PROTO_FRAME_TOO_LARGE,
            format!(
                "outgoing frame of {} bytes exceeds the {FRAME_MAX_BYTES} byte limit",
                text.len()
            ),
        )
        .at(msg.fam(), msg.t()));
    }
    Ok(Frame::Text(text))
}
