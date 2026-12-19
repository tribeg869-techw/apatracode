//! Stdio JSON-RPC transport for MCP servers.

use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use crate::McpError;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub struct StdioTransport {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl StdioTransport {
    pub fn spawn(
        command: &[String],
        environment: &HashMap<String, String>,
    ) -> Result<Self, McpError> {
        let Some((program, args)) = command.split_first() else {
            return Err(McpError::Spawn("empty command".into()));
        };
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for (key, value) in std::env::vars() {
            if !apatracode_tools::file_util::is_sensitive_env_name(&key) {
                cmd.env(key, value);
            }
        }
        // Explicit server environment wins over inherited variables.
        cmd.envs(environment);
        let mut child = cmd
            .spawn()
            .map_err(|error| McpError::Spawn(error.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::Spawn("missing stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::Spawn("missing stdout".into()))?;
        Ok(Self {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        })
    }

    async fn write_message(&mut self, message: &Value) -> Result<(), McpError> {
        let mut line = serde_json::to_string(message)
            .map_err(|error| McpError::Protocol(error.to_string()))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|error| McpError::Io(error.to_string()))?;
        self.stdin
            .flush()
            .await
            .map_err(|error| McpError::Io(error.to_string()))
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write_message(&message).await?;
        loop {
            let mut line = String::new();
            let read = timeout(REQUEST_TIMEOUT, self.stdout.read_line(&mut line))
                .await
                .map_err(|_| McpError::Transport("request timed out".into()))?
                .map_err(|error| McpError::Io(error.to_string()))?;
            if read == 0 {
                let detail = match self._child.try_wait() {
                    Ok(Some(status)) => format!("server closed stdout ({status})"),
                    _ => "server closed stdout".to_string(),
                };
                return Err(McpError::Transport(detail));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                let message = error["message"].as_str().unwrap_or("request failed");
                return Err(McpError::Protocol(message.to_string()));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.write_message(&message).await
    }
}
