//! Import MCP server definitions from Claude-style JSON or CLI text.

use std::collections::HashMap;

use apatracode_config::McpServerConfig;
use serde_json::Value;

use crate::McpError;

fn parse_transport(value: &Value) -> Option<String> {
    value["transport"]
        .as_str()
        .map(str::to_string)
        .or_else(|| match value["type"].as_str() {
            Some("sse") => Some("sse".to_string()),
            Some("http") | Some("streamable-http") => Some("http".to_string()),
            _ => None,
        })
}

fn parse_server(value: &Value) -> Result<McpServerConfig, McpError> {
    if value["url"].is_string() || value["type"].as_str() == Some("sse") {
        let url = value["url"]
            .as_str()
            .ok_or_else(|| McpError::Config("remote server needs `url`".into()))?
            .to_string();
        let mut headers = HashMap::new();
        if let Some(map) = value["headers"].as_object() {
            for (key, item) in map {
                if let Some(text) = item.as_str() {
                    headers.insert(key.clone(), text.to_string());
                }
            }
        }
        return Ok(McpServerConfig::Remote {
            url,
            headers,
            disabled: value["disabled"].as_bool().unwrap_or(false),
            transport: parse_transport(value),
            oauth: None,
        });
    }
    let command_value = value
        .get("command")
        .ok_or_else(|| McpError::Config("local server needs `command`".into()))?;
    let mut command = Vec::new();
    if let Some(text) = command_value.as_str() {
        command.push(text.to_string());
        if let Some(args) = value["args"].as_array() {
            for arg in args {
                if let Some(text) = arg.as_str() {
                    command.push(text.to_string());
                }
            }
        }
    } else if let Some(items) = command_value.as_array() {
        for item in items {
            if let Some(text) = item.as_str() {
                command.push(text.to_string());
            }
        }
    }
    if command.is_empty() {
        return Err(McpError::Config("server command is empty".into()));
    }
    let mut environment = HashMap::new();
    if let Some(map) = value["environment"]
        .as_object()
        .or_else(|| value["env"].as_object())
    {
        for (key, item) in map {
            if let Some(text) = item.as_str() {
                environment.insert(key.clone(), text.to_string());
            }
        }
    }
    Ok(McpServerConfig::Local {
        command,
        environment,
        disabled: value["disabled"].as_bool().unwrap_or(false),
    })
}

fn split_cli(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in input.chars() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn parse_cli(input: &str) -> Result<Vec<(String, McpServerConfig)>, McpError> {
    let tokens = split_cli(input);
    let Some(add_index) = tokens
        .iter()
        .position(|token| token == "add" || token == "add-json")
    else {
        return Err(McpError::Config(
            "CLI import expects `mcp add ...` or `mcp add-json ...`".into(),
        ));
    };
    let is_json = tokens[add_index] == "add-json";
    let mut transport: Option<String> = None;
    let mut environment = HashMap::new();
    let mut headers = HashMap::new();
    let mut positional = Vec::new();
    let mut index = add_index + 1;
    while index < tokens.len() {
        let token = &tokens[index];
        match token.as_str() {
            "--transport" | "-t" => {
                transport = tokens.get(index + 1).cloned();
                index += 2;
            }
            "-e" | "--env" => {
                if let Some(pair) = tokens.get(index + 1) {
                    if let Some((key, value)) = pair.split_once('=') {
                        environment.insert(key.to_string(), value.to_string());
                    }
                }
                index += 2;
            }
            "--header" | "-H" => {
                if let Some(pair) = tokens.get(index + 1) {
                    if let Some((key, value)) = pair.split_once(':') {
                        headers.insert(key.trim().to_string(), value.trim().to_string());
                    }
                }
                index += 2;
            }
            "--" => {
                positional.extend(tokens[index + 1..].iter().cloned());
                break;
            }
            _ => {
                positional.push(token.clone());
                index += 1;
            }
        }
    }
    let Some(first) = positional.first().cloned() else {
        return Err(McpError::Config("CLI import is missing server name".into()));
    };
    if is_json {
        let json_text = positional.get(1).cloned().unwrap_or_default();
        let value: Value = serde_json::from_str(&json_text)
            .map_err(|error| McpError::Config(format!("invalid server JSON: {error}")))?;
        return Ok(vec![(first, parse_server(&value)?)]);
    }
    let Some(second) = positional.get(1).cloned() else {
        return Err(McpError::Config(
            "CLI import is missing URL or command".into(),
        ));
    };
    if second.contains("://") {
        let transport = transport.or_else(|| Some("http".to_string()));
        Ok(vec![(
            first,
            McpServerConfig::Remote {
                url: second,
                headers,
                disabled: false,
                transport,
                oauth: None,
            },
        )])
    } else {
        let mut command = vec![second];
        command.extend(positional[2..].iter().cloned());
        Ok(vec![(
            first,
            McpServerConfig::Local {
                command,
                environment,
                disabled: false,
            },
        )])
    }
}

/// Parses pasted JSON (Claude-style `mcpServers` map or a direct map) or a CLI string.
pub fn parse_import(text: &str) -> Result<Vec<(String, McpServerConfig)>, McpError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(McpError::Config("import text is empty".into()));
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|error| McpError::Config(format!("invalid JSON: {error}")))?;
        let map = value
            .get("mcpServers")
            .and_then(Value::as_object)
            .or_else(|| value.as_object())
            .ok_or_else(|| McpError::Config("expected a JSON object of MCP servers".into()))?;
        let mut out = Vec::new();
        for (name, server) in map {
            if name == "mcpServers" && server.is_object() {
                continue;
            }
            out.push((name.clone(), parse_server(server)?));
        }
        if out.is_empty() {
            return Err(McpError::Config("no MCP servers found in JSON".into()));
        }
        return Ok(out);
    }
    parse_cli(trimmed)
}
