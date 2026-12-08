use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{ErrBody, PROTO_DECODE_ERROR, PROTO_UNKNOWN_MESSAGE, ProtoError};
use crate::fam::link::{Bye, Hello, Welcome};
use crate::registry::{self, MsgType};

#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    fam: &'static str,
    ty: &'static MsgType,
    body: Map<String, Value>,
}

impl Msg {
    pub fn new(fam: &str, t: &str, body: impl Serialize) -> Result<Msg, ProtoError> {
        let ty = registry::lookup(fam, t).ok_or_else(|| {
            ProtoError::new(PROTO_UNKNOWN_MESSAGE, "the type is not registered").at(fam, t)
        })?;
        let fam = registry::family(fam).expect("a registered type has a registered family");
        let body = match serde_json::to_value(body) {
            Ok(Value::Object(map)) => map,
            Ok(other) => {
                return Err(ProtoError::new(
                    PROTO_DECODE_ERROR,
                    format!("the body must be a JSON object, not {other}"),
                )
                .at(fam, t));
            }
            Err(e) => {
                return Err(ProtoError::new(
                    PROTO_DECODE_ERROR,
                    format!("encode the body: {e}"),
                )
                .at(fam, t));
            }
        };
        Ok(Msg { fam, ty, body })
    }

    pub(crate) fn from_parts(
        fam: &'static str,
        ty: &'static MsgType,
        body: Map<String, Value>,
    ) -> Msg {
        Msg { fam, ty, body }
    }

    pub fn ok(fam: &str) -> Result<Msg, ProtoError> {
        Msg::new(fam, "ok", Empty {})
    }

    pub fn err(fam: &str, body: ErrBody) -> Result<Msg, ProtoError> {
        Msg::new(fam, "err", body)
    }

    pub fn fam(&self) -> &'static str {
        self.fam
    }

    pub fn t(&self) -> &'static str {
        self.ty.t
    }

    pub fn ty(&self) -> &'static MsgType {
        self.ty
    }

    pub fn body(&self) -> &Map<String, Value> {
        &self.body
    }

    pub fn parse<T: DeserializeOwned>(&self) -> Result<T, ProtoError> {
        serde_json::from_value(Value::Object(self.body.clone())).map_err(|e| {
            ProtoError::new(PROTO_DECODE_ERROR, format!("body does not match: {e}"))
                .at(self.fam, self.ty.t)
        })
    }

    pub fn effect_id(&self) -> Option<&str> {
        self.body.get(EFFECT_ID).and_then(Value::as_str)
    }

    pub fn set_effect_id(&mut self, effect_id: &str) {
        self.body
            .insert(EFFECT_ID.to_string(), Value::String(effect_id.to_string()));
    }
}

pub const EFFECT_ID: &str = "effect_id";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

pub(crate) fn check_link_body(msg: &Msg) -> Result<(), ProtoError> {
    match (msg.fam, msg.ty.t) {
        (_, "err") => msg.parse::<ErrBody>().map(drop),
        (_, "ok") => Ok(()),
        ("link", "hello") => msg.parse::<Hello>().map(drop),
        ("link", "welcome") => msg.parse::<Welcome>().map(drop),
        ("link", "bye") => msg.parse::<Bye>().map(drop),
        ("link", "ping" | "pong" | "leave") => msg.parse::<Empty>().map(drop),
        _ => Ok(()),
    }
}
