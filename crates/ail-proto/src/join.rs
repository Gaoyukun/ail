use serde::{Deserialize, Serialize};

use crate::tls::sha256_hex;

pub const JOIN_CODE_INVALID: &str = "JOIN_CODE_INVALID";
pub const PAIR_PATH: &str = "/pair";
const FINGERPRINT_HEX: usize = 64;
const SECRET_HEX: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinCode {
    pub fingerprint: String,
    pub secret: String,
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl JoinCode {
    pub fn new(fingerprint: &str, secret: &str) -> JoinCode {
        assert!(is_hex(fingerprint, FINGERPRINT_HEX), "fingerprint is 64 lowercase hex digits");
        assert!(is_hex(secret, SECRET_HEX), "secret is 32 lowercase hex digits");
        JoinCode {
            fingerprint: fingerprint.to_string(),
            secret: secret.to_string(),
        }
    }

    pub fn parse(text: &str) -> Option<JoinCode> {
        let (fingerprint, secret) = text.trim().split_once('.')?;
        (is_hex(fingerprint, FINGERPRINT_HEX) && is_hex(secret, SECRET_HEX)).then(|| JoinCode {
            fingerprint: fingerprint.to_string(),
            secret: secret.to_string(),
        })
    }

    pub fn render(&self) -> String {
        format!("{}.{}", self.fingerprint, self.secret)
    }

    pub fn hash(&self) -> String {
        sha256_hex(self.render().as_bytes())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairRequest {
    pub code: String,
    pub name: String,
    pub public_key: String,
    pub os: String,
    pub arch: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairResponse {
    pub client_name: String,
    pub cert_pem: String,
    pub ca_pem: String,
}

pub fn valid_client_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
