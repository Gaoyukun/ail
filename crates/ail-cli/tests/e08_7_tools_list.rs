mod support;

use std::collections::BTreeSet;
use std::sync::Arc;

use ail_daemon::{LinkDesk, McpEndpoint, SessionTokens};
use ail_testkit::{contract_yaml, temp_dir};
use ail_tools::tool_specs;
use serde_yaml::Value;
use tokio::runtime::Runtime;

use support::mcp::{Shim, machine, tool_ctx, tool_host};

const INSTANCE: &str = "dev-e08-7-tools-list";

fn texts(value: &Value) -> Vec<String> {
    value
        .as_sequence()
        .expect("a list")
        .iter()
        .map(|item| item.as_str().expect("a name").to_string())
        .collect()
}

#[test]
fn e08_7_tools_list_per_permission_matrix_column() {
    let matrix = contract_yaml("engine/permission-matrix.yaml");
    let tools_doc = contract_yaml("mcp/tools.yaml");
    let only_multi: BTreeSet<String> = tools_doc["tools"]
        .as_sequence()
        .expect("tools list")
        .iter()
        .filter(|tool| tool.get("only_multi_host").and_then(Value::as_bool) == Some(true))
        .map(|tool| tool["name"].as_str().expect("tool name").to_string())
        .collect();
    let implemented: BTreeSet<String> = tool_specs().into_iter().map(|spec| spec.name.to_string()).collect();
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
    let rows = matrix["matrix"].as_mapping().expect("matrix mapping");
    for (index, column) in texts(&matrix["columns"]).into_iter().enumerate() {
        let allowed: Vec<String> = rows
            .iter()
            .filter(|(_, cells)| cells[index].as_str() == Some("allow"))
            .map(|(permission, _)| permission.as_str().expect("permission").to_string())
            .collect();
        let want: BTreeSet<String> = allowed
            .iter()
            .flat_map(|permission| texts(&matrix["tools_by_permission"][permission.as_str()]))
            .chain(["inspect".to_string()])
            .filter(|tool| implemented.contains(tool) && !only_multi.contains(tool))
            .collect();
        let ctx = tool_ctx(&format!("s-{column}"), machine("m1", root.path()), Vec::new(), &allowed);
        let token = tokens.issue(ctx).expect("issue a token");
        let mut shim = Shim::start(endpoint.addr(), &token);
        let got: BTreeSet<String> = shim
            .tools()
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name").to_string())
            .collect();
        assert_eq!(got, want, "column {column} with {allowed:?}");
    }
    runtime.block_on(endpoint.shutdown());
}
