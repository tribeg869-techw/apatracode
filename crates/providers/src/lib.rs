//! Model provider adapters.
//!
//! One trait, one adapter per wire protocol. Events are normalized here so the
//! engine never sees provider-specific JSON.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::Stream;
use serde::{Deserialize, Serialize};

pub mod anthropic;
pub mod gemini;
pub mod openai_compat;
pub mod sse;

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
    ToolCall {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    Finished {
        stop: StopReason,
    },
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
    let requires_key = matches!(
        resolved.service,
        ProviderService::Anthropic | ProviderService::Gemini | ProviderService::OpenRouter
    );
    if requires_key && resolved.api_key.as_deref().is_none_or(str::is_empty) {
        return Err(ProviderError::Invalid(format!(
            "missing API key for provider `{}`",
            resolved.provider_id
        )));
    }
    let model = resolved.model.clone();
    let base_url = resolved.base_url.clone();
    let api_key = resolved.api_key.clone();
    Ok(match resolved.service {
        ProviderService::Anthropic => Arc::new(Anthropic::new(base_url, api_key, model)),
        ProviderService::Gemini => Arc::new(Gemini::new(base_url, api_key, model)),
        ProviderService::OpenRouter | ProviderService::OpenAiCompatible => {
            Arc::new(OpenAiCompat::new(base_url, api_key, model))
        }
    })
}
