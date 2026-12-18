//! Streamable HTTP transport for MCP servers.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::McpError;

pub struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: HashMap<String, String>,
    session_id: Option<String>,
    next_id: u64,
}

impl HttpTransport {
    pub fn new(url: &str, headers: &HashMap<String, String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: url.to_string(),
            headers: headers.clone(),
            session_id: None,
            next_id: 1,
        }
    }

    fn post(&self, message: &Value) -> reqwest::RequestBuilder {
        let mut builder = self
            .client
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .json(message);
        for (key, value) in &self.headers {
            builder = builder.header(key, value);
        }
        if let Some(session_id) = &self.session_id {
            builder = builder.header("Mcp-Session-Id", session_id);
        }
        builder
    }

    fn capture_session(&mut self, response: &reqwest::Response) {
        if let Some(session_id) = response.headers().get("mcp-session-id")
            && let Ok(value) = session_id.to_str()
        {
            self.session_id = Some(value.to_string());
        }
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self
            .post(&message)
            .send()
            .await
            .map_err(|error| McpError::Transport(error.to_string()))?;
        self.capture_session(&response);
        let status = response.status();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        let text = response
            .text()
            .await
            .map_err(|error| McpError::Transport(error.to_string()))?;
        if !status.is_success() {
            return Err(McpError::Transport(format!(
                "{status}: {}",
                text.chars().take(300).collect::<String>()
            )));
        }
        if content_type.contains("text/event-stream") {
            for line in text.lines() {
                let Some(payload) = line.trim().strip_prefix("data:") else {
                    continue;
                };
                let payload = payload.trim();
                if payload.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(payload) else {
                    continue;
                };
                if value.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                if let Some(error) = value.get("error") {
                    return Err(McpError::Protocol(
                        error["message"]
                            .as_str()
                            .unwrap_or("request failed")
                            .to_string(),
                    ));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            return Err(McpError::Protocol("no matching SSE response".into()));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| McpError::Protocol(format!("invalid JSON: {error}")))?;
        if let Some(error) = value.get("error") {
            return Err(McpError::Protocol(
                error["message"]
                    .as_str()
                    .unwrap_or("request failed")
                    .to_string(),
            ));
        }
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    }

    pub async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let response = self
            .post(&message)
            .send()
            .await
            .map_err(|error| McpError::Transport(error.to_string()))?;
        self.capture_session(&response);
        let status = response.status();
        if !status.is_success() && status.as_u16() != 202 {
            let text = response.text().await.unwrap_or_default();
            return Err(McpError::Transport(format!("{status}: {text}")));
        }
        Ok(())
    }
}
