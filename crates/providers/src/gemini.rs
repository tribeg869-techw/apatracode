//! Gemini generateContent streaming adapter.

use serde_json::{Value, json};

use crate::sse::{Tx, read_sse};
use crate::{
    HttpOptions, KeyRing, Message, Provider, ProviderError, ProviderEvent, ProviderRequest,
    ProviderStream, Role, StopReason,
};

pub struct Gemini {
    client: reqwest::Client,
    base_url: String,
    keys: KeyRing,
    model: String,
    options: HttpOptions,
}

impl Gemini {
    pub fn new(base_url: String, api_key: Option<String>, model: String) -> Self {
        Self::with_options(
            base_url,
            KeyRing::new(api_key.into_iter().collect()),
            model,
            HttpOptions::default(),
        )
    }

    pub fn with_options(
        base_url: String,
        keys: KeyRing,
        model: String,
        options: HttpOptions,
    ) -> Self {
        let client = crate::build_client(options.proxy.as_deref());
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            keys,
            model,
            options,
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
        if let Some(system) = request.system.as_deref()
            && !system.trim().is_empty()
        {
            body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
        }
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
        if let Some(level) = self.options.thinking.as_deref()
            && !level.is_empty()
        {
            let budget = match level {
                "off" => 0u32,
                "low" => 1024u32,
                "high" => 8192u32,
                _ => 4096u32,
            };
            body["generationConfig"] = json!({
                "thinkingConfig": { "thinkingBudget": budget }
            });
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
        let keys = self.keys.clone();
        let options = self.options.clone();
        let body = self.body(&request);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            if let Err(error) = run(client, url, keys, options, body, &tx).await {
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
    keys: KeyRing,
    options: HttpOptions,
    body: Value,
    tx: &Tx,
) -> Result<(), ProviderError> {
    let max_attempts = keys.len().max(1);
    let mut attempts = 0usize;
    let response = loop {
        attempts += 1;
        let mut builder = client.post(&url).json(&body);
        if let Some(key) = keys.current() {
            builder = builder.header("x-goog-api-key", key);
        }
        for (name, value) in &options.headers {
            builder = builder.header(name, value);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| ProviderError::Http(error.to_string()))?;
        let status = response.status();
        if matches!(status.as_u16(), 401 | 403 | 429) && attempts < max_attempts && keys.rotate() {
            continue;
        }
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            let redacted =
                crate::redact_secrets(&text.chars().take(300).collect::<String>(), &keys.all());
            return Err(ProviderError::Http(format!("{status}: {redacted}")));
        }
        break response;
    };

    let secrets = keys.all();
    let mut saw_call = false;
    let mut call_counter = 0u32;
    let mut usage: Option<(u32, u32, u32)> = None;

    let finished = read_sse(response, tx, |payload, tx| {
        let value: Value = serde_json::from_str(payload)
            .map_err(|error| ProviderError::Invalid(format!("bad SSE chunk: {error}")))?;
        if let Some(error) = value.get("error") {
            let message = error["message"].as_str().unwrap_or("provider error");
            return Err(ProviderError::Invalid(crate::redact_secrets(
                message, &secrets,
            )));
        }
        let usage_meta = &value["usageMetadata"];
        if usage_meta.is_object() {
            let input_tokens = usage_meta["promptTokenCount"].as_u64().unwrap_or(0) as u32;
            let output_tokens = usage_meta["candidatesTokenCount"].as_u64().unwrap_or(0) as u32;
            let cached_tokens = usage_meta["cachedContentTokenCount"].as_u64().unwrap_or(0) as u32;
            if input_tokens > 0 || output_tokens > 0 {
                usage = Some((input_tokens, output_tokens, cached_tokens));
            }
        }
        let candidate = value["candidates"].get(0).cloned().unwrap_or(Value::Null);
        if let Some(parts) = candidate["content"]["parts"].as_array() {
            for part in parts {
                if let Some(text) = part["text"].as_str()
                    && !text.is_empty()
                {
                    if part["thought"].as_bool() == Some(true) {
                        let _ = tx.send(Ok(ProviderEvent::ThinkingDelta(text.to_string())));
                    } else {
                        let _ = tx.send(Ok(ProviderEvent::TextDelta(text.to_string())));
                    }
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
            if let Some((input_tokens, output_tokens, cached_tokens)) = usage {
                let _ = tx.send(Ok(ProviderEvent::Usage {
                    input_tokens,
                    output_tokens,
                    cached_tokens,
                }));
            }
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
