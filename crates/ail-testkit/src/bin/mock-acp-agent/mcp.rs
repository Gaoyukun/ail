use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

use crate::Fallible;

pub struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    requests: u64,
}

fn texts(value: &Value, what: &str) -> Fallible<Vec<String>> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_str().map(str::to_string).ok_or_else(|| format!("{what} has a non-text item {item}").into()))
            .collect(),
        other => Err(format!("{what} is not a list: {other}").into()),
    }
}

impl McpClient {
    pub fn start(servers: &Value) -> Fallible<McpClient> {
        let server = servers
            .as_array()
            .and_then(|servers| servers.iter().find(|server| server["name"] == "ail"))
            .ok_or_else(|| format!("session/new carried no MCP server named ail: {servers}"))?;
        let program = server["command"]
            .as_str()
            .ok_or_else(|| format!("the ail MCP server has no command: {server}"))?;
        let mut command = Command::new(program);
        command.args(texts(&server["args"], "the ail MCP server args")?);
        for pair in server["env"].as_array().ok_or_else(|| format!("the ail MCP server env is not a list: {server}"))? {
            let name = pair["name"].as_str().ok_or_else(|| format!("an env entry has no name: {pair}"))?;
            let value = pair["value"].as_str().ok_or_else(|| format!("env {name} has no value"))?;
            command.env(name, value);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("spawn the ail MCP server {program}: {e}"))?;
        let stdin = child.stdin.take().ok_or("the MCP server has no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("the MCP server has no stdout")?);
        let mut client = McpClient {
            child,
            stdin,
            stdout,
            requests: 0,
        };
        let initialized = client.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "mock-acp-agent", "version": "1.0.0"},
            }),
        )?;
        if initialized.get("result").is_none() {
            return Err(format!("the ail MCP server refused initialize: {initialized}").into());
        }
        client.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        Ok(client)
    }

    fn write(&mut self, message: &Value) -> Fallible<()> {
        writeln!(self.stdin, "{message}")?;
        self.stdin.flush()?;
        Ok(())
    }

    pub fn request(&mut self, method: &str, params: Value) -> Fallible<Value> {
        self.requests += 1;
        let id = self.requests;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let mut line = String::new();
            if self.stdout.read_line(&mut line)? == 0 {
                return Err(format!("the ail MCP server closed its stdout before answering {method} #{id}").into());
            }
            let answer: Value = serde_json::from_str(&line)
                .map_err(|e| format!("the ail MCP server wrote a line that is not JSON ({e}): {line}"))?;
            if answer.get("id") == Some(&json!(id)) {
                return Ok(answer);
            }
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if let Err(e) = self.child.kill() {
            eprintln!("mock agent could not stop the ail MCP server: {e}");
        }
        if let Err(e) = self.child.wait() {
            eprintln!("mock agent could not reap the ail MCP server: {e}");
        }
    }
}
