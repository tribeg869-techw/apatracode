//! `lsp`: ask configured language servers for diagnostics, hover, definition or references.

use std::path::Path;
use std::time::Duration;

use apatracode_config::LspConfig;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::process::{ChildStdin, ChildStdout, Command};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const INIT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DIAGNOSTICS_WAIT: Duration = Duration::from_millis(2000);

pub struct LspTool {
    config: LspConfig,
}

impl LspTool {
    pub fn new(config: LspConfig) -> Self {
        Self { config }
    }
}

fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let prefixed = if raw.starts_with('/') {
        raw
    } else {
        format!("/{raw}")
    };
    let mut encoded = String::from("file://");
    for byte in prefixed.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~' | '/' | ':') {
            encoded.push(ch);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn select_server<'a>(
    config: &'a LspConfig,
    path: &Path,
    requested: Option<&str>,
) -> Result<&'a apatracode_config::LspServerConfig, String> {
    if let Some(name) = requested {
        return config
            .servers
            .iter()
            .find(|server| server.name == name)
            .ok_or_else(|| format!("unknown LSP server `{name}`"));
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    config
        .servers
        .iter()
        .find(|server| {
            server.extensions.iter().any(|item| {
                item.trim_start_matches('.')
                    .eq_ignore_ascii_case(&extension)
            })
        })
        .ok_or_else(|| {
            if extension.is_empty() {
                "no LSP server configured for files without an extension".to_string()
            } else {
                format!("no LSP server configured for .{extension} files")
            }
        })
}

async fn send_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Value,
) -> Result<(), String> {
    let body = serde_json::to_vec(message).map_err(|error| error.to_string())?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer
        .write_all(header.as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    writer
        .write_all(&body)
        .await
        .map_err(|error| error.to_string())?;
    writer.flush().await.map_err(|error| error.to_string())
}

const MAX_HEADER_LINES: usize = 64;
const MAX_HEADER_BYTES: usize = 8192;

async fn read_message<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Option<Value>, String> {
    let mut length: Option<usize> = None;
    let mut header_lines = 0usize;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Ok(None);
        }
        header_lines += 1;
        if header_lines > MAX_HEADER_LINES || line.len() > MAX_HEADER_BYTES {
            return Err("language server sent an oversized message header".into());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(length) = length else {
        return Err("language server sent a message without Content-Length".into());
    };
    if length > MAX_MESSAGE_BYTES {
        return Err("language server message is too large".into());
    }
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|error| error.to_string())?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|error| format!("language server sent invalid JSON: {error}"))
}

struct Exchange {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Exchange {
    async fn send(&mut self, message: &Value) -> Result<(), String> {
        send_message(&mut self.stdin, message).await
    }

    /// Reads until a response with `id` arrives, or (for diagnostics, `id = -1`)
    /// until a `publishDiagnostics` notification for `uri` arrives or time runs out.
    async fn wait(
        &mut self,
        id: i64,
        uri: Option<&str>,
        timeout: Duration,
    ) -> Result<(Option<Value>, Vec<Value>), String> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut diagnostics: Vec<Value> = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return if id < 0 {
                    Ok((None, diagnostics))
                } else {
                    Err("language server did not respond in time".into())
                };
            }
            match tokio::time::timeout(remaining, read_message(&mut self.stdout)).await {
                Err(_) => {
                    return if id < 0 {
                        Ok((None, diagnostics))
                    } else {
                        Err("language server did not respond in time".into())
                    };
                }
                Ok(Ok(None)) => {
                    return Err("language server closed the connection before replying".into());
                }
                Ok(Ok(Some(message))) => {
                    if id < 0
                        && message["method"] == "textDocument/publishDiagnostics"
                        && message["params"]["uri"].as_str() == uri
                    {
                        diagnostics = message["params"]["diagnostics"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        return Ok((None, diagnostics));
                    }
                    if message.get("method").is_some() {
                        if let Some(request_id) = message.get("id").filter(|id| !id.is_null()) {
                            let result = if message["method"] == "workspace/configuration" {
                                let count = message["params"]["items"]
                                    .as_array()
                                    .map_or(0, Vec::len);
                                Value::Array(vec![Value::Null; count])
                            } else {
                                Value::Null
                            };
                            let _ = self
                                .send(&json!({
                                    "jsonrpc": "2.0",
                                    "id": request_id,
                                    "result": result
                                }))
                                .await;
                        }
                        continue;
                    }
                    if message["id"].as_i64() == Some(id) {
                        if let Some(error) = message.get("error").filter(|error| !error.is_null()) {
                            let text = error["message"]
                                .as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| error.to_string());
                            return Err(format!("language server error: {text}"));
                        }
                        return Ok((Some(message["result"].clone()), diagnostics));
                    }
                }
                Ok(Err(error)) => return Err(error),
            }
        }
    }
}

fn format_location(value: &Value) -> Option<String> {
    let uri = value["uri"].as_str()?.trim_start_matches("file://");
    let line = value["range"]["start"]["line"].as_u64().unwrap_or(0) + 1;
    let column = value["range"]["start"]["character"].as_u64().unwrap_or(0) + 1;
    Some(format!("{uri}:{line}:{column}"))
}

fn format_hover(value: &Value) -> String {
    match &value["contents"] {
        Value::String(text) => text.clone(),
        Value::Object(object) => object["value"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| value["contents"].to_string()),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .or_else(|| item["value"].as_str().map(str::to_string))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
    .trim()
    .to_string()
}

fn format_diagnostics(items: &[Value]) -> String {
    if items.is_empty() {
        return "No diagnostics reported within 2s.".to_string();
    }
    items
        .iter()
        .map(|item| {
            let line = item["range"]["start"]["line"].as_u64().unwrap_or(0) + 1;
            let column = item["range"]["start"]["character"].as_u64().unwrap_or(0) + 1;
            let severity = match item["severity"].as_u64() {
                Some(1) => "error",
                Some(2) => "warning",
                Some(3) => "info",
                _ => "hint",
            };
            let message = item["message"].as_str().unwrap_or_default();
            match item["code"].as_str() {
                Some(code) => format!("{line}:{column} {severity} [{code}]: {message}"),
                None => format!("{line}:{column} {severity}: {message}"),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[async_trait::async_trait]
impl Tool for LspTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "lsp",
            description: "Ask a configured language server for diagnostics, hover, definition or references for a workspace file position (1-based line/column). Args: action, path, line?, column?, server?.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["diagnostics", "hover", "definition", "references"]
                    },
                    "path": {"type": "string"},
                    "line": {"type": "integer", "description": "1-based line"},
                    "column": {"type": "integer", "description": "1-based column"},
                    "server": {"type": "string"}
                },
                "required": ["action", "path"]
            }),
            risk: Risk::Execute,
        }
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let action = args["action"]
            .as_str()
            .ok_or_else(|| ToolError("lsp needs `action`".into()))?;
        if !matches!(
            action,
            "diagnostics" | "hover" | "definition" | "references"
        ) {
            return Err(ToolError(
                "`action` must be diagnostics, hover, definition or references".into(),
            ));
        }
        let path_text = args["path"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
            .ok_or_else(|| ToolError("lsp needs `path`".into()))?;
        let path = crate::file_util::resolve_in_workspace(cwd, path_text)?;
        let server =
            select_server(&self.config, &path, args["server"].as_str()).map_err(ToolError)?;
        let content = crate::file_util::read_utf8(&path, path_text)
            .map_err(|error| ToolError(error.to_string()))?;
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let uri = file_uri(&canonical);
        let language_id = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("plaintext")
            .to_string();

        if server.command.is_empty() {
            return Err(ToolError(format!(
                "LSP server `{}` has no command",
                server.name
            )));
        }
        let mut command = Command::new(&server.command[0]);
        command
            .args(&server.command[1..])
            .current_dir(cwd)
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        for (key, value) in std::env::vars() {
            if !crate::file_util::is_sensitive_env_name(&key) {
                command.env(key, value);
            }
        }
        let mut child = command.spawn().map_err(|error| {
            ToolError(format!(
                "cannot start LSP server `{}`: {error}",
                server.name
            ))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ToolError("LSP server stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ToolError("LSP server stdout unavailable".into()))?;
        let mut exchange = Exchange {
            stdin,
            stdout: BufReader::new(stdout),
        };
        let failure_to_text = |error: String| ToolError(format!("LSP `{}`: {error}", server.name));

        let result: Result<String, String> = async {
            exchange
                .send(&json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "processId": null,
                        "rootUri": file_uri(&std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf())),
                        "capabilities": {}
                    }
                }))
                .await?;
            exchange.wait(1, None, INIT_TIMEOUT).await?;
            exchange
                .send(&json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}))
                .await?;
            exchange
                .send(&json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/didOpen",
                    "params": {"textDocument": {
                        "uri": uri,
                        "languageId": language_id,
                        "version": 1,
                        "text": content
                    }}
                }))
                .await?;
            if action == "diagnostics" {
                let (_result, diagnostics) = exchange
                    .wait(-1, Some(&uri), DIAGNOSTICS_WAIT)
                    .await?;
                return Ok(format_diagnostics(&diagnostics));
            }
            let line = args["line"].as_u64().unwrap_or(1).max(1) - 1;
            let column = args["column"].as_u64().unwrap_or(1).max(1) - 1;
            let (method, params) = match action {
                "hover" => (
                    "textDocument/hover",
                    json!({
                        "textDocument": {"uri": uri},
                        "position": {"line": line, "character": column}
                    }),
                ),
                "definition" => (
                    "textDocument/definition",
                    json!({
                        "textDocument": {"uri": uri},
                        "position": {"line": line, "character": column}
                    }),
                ),
                _ => (
                    "textDocument/references",
                    json!({
                        "textDocument": {"uri": uri},
                        "position": {"line": line, "character": column},
                        "context": {"includeDeclaration": true}
                    }),
                ),
            };
            exchange
                .send(&json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": method,
                    "params": params
                }))
                .await?;
            let (result, _) = exchange.wait(2, None, REQUEST_TIMEOUT).await?;
            let result = result.unwrap_or(Value::Null);
            match action {
                "hover" => {
                    let text = format_hover(&result);
                    Ok(if text.is_empty() {
                        "No hover information.".to_string()
                    } else {
                        text
                    })
                }
                "definition" | "references" => {
                    let locations: Vec<String> = match &result {
                        Value::Array(items) => items
                            .iter()
                            .filter_map(|item| {
                                format_location(item).or_else(|| {
                                    format_location(&item["target"])
                                })
                            })
                            .collect(),
                        other => format_location(other).into_iter().collect(),
                    };
                    if locations.is_empty() {
                        Ok(if action == "definition" {
                            "No definition found.".to_string()
                        } else {
                            "No references found.".to_string()
                        })
                    } else {
                        Ok(locations.join("\n"))
                    }
                }
                _ => Ok(String::new()),
            }
        }
        .await;
        let _ = exchange
            .send(&json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown"}))
            .await;
        let _ = exchange
            .send(&json!({"jsonrpc": "2.0", "method": "exit"}))
            .await;
        let _ = child.kill().await;
        let text = result.map_err(failure_to_text)?;
        Ok(ToolOutput { content: text })
    }
}
