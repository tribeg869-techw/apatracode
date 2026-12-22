//! Deterministic offline provider that replays recorded event cassettes.

use futures_util::stream;
use serde_json::{Value, json};

use crate::{Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream, StopReason};

#[derive(Debug, Clone)]
pub struct ReplayProvider {
    events: Vec<ProviderEvent>,
}

impl ReplayProvider {
    pub fn new(events: Vec<ProviderEvent>) -> Self {
        Self { events }
    }

    pub fn from_cassette(text: &str) -> Result<Self, ProviderError> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| ProviderError::Invalid(format!("invalid cassette JSON: {error}")))?;
        let items = value["events"]
            .as_array()
            .ok_or_else(|| ProviderError::Invalid("cassette needs an `events` array".into()))?;
        let mut events = Vec::with_capacity(items.len());
        for item in items {
            let kind = item["type"]
                .as_str()
                .ok_or_else(|| ProviderError::Invalid("cassette event needs a `type`".into()))?;
            let event = match kind {
                "text_delta" => ProviderEvent::TextDelta(text_field(item)?),
                "thinking_delta" => ProviderEvent::ThinkingDelta(text_field(item)?),
                "tool_call" => ProviderEvent::ToolCall {
                    id: item["id"]
                        .as_str()
                        .ok_or_else(|| ProviderError::Invalid("tool_call needs `id`".into()))?
                        .to_string(),
                    name: item["name"]
                        .as_str()
                        .ok_or_else(|| ProviderError::Invalid("tool_call needs `name`".into()))?
                        .to_string(),
                    arguments: item.get("arguments").cloned().unwrap_or_else(|| json!({})),
                },
                "usage" => ProviderEvent::Usage {
                    input_tokens: item["input_tokens"].as_u64().unwrap_or(0) as u32,
                    output_tokens: item["output_tokens"].as_u64().unwrap_or(0) as u32,
                    cached_tokens: item["cached_tokens"].as_u64().unwrap_or(0) as u32,
                },
                "finished" => ProviderEvent::Finished {
                    stop: match item["stop"].as_str().unwrap_or("end_turn") {
                        "tool_calls" | "toolCalls" => StopReason::ToolCalls,
                        "max_tokens" | "maxTokens" => StopReason::MaxTokens,
                        _ => StopReason::EndTurn,
                    },
                },
                other => {
                    return Err(ProviderError::Invalid(format!(
                        "unknown cassette event `{other}`"
                    )));
                }
            };
            events.push(event);
        }
        Ok(Self { events })
    }

    pub fn to_cassette(&self) -> Value {
        let events: Vec<Value> = self
            .events
            .iter()
            .map(|event| match event {
                ProviderEvent::TextDelta(text) => json!({"type": "text_delta", "text": text}),
                ProviderEvent::ThinkingDelta(text) => {
                    json!({"type": "thinking_delta", "text": text})
                }
                ProviderEvent::ToolCall {
                    id,
                    name,
                    arguments,
                } => json!({"type": "tool_call", "id": id, "name": name, "arguments": arguments}),
                ProviderEvent::Usage {
                    input_tokens,
                    output_tokens,
                    cached_tokens,
                } => json!({
                    "type": "usage",
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                    "cached_tokens": cached_tokens,
                }),
                ProviderEvent::Finished { stop } => json!({
                    "type": "finished",
                    "stop": match stop {
                        StopReason::EndTurn => "end_turn",
                        StopReason::ToolCalls => "tool_calls",
                        StopReason::MaxTokens => "max_tokens",
                    },
                }),
            })
            .collect();
        json!({ "events": events })
    }
}

fn text_field(item: &Value) -> Result<String, ProviderError> {
    item["text"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| ProviderError::Invalid("cassette event needs `text`".into()))
}

impl Provider for ReplayProvider {
    fn stream(&self, _request: ProviderRequest) -> ProviderStream {
        let events = self.events.clone();
        Box::pin(stream::iter(events.into_iter().map(Ok)))
    }
}
