//! Model provider adapters.
//!
//! One trait, one adapter per wire protocol. Events are normalized here so the
//! engine never sees provider-specific JSON.

use std::collections::HashMap;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::Stream;
use serde::{Deserialize, Serialize};

pub mod anthropic;
pub mod catalog;
pub mod debug_log;
pub mod fallback;
pub mod gemini;
pub mod openai_compat;
pub mod replay;
pub mod sse;
pub mod tool_args;

pub use anthropic::Anthropic;
pub use gemini::Gemini;
pub use openai_compat::OpenAiCompat;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn assistant_tool_calls(tool_calls: Vec<ToolCall>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
        }
    }

    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct ProviderRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSchema>,
    pub system: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StopReason {
    EndTurn,
    ToolCalls,
    MaxTokens,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProviderEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ToolCall {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    Finished {
        stop: StopReason,
    },
    Usage {
        input_tokens: u32,
        output_tokens: u32,
        cached_tokens: u32,
    },
}

#[derive(Debug, Clone, Default)]
pub struct HttpOptions {
    pub headers: HashMap<String, String>,
    pub proxy: Option<String>,
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct KeyRing {
    keys: Arc<Vec<String>>,
    current: Arc<AtomicUsize>,
}

impl KeyRing {
    pub fn new(keys: Vec<String>) -> Self {
        let keys: Vec<String> = keys.into_iter().filter(|key| !key.is_empty()).collect();
        Self {
            keys: Arc::new(keys),
            current: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn current(&self) -> Option<String> {
        if self.keys.is_empty() {
            return None;
        }
        let index = self.current.load(Ordering::Relaxed) % self.keys.len();
        Some(self.keys[index].clone())
    }

    pub fn all(&self) -> Vec<String> {
        self.keys.as_ref().clone()
    }

    /// Moves to the next key; returns false when there is only one key.
    pub fn rotate(&self) -> bool {
        if self.keys.len() <= 1 {
            return false;
        }
        self.current.fetch_add(1, Ordering::Relaxed);
        true
    }
}

pub fn build_client(proxy: Option<&str>) -> reqwest::Client {
    let mut builder = reqwest::Client::builder();
    if let Some(proxy) = proxy.map(str::trim).filter(|proxy| !proxy.is_empty())
        && let Ok(proxy) = reqwest::Proxy::all(proxy)
    {
        builder = builder.proxy(proxy);
    }
    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

pub fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "***");
        }
    }
    out
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("http error: {0}")]
    Http(String),
    #[error("invalid response: {0}")]
    Invalid(String),
    #[error("stream ended before the provider finished")]
    Truncated,
}

pub type ProviderStream = Pin<Box<dyn Stream<Item = Result<ProviderEvent, ProviderError>> + Send>>;

pub trait Provider: Send + Sync {
    fn stream(&self, request: ProviderRequest) -> ProviderStream;
}

/// Builds the adapter for a resolved model configuration. Hosted services
/// (Anthropic, Gemini, OpenRouter) require an API key; local OpenAI-compatible
/// servers may run without one.
pub fn try_from_resolved(
    resolved: &apatracode_config::ResolvedModel,
) -> Result<Arc<dyn Provider>, ProviderError> {
    use apatracode_config::ProviderService;
    let mut keys = resolved.api_keys.clone();
    if keys.is_empty()
        && let Some(key) = &resolved.api_key
        && !key.is_empty()
    {
        keys.push(key.clone());
    }
    let requires_key = matches!(
        resolved.service,
        ProviderService::Anthropic | ProviderService::Gemini | ProviderService::OpenRouter
    );
    if requires_key && keys.is_empty() {
        return Err(ProviderError::Invalid(format!(
            "missing API key for provider `{}`",
            resolved.provider_id
        )));
    }
    let model = resolved.model.clone();
    let base_url = resolved.base_url.clone();
    let ring = KeyRing::new(keys);
    let options = HttpOptions {
        headers: resolved.headers.clone(),
        proxy: resolved.proxy.clone(),
        thinking: resolved.thinking.clone(),
    };
    Ok(match resolved.service {
        ProviderService::Anthropic => {
            Arc::new(Anthropic::with_options(base_url, ring, model, options))
        }
        ProviderService::Gemini => Arc::new(Gemini::with_options(base_url, ring, model, options)),
        ProviderService::OpenRouter => Arc::new(OpenAiCompat::with_options(
            base_url, ring, model, options, true,
        )),
        ProviderService::OpenAiCompatible => Arc::new(OpenAiCompat::with_options(
            base_url, ring, model, options, false,
        )),
    })
}
