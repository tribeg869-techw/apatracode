//! Pure UI state for the terminal client. No terminal types here so tests can
//! drive it directly.

use apatracode_protocol::{TurnEnd, TurnEvent};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    User(String),
    Assistant(String),
    ToolCall { tool: String },
    ToolResult { ok: bool, content: String },
    Notice(String),
}

#[derive(Debug, Default)]
pub struct App {
    pub running: bool,
    pub turn_id: Option<String>,
    pub transcript: Vec<Block>,
    pub input: String,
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
}
