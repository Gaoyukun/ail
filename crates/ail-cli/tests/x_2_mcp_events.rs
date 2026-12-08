mod support;

use std::sync::Arc;
use std::time::Duration;

use ail_daemon::{LinkDesk, McpEndpoint, SessionTokens};
use ail_testkit::{assert_event_contract, capture, temp_dir};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use support::mcp::{Shim, machine, text, tool_ctx, tool_host};

const INSTANCE: &str = "dev-x2-mcp-events";
const WAIT: Duration = Duration::from_secs(10);

#[test]
fn x_2_mcp_unauthorized_and_authz_denied_are_logged_with_their_fields() {
    let logs = capture();
    let runtime = Runtime::new().expect("tokio runtime");
    let root = temp_dir();
    let tokens = SessionTokens::new();
    let endpoint = runtime
        .block_on(McpEndpoint::start(
            INSTANCE,
            tokens.clone(),
            tool_host(root.path(), INSTANCE),
            Arc::new(LinkDesk::new()),
        ))
        .expect("start the MCP endpoint");

    let stranger = "ab".repeat(32);
    let mut shim = Shim::start(endpoint.addr(), &stranger);
    let answer = shim.request("tools/list", json!({}));
    assert_eq!(answer["error"]["code"], json!(-32600), "{answer}");
    let unauthorized = logs.wait_for(INSTANCE, "mcp.unauthorized", WAIT);
    assert_event_contract(&unauthorized, "mcp.unauthorized");
    drop(shim);

    let token = tokens
        .issue(tool_ctx(
            "s-x2-read",
            machine("m1", root.path()),
            Vec::new(),
            &["workspace_read".to_string()],
        ))
        .expect("issue a token");
    let mut shim = Shim::start(endpoint.addr(), &token);
    let result = shim.call("write", json!({"path": "x.txt", "content": "x"}));
    assert_eq!(result["isError"], json!(true), "{result}");
    assert!(text(&result).starts_with("AUTHZ_DENIED"), "{result}");
    let denied = logs.wait_for(INSTANCE, "mcp.authz_denied", WAIT);
    assert_event_contract(&denied, "mcp.authz_denied");
    assert_eq!(denied["session_id"], json!("s-x2-read"), "{denied:?}");
    assert_eq!(denied["tool"], json!("write"), "{denied:?}");
    assert!(!root.path().join("x.txt").exists(), "a denied write still wrote");
    drop(shim);
    runtime.block_on(endpoint.shutdown());

    for record in logs.events(INSTANCE) {
        let line = Value::Object(record).to_string();
        assert!(!line.contains(&token), "a log record carries a session token: {line}");
        assert!(!line.contains(&stranger), "a log record carries a presented token: {line}");
    }
}
