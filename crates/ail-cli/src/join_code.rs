use std::process::ExitCode;

use ail_proto::{ErrBody, post_json};
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::net::TcpStream;

use crate::runner;

const JOIN_CODES_PATH: &str = "/api/join-codes";

#[derive(Deserialize)]
struct Issued {
    code: String,
    expires_at: i64,
}

pub(crate) fn run(control: String) -> ExitCode {
    runner::run(|_, runtime| {
        let issued = runtime.block_on(issue(&control))?;
        let expires = OffsetDateTime::from_unix_timestamp_nanos(i128::from(issued.expires_at) * 1_000_000)
            .map_err(|e| format!("IO: the desk returned expires_at {}: {e}", issued.expires_at))?
            .format(&Rfc3339)
            .map_err(|e| format!("IO: format expires_at {}: {e}", issued.expires_at))?;
        println!("code: {}", issued.code);
        println!("expires: {expires}");
        Ok(())
    })
}

async fn issue(control: &str) -> Result<Issued, String> {
    let tcp = TcpStream::connect(control)
        .await
        .map_err(|e| format!("IO: connect to the control plane {control}: {e}"))?;
    let response = post_json(tcp, control, JOIN_CODES_PATH, &serde_json::json!({}))
        .await
        .map_err(|e| format!("IO: {e}"))?;
    if response.status != 200 {
        let err: ErrBody = serde_json::from_value(response.body.clone()).map_err(|e| {
            format!(
                "IO: POST {JOIN_CODES_PATH} answered HTTP {} with an unexpected body ({e}): {}",
                response.status, response.body
            )
        })?;
        return Err(format!("{}: {}", err.code, err.message));
    }
    serde_json::from_value(response.body)
        .map_err(|e| format!("IO: POST {JOIN_CODES_PATH} answered with an unexpected body: {e}"))
}
