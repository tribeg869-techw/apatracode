//! Legacy HTTP+SSE MCP transport (GET event stream + POST message endpoint).

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};

use apatracode_config::McpToken;

use crate::McpError;
use crate::http::TokenCallback;

type ByteStream = std::pin::Pin<
    Box<dyn futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send>,
>;

pub struct SseTransport {
    client: reqwest::Client,
    url: String,
    headers: HashMap<String, String>,
    next_id: u64,
    token: Option<McpToken>,
    on_token: Option<TokenCallback>,
}

impl SseTransport {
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
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            url: url.to_string(),
            headers: headers.clone(),
            next_id: 1,
            token,
            on_token,
        }
    }

    fn auth_header(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => {
                builder.header("Authorization", format!("Bearer {}", token.access_token))
            }
            None => builder,
        }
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

    async fn open_stream(&mut self) -> Result<reqwest::Response, McpError> {
        let mut refreshed = false;
        loop {
            let mut builder = self
                .client
                .get(&self.url)
                .header("Accept", "text/event-stream");
            for (key, value) in &self.headers {
                builder = builder.header(key, value);
            }
            builder = self.auth_header(builder);
            let response = builder
                .send()
                .await
                .map_err(|error| McpError::Transport(error.to_string()))?;
            let status = response.status();
            if status.as_u16() == 401
                && !refreshed
                && self
                    .token
                    .as_ref()
                    .and_then(|token| token.refresh_token.as_ref())
                    .is_some()
            {
                self.refresh().await?;
                refreshed = true;
                continue;
            }
            if status.as_u16() == 401 {
                return Err(McpError::Config(
                    "OAuth sign-in required for SSE server".into(),
                ));
            }
            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                return Err(McpError::Transport(format!(
                    "SSE connect {status}: {}",
                    text.chars().take(200).collect::<String>()
                )));
            }
            return Ok(response);
        }
    }

    async fn next_event(
        stream: &mut std::pin::Pin<
            Box<dyn futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send>,
        >,
        buffer: &mut Vec<u8>,
    ) -> Result<(Option<String>, String), McpError> {
        loop {
            while let Some(pos) = buffer.iter().position(|byte| *byte == b'\n') {
                let line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line_bytes);
                let line = line.trim_end_matches(['\r', '\n']);
                if line.is_empty() {
                    continue;
                }
                if let Some(event) = line.strip_prefix("event:") {
                    // Parse until blank separator: keep simple by reading data next.
                    let event = event.trim().to_string();
                    let mut data = String::new();
                    loop {
                        let mut next_line = Vec::new();
                        while buffer.is_empty() {
                            match stream.next().await {
                                Some(Ok(chunk)) => buffer.extend_from_slice(&chunk),
                                Some(Err(error)) => {
                                    return Err(McpError::Transport(error.to_string()));
                                }
                                None => break,
                            }
                        }
                        if let Some(pos) = buffer.iter().position(|byte| *byte == b'\n') {
                            next_line.extend(buffer.drain(..=pos));
                        } else if !buffer.is_empty() {
                            next_line.append(buffer);
                        } else {
                            return Err(McpError::Transport("SSE stream ended".into()));
                        }
                        let text = String::from_utf8_lossy(&next_line);
                        let text = text.trim_end_matches(['\r', '\n']);
                        if text.is_empty() {
                            break;
                        }
                        if let Some(value) = text.strip_prefix("data:") {
                            if !data.is_empty() {
                                data.push('\n');
                            }
                            data.push_str(value.trim_start());
                        }
                    }
                    return Ok((Some(event), data));
                }
                // Lines without an event name are ignored; wait for event lines.
            }
            match stream.next().await {
                Some(Ok(chunk)) => buffer.extend_from_slice(&chunk),
                Some(Err(error)) => return Err(McpError::Transport(error.to_string())),
                None => return Err(McpError::Transport("SSE stream ended".into())),
            }
        }
    }

    async fn endpoint_from_stream(
        &self,
        stream: &mut std::pin::Pin<
            Box<dyn futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send>,
        >,
        buffer: &mut Vec<u8>,
    ) -> Result<String, McpError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(McpError::Transport("SSE endpoint event timed out".into()));
            }
            let (event, data) = tokio::time::timeout(remaining, Self::next_event(stream, buffer))
                .await
                .map_err(|_| McpError::Transport("SSE endpoint event timed out".into()))??;
            if event.as_deref() == Some("endpoint")
                || data.trim().starts_with('/')
                || data.trim().starts_with("http")
            {
                let base = reqwest::Url::parse(&self.url)
                    .map_err(|e| McpError::Transport(e.to_string()))?;
                let endpoint = base
                    .join(data.trim())
                    .map_err(|e| McpError::Transport(format!("invalid SSE endpoint: {e}")))?;
                return Ok(endpoint.to_string());
            }
        }
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        let response = self.open_stream().await?;
        let mut stream: ByteStream = Box::pin(response.bytes_stream());
        let mut buffer = Vec::new();
        let endpoint = self.endpoint_from_stream(&mut stream, &mut buffer).await?;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut post = self.client.post(&endpoint).json(&message);
        for (key, value) in &self.headers {
            post = post.header(key, value);
        }
        post = self.auth_header(post);
        let mut post_response = post
            .send()
            .await
            .map_err(|error| McpError::Transport(error.to_string()))?;
        if post_response.status().as_u16() == 401
            && self
                .token
                .as_ref()
                .and_then(|token| token.refresh_token.as_ref())
                .is_some()
        {
            self.refresh().await?;
            let mut retry = self.client.post(&endpoint).json(&message);
            for (key, value) in &self.headers {
                retry = retry.header(key, value);
            }
            retry = self.auth_header(retry);
            post_response = retry
                .send()
                .await
                .map_err(|error| McpError::Transport(error.to_string()))?;
        }
        if !post_response.status().is_success() {
            let status = post_response.status();
            let text = post_response.text().await.unwrap_or_default();
            return Err(McpError::Transport(format!(
                "SSE message POST {status}: {}",
                text.chars().take(200).collect::<String>()
            )));
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(McpError::Transport("SSE response timed out".into()));
            }
            let (_event, data) =
                tokio::time::timeout(remaining, Self::next_event(&mut stream, &mut buffer))
                    .await
                    .map_err(|_| McpError::Transport("SSE response timed out".into()))??;
            let Ok(value) = serde_json::from_str::<Value>(&data) else {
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
    }

    pub async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        let response = self.open_stream().await?;
        let mut stream: ByteStream = Box::pin(response.bytes_stream());
        let mut buffer = Vec::new();
        let endpoint = self.endpoint_from_stream(&mut stream, &mut buffer).await?;
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let mut post = self.client.post(&endpoint).json(&message);
        for (key, value) in &self.headers {
            post = post.header(key, value);
        }
        post = self.auth_header(post);
        let post_response = post
            .send()
            .await
            .map_err(|error| McpError::Transport(error.to_string()))?;
        if !post_response.status().is_success() && post_response.status().as_u16() != 202 {
            let status = post_response.status();
            let text = post_response.text().await.unwrap_or_default();
            return Err(McpError::Transport(format!("SSE notify {status}: {text}")));
        }
        Ok(())
    }
}
