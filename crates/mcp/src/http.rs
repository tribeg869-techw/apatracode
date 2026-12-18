//! Streamable HTTP transport for MCP servers.

use std::collections::HashMap;
use std::sync::Arc;

use apatracode_config::McpToken;

use serde_json::{Value, json};

use crate::McpError;

pub type TokenCallback = Arc<dyn Fn(McpToken) + Send + Sync>;

pub struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: HashMap<String, String>,
    session_id: Option<String>,
    next_id: u64,
    token: Option<McpToken>,
    on_token: Option<TokenCallback>,
}

impl HttpTransport {
    pub fn new(url: &str, headers: &HashMap<String, String>) -> Self {
        Self::with_token(url, headers, None, None)
    }

    pub fn with_token(
        url: &str,
        headers: &HashMap<String, String>,
        token: Option<McpToken>,
        on_token: Option<TokenCallback>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: url.to_string(),
            headers: headers.clone(),
            session_id: None,
            next_id: 1,
            token,
            on_token,
        }
    }

    pub fn set_token_endpoint_hint(&mut self, token_endpoint: &str) {
        // Token endpoint is discovered lazily on 401 if not stored yet.
        let _ = token_endpoint;
    }

    async fn refresh(&mut self) -> Result<(), McpError> {
        let Some(token) = self.token.clone() else {
            return Err(McpError::Config(
                "OAuth sign-in required (no stored token)".into(),
            ));
        };
        let refreshed = crate::oauth::refresh_token(&self.client, &token).await?;
        self.token = Some(refreshed.clone());
        if let Some(on_token) = &self.on_token {
            on_token(refreshed);
        }
        Ok(())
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
        if let Some(token) = &self.token {
            builder = builder.header("Authorization", format!("Bearer {}", token.access_token));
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
        let mut response = self
            .post(&message)
            .send()
            .await
            .map_err(|error| McpError::Transport(error.to_string()))?;
        if response.status().as_u16() == 401
            && self
                .token
                .as_ref()
                .and_then(|token| token.refresh_token.as_ref())
                .is_some()
        {
            self.refresh().await?;
            response = self
                .post(&message)
                .send()
                .await
                .map_err(|error| McpError::Transport(error.to_string()))?;
        }
        if response.status().as_u16() == 401 {
            let challenge = response
                .headers()
                .get("www-authenticate")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("Bearer")
                .to_string();
            return Err(McpError::Config(format!(
                "OAuth sign-in required ({challenge})"
            )));
        }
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
        let mut response = self
            .post(&message)
            .send()
            .await
            .map_err(|error| McpError::Transport(error.to_string()))?;
        if response.status().as_u16() == 401
            && self
                .token
                .as_ref()
                .and_then(|token| token.refresh_token.as_ref())
                .is_some()
        {
            self.refresh().await?;
            response = self
                .post(&message)
                .send()
                .await
                .map_err(|error| McpError::Transport(error.to_string()))?;
        }
        self.capture_session(&response);
        let status = response.status();
        if !status.is_success() && status.as_u16() != 202 {
            let text = response.text().await.unwrap_or_default();
            return Err(McpError::Transport(format!("{status}: {text}")));
        }
        Ok(())
    }
}
