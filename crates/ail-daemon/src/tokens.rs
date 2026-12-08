use std::collections::HashMap;
use std::hint::black_box;
use std::sync::{Arc, Mutex};

use ail_proto::hex;
use ail_tools::ToolCtx;

use crate::error::DaemonError;

pub const SESSION_TOKEN_BYTES: usize = 32;

struct Grant {
    token: String,
    ctx: ToolCtx,
}

#[derive(Clone, Default)]
pub struct SessionTokens {
    grants: Arc<Mutex<HashMap<String, Grant>>>,
}

fn same(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let diff = left
        .iter()
        .zip(right)
        .fold(0u8, |acc, (l, r)| black_box(acc | (l ^ r)));
    diff == 0
}

impl SessionTokens {
    pub fn new() -> SessionTokens {
        SessionTokens::default()
    }

    pub fn issue(&self, ctx: ToolCtx) -> Result<String, DaemonError> {
        let mut bytes = [0u8; SESSION_TOKEN_BYTES];
        getrandom::fill(&mut bytes).map_err(|e| DaemonError::io("draw a session token", e))?;
        let token = hex(&bytes);
        let grant = Grant {
            token: token.clone(),
            ctx,
        };
        self.grants
            .lock()
            .expect("session token mutex poisoned")
            .insert(grant.ctx.session_id.clone(), grant);
        Ok(token)
    }

    pub fn resolve(&self, token: &str) -> Option<ToolCtx> {
        let grants = self.grants.lock().expect("session token mutex poisoned");
        let mut found = None;
        for grant in grants.values() {
            if same(grant.token.as_bytes(), token.as_bytes()) {
                found = Some(grant.ctx.clone());
            }
        }
        found
    }

    pub fn revoke(&self, session_id: &str) {
        self.grants
            .lock()
            .expect("session token mutex poisoned")
            .remove(session_id);
    }
}
