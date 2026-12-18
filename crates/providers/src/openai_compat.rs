//! Adapter for any server that speaks the OpenAI Chat Completions SSE format.

use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::{
    Message, Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream, Role,
    StopReason,
};

#[derive(Clone)]
pub struct OpenAiCompat {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
}

impl OpenAiCompat {
    pub fn new(base_url: String, api_key: Option<String>, model: String) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model,
        }
    }

    fn body(&self, request: &ProviderRequest) -> Value {
        let messages: Vec<Value> = request.messages.iter().map(message_json).collect();
        let mut body = json!({
            "model": if request.model.is_empty() { self.model.clone() } else { request.model.clone() },
            "stream": true,
            "messages": messages,
        });
        if !request.tools.is_empty() {
            let tools: Vec<Value> = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        }
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }
        body
    }
}

fn message_json(message: &Message) -> Value {
    let mut value = json!({
        "role": match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        },
        "content": message.content,
    });
    if !message.tool_calls.is_empty() {
        let calls: Vec<Value> = message
            .tool_calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments.to_string(),
                    }
                })
            })
            .collect();
        value["tool_calls"] = Value::Array(calls);
    }
    if let Some(id) = &message.tool_call_id {
        value["tool_call_id"] = json!(id);
    }
    value
}

impl Provider for OpenAiCompat {
    fn stream(&self, request: ProviderRequest) -> ProviderStream {
        let client = self.client.clone();
        let url = format!("{}/chat/completions", self.base_url);
        let api_key = self.api_key.clone();
        let body = self.body(&request);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();

        tokio::spawn(async move {
            if let Err(err) = run(client, url, api_key, body, &tx).await {
                let _ = tx.send(Err(err));
            }
        });

        Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        }))
    }
}

async fn run(
    client: reqwest::Client,
    url: String,
    api_key: Option<String>,
    body: Value,
    tx: &tokio::sync::mpsc::UnboundedSender<Result<ProviderEvent, ProviderError>>,
) -> Result<(), ProviderError> {
    let mut builder = client.post(&url).json(&body);
    if let Some(key) = &api_key {
        builder = builder.bearer_auth(key);
    }
    let response = builder
        .send()
        .await
        .map_err(|e| ProviderError::Http(e.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(ProviderError::Http(format!(
            "{status}: {}",
            text.chars().take(300).collect::<String>()
        )));
    }

    let mut acc = ToolAccumulator::default();
    let mut buffer: Vec<u8> = Vec::new();
    let mut saw_end = false;
    let mut stream = response.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ProviderError::Http(e.to_string()))?;
        buffer.extend_from_slice(&chunk);

        while let Some(pos) = buffer.iter().position(|byte| *byte == b'\n') {
            let line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let line = line.trim();
            if !line.starts_with("data:") {
                continue;
            }
            let payload = line["data:".len()..].trim();
            if payload == "[DONE]" {
                saw_end = true;
                break;
            }
            let json: Value = serde_json::from_str(payload)
                .map_err(|e| ProviderError::Invalid(format!("bad SSE chunk: {e}")))?;
            let choice = json["choices"].get(0).cloned().unwrap_or(Value::Null);
            let delta = &choice["delta"];
            if let Some(text) = delta["content"].as_str()
                && !text.is_empty()
            {
                let _ = tx.send(Ok(ProviderEvent::TextDelta(text.to_string())));
            }
            if let Some(calls) = delta["tool_calls"].as_array() {
                for call in calls {
                    acc.push(call);
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                flush_tools(&mut acc, tx);
                let stop = match reason {
                    "tool_calls" | "function_call" => StopReason::ToolCalls,
                    "length" => StopReason::MaxTokens,
                    _ => StopReason::EndTurn,
                };
                let _ = tx.send(Ok(ProviderEvent::Finished { stop }));
                return Ok(());
            }
        }
        if saw_end {
            flush_tools(&mut acc, tx);
            let _ = tx.send(Ok(ProviderEvent::Finished {
                stop: StopReason::EndTurn,
            }));
            return Ok(());
        }
    }

    Err(ProviderError::Truncated)
}

fn flush_tools(
    acc: &mut ToolAccumulator,
    tx: &tokio::sync::mpsc::UnboundedSender<Result<ProviderEvent, ProviderError>>,
) {
    for call in acc.take() {
        let arguments = if call.arguments.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&call.arguments).unwrap_or(serde_json::Value::Null)
        };
        let _ = tx.send(Ok(ProviderEvent::ToolCall {
            id: call.id,
            name: call.name,
            arguments,
        }));
    }
}

#[derive(Default)]
struct ToolAccumulator {
    calls: Vec<AccumCall>,
}

struct AccumCall {
    id: String,
    name: String,
    arguments: String,
}

impl ToolAccumulator {
    fn push(&mut self, fragment: &Value) {
        let index = fragment["index"].as_u64().unwrap_or(0) as usize;
        while self.calls.len() <= index {
            self.calls.push(AccumCall {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
        }
        let call = &mut self.calls[index];
        let function = &fragment["function"];
        if let Some(id) = fragment["id"].as_str()
            && !id.is_empty()
        {
            call.id = id.to_string();
        }
        if let Some(name) = function["name"].as_str()
            && !name.is_empty()
            && call.name.is_empty()
        {
            call.name = name.to_string();
        }
        if let Some(args) = function["arguments"].as_str() {
            call.arguments.push_str(args);
        }
    }

    fn take(&mut self) -> Vec<AccumCall> {
        std::mem::take(&mut self.calls)
    }
}
