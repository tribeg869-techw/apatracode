//! Gemini generateContent streaming adapter.

use serde_json::{Value, json};

use crate::sse::{Tx, ensure_success, read_sse};
use crate::{
    Message, Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream, Role,
    StopReason,
};

pub struct Gemini {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
}

impl Gemini {
    pub fn new(base_url: String, api_key: Option<String>, model: String) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model,
        }
    }

    fn url(&self, request: &ProviderRequest) -> String {
        let model = if request.model.is_empty() {
            &self.model
        } else {
            &request.model
        };
        if self.base_url.ends_with("/v1beta") {
            format!(
                "{}/models/{}:streamGenerateContent?alt=sse",
                self.base_url, model
            )
        } else {
            format!(
                "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
                self.base_url, model
            )
        }
    }

    fn body(&self, request: &ProviderRequest) -> Value {
        let mut body = json!({ "contents": contents_json(&request.messages) });
        if !request.tools.is_empty() {
            let declarations: Vec<Value> = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    })
                })
                .collect();
            body["tools"] = json!([{ "functionDeclarations": declarations }]);
        }
        body
    }
}

fn contents_json(messages: &[Message]) -> Vec<Value> {
    let mut merged: Vec<(String, Vec<Value>)> = Vec::new();
    for message in messages {
        let (role, parts) = match message.role {
            Role::User => ("user", vec![json!({ "text": message.content })]),
            Role::Assistant => {
                let mut parts = Vec::new();
                if !message.content.is_empty() {
                    parts.push(json!({ "text": message.content }));
                }
                for call in &message.tool_calls {
                    parts.push(json!({
                        "functionCall": { "name": call.name, "args": call.arguments }
                    }));
                }
                ("model", parts)
            }
            Role::Tool => (
                "user",
                vec![json!({
                    "functionResponse": {
                        "name": message.tool_call_id.clone().unwrap_or_else(|| "tool".to_string()),
                        "response": { "content": message.content },
                    }
                })],
            ),
        };
        if parts.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.0 == role
        {
            last.1.extend(parts);
        } else {
            merged.push((role.to_string(), parts));
        }
    }
    merged
        .into_iter()
        .map(|(role, parts)| json!({ "role": role, "parts": parts }))
        .collect()
}

impl Provider for Gemini {
    fn stream(&self, request: ProviderRequest) -> ProviderStream {
        let client = self.client.clone();
        let url = self.url(&request);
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

async fn run(
    client: reqwest::Client,
    url: String,
    api_key: Option<String>,
    body: Value,
    tx: &Tx,
) -> Result<(), ProviderError> {
    let mut builder = client.post(&url).json(&body);
    if let Some(key) = &api_key {
        builder = builder.header("x-goog-api-key", key);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| ProviderError::Http(error.to_string()))?;
    let response = ensure_success(response).await?;

    let mut saw_call = false;
    let mut call_counter = 0u32;

    let finished = read_sse(response, tx, |payload, tx| {
        let value: Value = serde_json::from_str(payload)
            .map_err(|error| ProviderError::Invalid(format!("bad SSE chunk: {error}")))?;
        if let Some(error) = value.get("error") {
            let message = error["message"].as_str().unwrap_or("provider error");
            return Err(ProviderError::Invalid(message.to_string()));
        }
        let candidate = value["candidates"].get(0).cloned().unwrap_or(Value::Null);
        if let Some(parts) = candidate["content"]["parts"].as_array() {
            for part in parts {
                if let Some(text) = part["text"].as_str()
                    && !text.is_empty()
                {
                    let _ = tx.send(Ok(ProviderEvent::TextDelta(text.to_string())));
                }
                if let Some(call) = part.get("functionCall") {
                    call_counter += 1;
                    saw_call = true;
                    let arguments = call.get("args").cloned().unwrap_or_else(|| json!({}));
                    let _ = tx.send(Ok(ProviderEvent::ToolCall {
                        id: format!("call_{call_counter}"),
                        name: call["name"].as_str().unwrap_or("").to_string(),
                        arguments,
                    }));
                }
            }
        }
        if let Some(reason) = candidate["finishReason"].as_str() {
            let stop = if saw_call {
                StopReason::ToolCalls
            } else if reason == "MAX_TOKENS" {
                StopReason::MaxTokens
            } else {
                StopReason::EndTurn
            };
            let _ = tx.send(Ok(ProviderEvent::Finished { stop }));
            return Ok(true);
        }
        Ok(false)
    })
    .await?;

    if !finished {
        return Err(ProviderError::Truncated);
    }
    Ok(())
}
