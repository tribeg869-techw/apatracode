//! Shared event and message types for the Apatracode engine protocol.

use serde::{Deserialize, Serialize};

pub mod ids;
pub mod markdown;
pub mod rpc;

pub type SessionId = String;
pub type TurnId = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    Completed,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnEvent {
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    ToolCall {
        call_id: String,
        tool: String,
        arguments: serde_json::Value,
    },
    ToolResult {
        call_id: String,
        ok: bool,
        content: String,
    },
    TurnFinished {
        reason: TurnEnd,
    },
    FileChanged {
        path: String,
        diff: String,
        added: u32,
        removed: u32,
    },
    ContextCompacted {
        summary: String,
        tokens_before: u32,
        tokens_after: u32,
    },
    Usage {
        input_tokens: u32,
        output_tokens: u32,
        cached_tokens: u32,
        cost: Option<f64>,
    },
    ModelFallback {
        from: String,
        to: String,
        reason: String,
    },
    Verification {
        commands: Vec<VerificationEntry>,
    },
    GoalStatus {
        active: bool,
        turns: u32,
        max_turns: u32,
        message: String,
    },
    Subagent {
        call_id: String,
        index: u32,
        total: u32,
        model: String,
        status: String,
        detail: String,
    },
    Hook {
        plugin: String,
        event: String,
        ok: bool,
        output: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub approval_id: String,
    pub session_id: String,
    pub tool: String,
    pub risk: String,
    pub summary: String,
    pub diff: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationEntry {
    pub command: String,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestionRequest {
    pub question_id: String,
    pub session_id: String,
    pub question: String,
    pub options: Vec<String>,
    pub recommended: Option<String>,
}
