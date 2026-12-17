//! Pure UI state for the terminal client. No terminal types here so tests can
//! drive it directly.

use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEnd, TurnEvent};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    User(String),
    Assistant(String),
    ToolCall { tool: String },
    ToolResult { ok: bool, content: String },
    Notice(String),
}

#[derive(Debug)]
pub struct App {
    pub running: bool,
    pub turn_id: Option<String>,
    pub transcript: Vec<Block>,
    pub input: String,
    pub pending_approval: Option<ApprovalRequest>,
    pub mode: String,
}

impl Default for App {
    fn default() -> Self {
        Self {
            running: false,
            turn_id: None,
            transcript: Vec::new(),
            input: String::new(),
            pending_approval: None,
            mode: "build".to_string(),
        }
    }
}

impl App {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, event: &TurnEvent) {
        match event {
            TurnEvent::TextDelta { text } => match self.transcript.last_mut() {
                Some(Block::Assistant(existing)) => existing.push_str(text),
                _ => self.transcript.push(Block::Assistant(text.clone())),
            },
            TurnEvent::ToolCall { tool, .. } => {
                self.transcript.push(Block::ToolCall { tool: tool.clone() });
            }
            TurnEvent::ToolResult { ok, content, .. } => {
                self.transcript.push(Block::ToolResult { ok: *ok, content: content.clone() });
            }
            TurnEvent::FileChanged { .. } => {}
            TurnEvent::TurnFinished { reason } => {
                self.running = false;
                self.turn_id = None;
                let label = match reason {
                    TurnEnd::Completed => "Turn finished: Completed",
                    TurnEnd::Cancelled => "Turn finished: Cancelled",
                    TurnEnd::Error => "Turn finished: Error",
                };
                self.transcript.push(Block::Notice(label.to_string()));
            }
        }
    }

    pub fn submit(&mut self) -> Option<String> {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return None;
        }
        self.input.clear();
        Some(text)
    }

    pub fn set_pending_approval(&mut self, request: ApprovalRequest) {
        self.pending_approval = Some(request);
    }

    /// `y` allows once, `a` allows this tool for the session, `n` denies.
    pub fn approval_key(&mut self, key: char) -> Option<(String, ApprovalDecision)> {
        let decision = match key {
            'y' => ApprovalDecision::AllowOnce,
            'a' => ApprovalDecision::AllowSession,
            'n' => ApprovalDecision::Deny,
            _ => return None,
        };
        let request = self.pending_approval.take()?;
        Some((request.approval_id, decision))
    }

    pub fn load_history(&mut self, messages: &[serde_json::Value]) {
        for message in messages {
            let role = message["role"].as_str().unwrap_or("");
            let content = message["content"].as_str().unwrap_or("");
            match role {
                "user" => self.transcript.push(Block::User(content.to_string())),
                "assistant" if !content.is_empty() => {
                    self.transcript.push(Block::Assistant(content.to_string()));
                }
                "tool" => self.transcript.push(Block::ToolResult {
                    ok: true,
                    content: content.to_string(),
                }),
                _ => {}
            }
        }
    }
}
