//! Pure UI state for the terminal client. No terminal types here so tests can
//! drive it directly.

use std::time::Instant;

use apatracode_protocol::{ApprovalDecision, ApprovalRequest, QuestionRequest, TurnEnd, TurnEvent};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    User(String),
    Thinking(String),
    Assistant(String),
    ToolCall {
        tool: String,
    },
    ToolResult {
        ok: bool,
        content: String,
    },
    Diff {
        path: String,
        diff: String,
        added: u32,
        removed: u32,
    },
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
    pub permission: String,
    pub turn_started: Option<Instant>,
    pub context_tokens: Option<u32>,
    pub context_window: Option<u32>,
    pub pending_question: Option<QuestionRequest>,
    pub todo_done: u32,
    pub todo_total: u32,
    /// Lines scrolled up from the newest transcript line.
    pub transcript_scroll: u16,
    pub agent: Option<String>,
    pub goal_active: bool,
    pub goal_turns: u32,
    pub goal_max_turns: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CliCommand {
    None,
    Compact,
    Skills,
    Skill { name: String, rest: String },
    Plan { rest: String },
    Init { yes: bool },
    Autocompact(Option<String>),
    Cost,
    Doctor { include_paths: bool },
    Goal { rest: String },
    Agent { rest: String },
    Rename { title: String },
    Pin { pinned: bool },
    Archive { archived: bool },
    Usage(String),
    Turn(String),
}

impl Default for App {
    fn default() -> Self {
        Self {
            running: false,
            turn_id: None,
            transcript: Vec::new(),
            input: String::new(),
            pending_approval: None,
            mode: "inferno".to_string(),
            permission: "forge".to_string(),
            turn_started: None,
            context_tokens: None,
            context_window: None,
            pending_question: None,
            todo_done: 0,
            todo_total: 0,
            transcript_scroll: 0,
            agent: None,
            goal_active: false,
            goal_turns: 0,
            goal_max_turns: 0,
        }
    }
}

impl App {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scroll_transcript_up(&mut self, lines: u16) {
        self.transcript_scroll = self.transcript_scroll.saturating_add(lines);
    }

    pub fn scroll_transcript_down(&mut self, lines: u16) {
        self.transcript_scroll = self.transcript_scroll.saturating_sub(lines);
    }

    pub fn apply(&mut self, event: &TurnEvent) {
        match event {
            TurnEvent::ThinkingDelta { text } => match self.transcript.last_mut() {
                Some(Block::Thinking(current)) => current.push_str(text),
                _ => self.transcript.push(Block::Thinking(text.clone())),
            },
            TurnEvent::TextDelta { text } => match self.transcript.last_mut() {
                Some(Block::Assistant(existing)) => existing.push_str(text),
                _ => self.transcript.push(Block::Assistant(text.clone())),
            },
            TurnEvent::ToolCall { tool, .. } => {
                self.transcript.push(Block::ToolCall { tool: tool.clone() });
            }
            TurnEvent::ToolResult { ok, content, .. } => {
                self.transcript.push(Block::ToolResult {
                    ok: *ok,
                    content: content.clone(),
                });
            }
            TurnEvent::FileChanged {
                path,
                diff,
                added,
                removed,
            } => {
                self.transcript.push(Block::Diff {
                    path: path.clone(),
                    diff: diff.clone(),
                    added: *added,
                    removed: *removed,
                });
            }
            TurnEvent::Subagent { .. } => {}
            TurnEvent::Hook {
                plugin,
                event,
                ok,
                output,
            } => {
                let detail = if output.is_empty() {
                    String::new()
                } else {
                    format!(": {output}")
                };
                self.transcript.push(Block::Notice(format!(
                    "{}/{event} ({}){detail}",
                    plugin,
                    if *ok { "ok" } else { "failed" }
                )));
            }
            TurnEvent::Usage { .. } => {}
            TurnEvent::GoalStatus {
                message,
                active,
                turns,
                max_turns,
            } => {
                self.goal_active = *active;
                self.goal_turns = *turns;
                self.goal_max_turns = *max_turns;
                self.transcript.push(Block::Notice(format!(
                    "{}: {message} ({turns}/{max_turns}){}",
                    apatracode_i18n::t("Goal"),
                    if *active { "" } else { " ✓" }
                )));
            }
            TurnEvent::Verification { commands } => {
                let passed = commands.iter().filter(|entry| entry.ok).count();
                let total = commands.len();
                self.transcript.push(Block::Notice(format!(
                    "{}: {passed}/{total} {}",
                    apatracode_i18n::t("Verification"),
                    apatracode_i18n::t("passed")
                )));
            }
            TurnEvent::ModelFallback { to, .. } => {
                self.transcript.push(Block::Notice(format!(
                    "{}: {to}",
                    apatracode_i18n::t("Model fallback")
                )));
            }
            TurnEvent::ContextCompacted {
                summary,
                tokens_before,
                tokens_after,
            } => {
                self.transcript.push(Block::Notice(format!(
                    "{}: {tokens_before} → {tokens_after} tokens — {summary}",
                    apatracode_i18n::t("Context compacted")
                )));
            }
            TurnEvent::TurnFinished { reason } => {
                self.running = false;
                self.turn_id = None;
                self.turn_started = None;
                let label = match reason {
                    TurnEnd::Completed => "Turn finished: Completed",
                    TurnEnd::Cancelled => "Turn finished: Cancelled",
                    TurnEnd::Error => "Turn finished: Error",
                };
                self.transcript
                    .push(Block::Notice(apatracode_i18n::t(label)));
            }
        }
    }

    pub fn cycle_permission(&mut self) -> String {
        let next = if self.permission == "guard" {
            "forge"
        } else {
            "guard"
        };
        self.permission = next.to_string();
        next.to_string()
    }

    pub fn set_permission(&mut self, preset: &str) {
        if matches!(preset, "guard" | "forge" | "blaze") {
            self.permission = preset.to_string();
        }
    }

    /// Splits a submitted input line into a typed command.
    pub fn command(&mut self) -> CliCommand {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return CliCommand::None;
        }
        self.input.clear();
        if text == "/compact" {
            CliCommand::Compact
        } else if text == "/skills" {
            CliCommand::Skills
        } else if let Some(rest) = text.strip_prefix("/plan")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            CliCommand::Plan {
                rest: rest.trim().to_string(),
            }
        } else if let Some(rest) = text.strip_prefix("/init")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            CliCommand::Init {
                yes: rest.trim() == "yes",
            }
        } else if let Some(rest) = text.strip_prefix("/autocompact")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let arg = rest.trim();
            CliCommand::Autocompact(if arg.is_empty() {
                None
            } else {
                Some(arg.to_string())
            })
        } else if text == "/cost" {
            CliCommand::Cost
        } else if let Some(rest) = text.strip_prefix("/doctor")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let arg = rest.trim();
            if arg.is_empty() || arg == "paths" || arg == "--paths" {
                CliCommand::Doctor {
                    include_paths: !arg.is_empty(),
                }
            } else {
                CliCommand::Usage("Use: /doctor [paths]".to_string())
            }
        } else if let Some(rest) = text.strip_prefix("/goal")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            CliCommand::Goal {
                rest: rest.trim().to_string(),
            }
        } else if let Some(rest) = text.strip_prefix("/agent")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            CliCommand::Agent {
                rest: rest.trim().to_string(),
            }
        } else if let Some(rest) = text.strip_prefix("/rename")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            CliCommand::Rename {
                title: rest.trim().to_string(),
            }
        } else if let Some(rest) = text.strip_prefix("/pin")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            match rest.trim() {
                "on" | "true" => CliCommand::Pin { pinned: true },
                "off" | "false" => CliCommand::Pin { pinned: false },
                _ => CliCommand::Usage("Use: /pin on|off".to_string()),
            }
        } else if let Some(rest) = text.strip_prefix("/archive")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            match rest.trim() {
                "on" | "true" => CliCommand::Archive { archived: true },
                "off" | "false" => CliCommand::Archive { archived: false },
                _ => CliCommand::Usage("Use: /archive on|off".to_string()),
            }
        } else if let Some(rest) = text.strip_prefix("/skill")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let rest = rest.trim_start();
            let (name, rest) = match rest.split_once(char::is_whitespace) {
                Some((name, rest)) => (name.to_string(), rest.trim_start().to_string()),
                None => (rest.to_string(), String::new()),
            };
            CliCommand::Skill { name, rest }
        } else {
            CliCommand::Turn(text)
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

    pub fn set_pending_question(&mut self, request: QuestionRequest) {
        self.pending_question = Some(request);
    }

    /// Answers the pending question with an option index, or None to skip.
    pub fn answer_question(&mut self, index: Option<usize>) -> Option<(String, Option<String>)> {
        let request = self.pending_question.as_ref()?;
        let answer = match index {
            Some(index) => Some(request.options.get(index)?.clone()),
            None => None,
        };
        let question_id = request.question_id.clone();
        self.pending_question = None;
        Some((question_id, answer))
    }

    pub fn recommended_question_index(&self) -> Option<usize> {
        let request = self.pending_question.as_ref()?;
        if let Some(recommended) = &request.recommended
            && let Some(index) = request
                .options
                .iter()
                .position(|option| option == recommended)
        {
            return Some(index);
        }
        (!request.options.is_empty()).then_some(0)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_cycles_guard_forge_blaze() {
        let mut app = App::new();
        assert_eq!(app.permission, "forge");
        assert_eq!(app.cycle_permission(), "guard");
        assert_eq!(app.cycle_permission(), "forge");
        assert_eq!(app.cycle_permission(), "guard");
        app.set_permission("blaze");
        assert_eq!(app.permission, "blaze");
    }

    #[test]
    fn slash_compact_is_a_command_not_a_prompt() {
        let mut app = App::new();
        app.input = "  /compact ".into();
        assert_eq!(app.command(), CliCommand::Compact);
        assert!(app.input.is_empty());
        app.input = "hello".into();
        assert_eq!(app.command(), CliCommand::Turn("hello".into()));
        assert_eq!(app.command(), CliCommand::None);
    }

    #[test]
    fn context_compacted_event_becomes_a_notice() {
        let mut app = App::new();
        app.apply(&TurnEvent::ContextCompacted {
            summary: "short".into(),
            tokens_before: 100,
            tokens_after: 20,
        });
        assert!(
            matches!(&app.transcript[0], Block::Notice(text) if text.contains("100 → 20") && text.contains("short"))
        );
    }

    #[test]
    fn file_changed_event_becomes_a_diff_block() {
        let mut app = App::new();
        app.apply(&TurnEvent::FileChanged {
            path: "src/lib.rs".into(),
            diff: "@@ -1 +1 @@\n-old\n+new".into(),
            added: 1,
            removed: 1,
        });
        match &app.transcript[0] {
            Block::Diff {
                path,
                diff,
                added,
                removed,
            } => {
                assert_eq!(path, "src/lib.rs");
                assert!(diff.contains("+new"));
                assert_eq!((*added, *removed), (1, 1));
            }
            other => panic!("expected diff block, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod skill_tests {
    use super::*;

    #[test]
    fn slash_skill_splits_name_and_rest() {
        let mut app = App::new();
        app.input = "/skill demo explain this".into();
        assert_eq!(
            app.command(),
            CliCommand::Skill {
                name: "demo".into(),
                rest: "explain this".into()
            }
        );
        app.input = "/skill demo".into();
        assert_eq!(
            app.command(),
            CliCommand::Skill {
                name: "demo".into(),
                rest: String::new()
            }
        );
        app.input = "/skilldemo".into();
        assert_eq!(app.command(), CliCommand::Turn("/skilldemo".into()));
        app.input = "/skill".into();
        assert_eq!(
            app.command(),
            CliCommand::Skill {
                name: String::new(),
                rest: String::new()
            }
        );
    }
}

#[cfg(test)]
mod command_tests {
    use super::*;

    fn parse(text: &str) -> CliCommand {
        let mut app = App::new();
        app.input = text.into();
        app.command()
    }

    #[test]
    fn slash_commands_parse() {
        assert_eq!(parse("/skills"), CliCommand::Skills);
        assert_eq!(
            parse("/plan fix tests"),
            CliCommand::Plan {
                rest: "fix tests".into()
            }
        );
        assert_eq!(parse("/init"), CliCommand::Init { yes: false });
        assert_eq!(parse("/init yes"), CliCommand::Init { yes: true });
        assert_eq!(
            parse("/autocompact 350K"),
            CliCommand::Autocompact(Some("350K".into()))
        );
        assert_eq!(
            parse("/autocompact default"),
            CliCommand::Autocompact(Some("default".into()))
        );
        assert_eq!(parse("/autocompact"), CliCommand::Autocompact(None));
        assert_eq!(parse("/cost"), CliCommand::Cost);
        assert_eq!(
            parse("/doctor"),
            CliCommand::Doctor {
                include_paths: false
            }
        );
        assert_eq!(
            parse("/doctor paths"),
            CliCommand::Doctor {
                include_paths: true
            }
        );
        assert_eq!(
            parse("/goal"),
            CliCommand::Goal {
                rest: String::new()
            }
        );
        assert_eq!(
            parse("/goal ship it | test -f x"),
            CliCommand::Goal {
                rest: "ship it | test -f x".into()
            }
        );
        assert_eq!(
            parse("/agent reviewer"),
            CliCommand::Agent {
                rest: "reviewer".into()
            }
        );
        assert_eq!(
            parse("/agent"),
            CliCommand::Agent {
                rest: String::new()
            }
        );
        assert_eq!(
            parse("/rename My task"),
            CliCommand::Rename {
                title: "My task".into()
            }
        );
        assert_eq!(
            parse("/rename"),
            CliCommand::Rename {
                title: String::new()
            }
        );
        assert_eq!(parse("/pin on"), CliCommand::Pin { pinned: true });
        assert_eq!(parse("/pin off"), CliCommand::Pin { pinned: false });
        assert_eq!(parse("/archive on"), CliCommand::Archive { archived: true });
        assert_eq!(parse("/pin"), CliCommand::Usage("Use: /pin on|off".into()));
        assert_eq!(parse("/planning"), CliCommand::Turn("/planning".into()));
    }
}

#[cfg(test)]
mod question_tests {
    use super::*;
    use apatracode_protocol::QuestionRequest;

    fn request() -> QuestionRequest {
        QuestionRequest {
            question_id: "q1".into(),
            session_id: "s1".into(),
            question: "Proceed?".into(),
            options: vec!["Yes".into(), "No".into()],
            recommended: Some("No".into()),
        }
    }

    #[test]
    fn question_answers_option_recommended_and_skip() {
        let mut app = App::new();
        app.set_pending_question(request());
        assert_eq!(app.recommended_question_index(), Some(1));
        assert_eq!(
            app.answer_question(Some(0)),
            Some(("q1".into(), Some("Yes".into())))
        );
        assert!(app.pending_question.is_none());

        app.set_pending_question(request());
        assert_eq!(
            app.answer_question(Some(1)),
            Some(("q1".into(), Some("No".into())))
        );

        app.set_pending_question(request());
        assert_eq!(app.answer_question(None), Some(("q1".into(), None)));
        assert_eq!(app.answer_question(Some(0)), None);

        app.set_pending_question(request());
        assert_eq!(
            app.answer_question(Some(9)),
            None,
            "out of range keeps pending"
        );
        assert!(app.pending_question.is_some());
    }

    #[test]
    fn transcript_scroll_moves_up_and_clamps_at_bottom() {
        let mut app = App::new();
        app.scroll_transcript_down(5);
        assert_eq!(app.transcript_scroll, 0);
        app.scroll_transcript_up(10);
        app.scroll_transcript_up(10);
        assert_eq!(app.transcript_scroll, 20);
        app.scroll_transcript_down(15);
        assert_eq!(app.transcript_scroll, 5);
        app.scroll_transcript_down(50);
        assert_eq!(app.transcript_scroll, 0);
    }
}
