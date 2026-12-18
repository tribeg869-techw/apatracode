//! Anthropic Messages API adapter (SSE streaming).

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::sse::{Tx, ensure_success, read_sse};
use crate::{
    Message, Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream, Role,
    StopReason,
};

pub struct Anthropic {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
}

impl Anthropic {
    pub fn new(base_url: String, api_key: Option<String>, model: String) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model,
        }
    }

    fn url(&self) -> String {
        if self.base_url.ends_with("/v1") {
            format!("{}/messages", self.base_url)
        } else {
            format!("{}/v1/messages", self.base_url)
        }
    }

    fn body(&self, request: &ProviderRequest) -> Value {
        let mut body = json!({
            "model": if request.model.is_empty() { self.model.clone() } else { request.model.clone() },
            "max_tokens": 8192,
            "stream": true,
            "messages": messages_json(&request.messages),
        });
        if !request.tools.is_empty() {
            let tools: Vec<Value> = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "input_schema": tool.parameters,
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }
        body
    }
}

fn messages_json(messages: &[Message]) -> Vec<Value> {
    let mut merged: Vec<(String, Vec<Value>)> = Vec::new();
    for message in messages {
        let (role, blocks) = match message.role {
            Role::User => (
                "user",
                vec![json!({"type": "text", "text": message.content})],
            ),
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !message.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": message.content}));
                }
                for call in &message.tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": call.arguments,
                    }));
                }
                ("assistant", blocks)
            }
            Role::Tool => (
                "user",
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                    "content": message.content,
                })],
            ),
        };
        if blocks.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.0 == role
        {
            last.1.extend(blocks);
        } else {
            merged.push((role.to_string(), blocks));
        }
    }
    merged
        .into_iter()
        .map(|(role, blocks)| json!({"role": role, "content": blocks}))
        .collect()
}

impl Provider for Anthropic {
    fn stream(&self, request: ProviderRequest) -> ProviderStream {
        let client = self.client.clone();
        let url = self.url();
        let api_key = self.api_key.clone();
        let body = self.body(&request);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            if let Err(error) = run(client, url, api_key, body, &tx).await {
                let _ = tx.send(Err(error));
            }
        });
        Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        }))
    }
}

struct PendingTool {
    id: String,
    name: String,
    json: String,
}

async fn run(
    client: reqwest::Client,
    url: String,
    api_key: Option<String>,
    body: Value,
    tx: &Tx,
) -> Result<(), ProviderError> {
    let mut builder = client
        .post(&url)
        .header("anthropic-version", "2023-06-01")
        .json(&body);
    if let Some(key) = &api_key {
        builder = builder.header("x-api-key", key);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| ProviderError::Http(error.to_string()))?;
    let response = ensure_success(response).await?;

    let mut pending: HashMap<u64, PendingTool> = HashMap::new();
    let mut stop: Option<StopReason> = None;
    let mut saw_tool = false;

    let finished = read_sse(response, tx, |payload, tx| {
        let value: Value = serde_json::from_str(payload)
            .map_err(|error| ProviderError::Invalid(format!("bad SSE chunk: {error}")))?;
        match value["type"].as_str().unwrap_or("") {
            "content_block_start" => {
                let index = value["index"].as_u64().unwrap_or(0);
                let block = &value["content_block"];
                if block["type"] == "tool_use" {
                    pending.insert(
                        index,
                        PendingTool {
                            id: block["id"].as_str().unwrap_or("").to_string(),
                            name: block["name"].as_str().unwrap_or("").to_string(),
                            json: String::new(),
                        },
                    );
                }
            }
            "content_block_delta" => {
                let index = value["index"].as_u64().unwrap_or(0);
                let delta = &value["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        if let Some(text) = delta["text"].as_str()
                            && !text.is_empty()
                        {
                            let _ = tx.send(Ok(ProviderEvent::TextDelta(text.to_string())));
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = delta["partial_json"].as_str()
                            && let Some(entry) = pending.get_mut(&index)
                        {
                            entry.json.push_str(partial);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = value["index"].as_u64().unwrap_or(0);
                if let Some(entry) = pending.remove(&index) {
                    let arguments = if entry.json.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(&entry.json).map_err(|error| {
                            ProviderError::Invalid(format!("bad tool arguments: {error}"))
                        })?
                    };
                    saw_tool = true;
                    let _ = tx.send(Ok(ProviderEvent::ToolCall {
                        id: entry.id,
                        name: entry.name,
                        arguments,
                    }));
                }
            }
            "message_delta" => {
                if let Some(reason) = value["delta"]["stop_reason"].as_str() {
                    stop = Some(match reason {
                        "tool_use" => StopReason::ToolCalls,
                        "max_tokens" => StopReason::MaxTokens,
                        _ => StopReason::EndTurn,
                    });
                }
            }
            "message_stop" => {
                let stop = stop.take().unwrap_or(if saw_tool {
                    StopReason::ToolCalls
                } else {
                    StopReason::EndTurn
                });
                let _ = tx.send(Ok(ProviderEvent::Finished { stop }));
                return Ok(true);
            }
            "error" => {
                let message = value["error"]["message"]
                    .as_str()
                    .unwrap_or("provider error");
                return Err(ProviderError::Invalid(message.to_string()));
            }
            _ => {}
        }
        Ok(false)
    })
    .await?;

    if !finished {
        return Err(ProviderError::Truncated);
    }
    Ok(())
}
