//! The engine turn loop.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use apatracode_config::{PermissionEffect, PermissionPreset};
use apatracode_mcp::McpManager;
use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEnd, TurnEvent};
use apatracode_providers::{
    Message, Provider, ProviderEvent, ProviderRequest, Role, ToolCall, ToolSchema,
};
use apatracode_tools::{Registry, Risk};
use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::config_state::ConfigState;
use crate::session::{
    Record, Session, SessionStore, SessionSummary, StoreError, compaction_message,
};

pub const MAX_STEPS: usize = 25;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("session `{0}` is not open in this engine")]
    UnknownSession(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("compaction failed: {0}")]
    Compaction(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    Spark,
    #[default]
    Inferno,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Mode> {
        match value {
            "spark" => Some(Mode::Spark),
            "inferno" => Some(Mode::Inferno),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Spark => "spark",
            Mode::Inferno => "inferno",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionInfo {
    pub summary: String,
    pub tokens_before: u32,
    pub tokens_after: u32,
}

#[async_trait::async_trait]
pub trait Approver: Send + Sync {
    async fn approve(&self, request: ApprovalRequest) -> ApprovalDecision;
}

/// Default approver: every write or command is denied until a client can ask.
pub struct DenyAll;

#[async_trait::async_trait]
impl Approver for DenyAll {
    async fn approve(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Deny
    }
}

pub struct Engine {
    provider: Arc<dyn Provider>,
    tools: Arc<Registry>,
    store: SessionStore,
    model: String,
    approver: Arc<dyn Approver>,
    sessions: HashMap<String, Session>,
    modes: HashMap<String, Mode>,
    allowlists: HashMap<String, HashSet<String>>,
    config: ConfigState,
    permissions: HashMap<String, PermissionPreset>,
    mcp: Arc<McpManager>,
    autocompact: HashMap<String, Option<u32>>,
}

struct CallContext<'a> {
    session_id: &'a str,
    cwd: &'a Path,
    mode: Mode,
    cancel: &'a CancellationToken,
    turn_id: &'a str,
}

impl Engine {
    pub fn new(
        provider: Arc<dyn Provider>,
        tools: Arc<Registry>,
        store: SessionStore,
        model: String,
    ) -> Self {
        let mcp = Arc::new(McpManager::new(tools.clone()));
        Self {
            provider,
            tools,
            store,
            model,
            approver: Arc::new(DenyAll),
            sessions: HashMap::new(),
            modes: HashMap::new(),
            allowlists: HashMap::new(),
            config: ConfigState::default(),
            permissions: HashMap::new(),
            mcp,
            autocompact: HashMap::new(),
        }
    }

    pub fn with_approver(mut self, approver: Arc<dyn Approver>) -> Self {
        self.approver = approver;
        self
    }

    pub fn with_config(mut self, config: ConfigState) -> Self {
        self.config = config;
        self
    }

    pub fn with_mcp(mut self, mcp: Arc<McpManager>) -> Self {
        self.mcp = mcp;
        self
    }

    pub fn mcp(&self) -> &Arc<McpManager> {
        &self.mcp
    }

    pub fn config_state(&self) -> &ConfigState {
        &self.config
    }

    pub fn config_state_mut(&mut self) -> &mut ConfigState {
        &mut self.config
    }

    pub fn set_permission(
        &mut self,
        session_id: &str,
        preset: PermissionPreset,
    ) -> Result<(), EngineError> {
        if !self.sessions.contains_key(session_id) {
            return Err(EngineError::UnknownSession(session_id.to_string()));
        }
        self.permissions.insert(session_id.to_string(), preset);
        Ok(())
    }

    pub fn permission(&self, session_id: &str) -> PermissionPreset {
        self.permissions
            .get(session_id)
            .copied()
            .unwrap_or(self.config.config.permission)
    }

    pub fn store(&self) -> &SessionStore {
        &self.store
    }

    pub fn tool_specs(&self) -> Vec<apatracode_tools::ToolSpec> {
        self.tools.specs()
    }

    pub fn new_session(&mut self, cwd: &Path) -> Result<String, EngineError> {
        let session = self.store.create(cwd)?;
        let id = session.id.clone();
        self.sessions.insert(id.clone(), session);
        Ok(id)
    }

    pub fn has_session(&self, id: &str) -> bool {
        self.sessions.contains_key(id)
    }

    pub fn resume_session(&mut self, id: &str) -> Result<Session, EngineError> {
        let session = self.store.load(id)?;
        self.sessions.insert(id.to_string(), session.clone());
        Ok(session)
    }

    pub fn resume_latest(&mut self, cwd: &Path) -> Result<Option<Session>, EngineError> {
        let latest = self.store.latest_for_cwd(cwd);
        if let Some(session) = &latest {
            self.sessions.insert(session.id.clone(), session.clone());
        }
        Ok(latest)
    }

    pub fn set_mode(&mut self, session_id: &str, mode: Mode) -> Result<(), EngineError> {
        if !self.sessions.contains_key(session_id) {
            return Err(EngineError::UnknownSession(session_id.to_string()));
        }
        self.modes.insert(session_id.to_string(), mode);
        Ok(())
    }

    pub fn mode(&self, session_id: &str) -> Mode {
        self.modes.get(session_id).copied().unwrap_or_default()
    }

    fn is_allowed(&self, session_id: &str, tool: &str) -> bool {
        self.allowlists
            .get(session_id)
            .is_some_and(|allowed| allowed.contains(tool))
    }

    pub fn list_sessions(&self, cwd: &Path) -> Vec<SessionSummary> {
        self.store.list_for_cwd(cwd)
    }

    /// Runs a read-only tool on demand for a client panel (Files, Find).
    pub async fn call_read_tool(
        &self,
        session_id: &str,
        tool_id: &str,
        arguments: serde_json::Value,
    ) -> Result<Result<String, String>, EngineError> {
        let Some(session) = self.sessions.get(session_id) else {
            return Err(EngineError::UnknownSession(session_id.to_string()));
        };
        let Some(tool) = self.tools.get(tool_id) else {
            return Ok(Err(format!("unknown tool `{tool_id}`")));
        };
        if tool.spec().risk != Risk::Read {
            return Ok(Err("not allowed via tool/call".to_string()));
        }
        match tool.execute(arguments, &session.cwd).await {
            Ok(output) => Ok(Ok(output.content)),
            Err(err) => Ok(Err(err.to_string())),
        }
    }

    fn persist(&self, session_id: &str, message: &Message) -> Result<(), EngineError> {
        self.store.append(
            session_id,
            Record::Message {
                role: message.role.clone(),
                content: message.content.clone(),
                tool_calls: message.tool_calls.clone(),
                tool_call_id: message.tool_call_id.clone(),
            },
        )?;
        Ok(())
    }

    fn end_turn(
        &self,
        session_id: &str,
        turn_id: &str,
        reason: TurnEnd,
        events: &UnboundedSender<TurnEvent>,
    ) -> Result<(), EngineError> {
        self.store.append(
            session_id,
            Record::TurnEnd {
                turn_id: turn_id.to_string(),
                reason: reason.clone(),
            },
        )?;
        let _ = events.send(TurnEvent::TurnFinished { reason });
        Ok(())
    }

    pub async fn run_turn(
        &mut self,
        session_id: &str,
        prompt: String,
        events: UnboundedSender<TurnEvent>,
        cancel: CancellationToken,
    ) -> Result<(), EngineError> {
        let mut session = self
            .sessions
            .remove(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let result = self.run_on(&mut session, prompt, &events, &cancel).await;
        self.sessions.insert(session.id.clone(), session);
        result
    }

    pub fn set_autocompact(
        &mut self,
        session_id: &str,
        tokens: Option<u32>,
    ) -> Result<(), EngineError> {
        if !self.sessions.contains_key(session_id) {
            return Err(EngineError::UnknownSession(session_id.to_string()));
        }
        self.autocompact.insert(session_id.to_string(), tokens);
        Ok(())
    }

    pub fn autocompact(&self, session_id: &str) -> Option<u32> {
        self.autocompact.get(session_id).copied().flatten()
    }

    /// Estimated context usage for the session (no billed usage tracking yet).
    pub fn session_cost(&self, session_id: &str) -> Result<(u32, u32, usize), EngineError> {
        let session = self
            .sessions
            .get(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        Ok((
            estimate_tokens(&session.messages),
            self.config.config.context_window(&self.model),
            session.messages.len(),
        ))
    }

    /// Runs compaction on demand for a session.
    pub async fn compact(&mut self, session_id: &str) -> Result<CompactionInfo, EngineError> {
        let mut session = self
            .sessions
            .remove(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let result = self.compact_session_data(&mut session).await;
        self.sessions.insert(session.id.clone(), session);
        result
    }

    async fn compact_session_data(
        &self,
        session: &mut Session,
    ) -> Result<CompactionInfo, EngineError> {
        let messages = session.messages.clone();
        let tokens_before = estimate_tokens(&messages);
        let summary = self.summarize_messages(&messages).await?;
        let keep_tokens = self.config.config.compaction.keep_tokens as usize;
        let mut tail = Vec::new();
        let mut tail_tokens = 0usize;
        for message in messages.iter().rev() {
            let tokens = message_tokens(message) as usize;
            if !tail.is_empty() && tail_tokens + tokens > keep_tokens {
                break;
            }
            tail_tokens += tokens;
            tail.push(message.clone());
        }
        tail.reverse();
        let up_to = messages.len().saturating_sub(tail.len());
        let mut effective = vec![compaction_message(&summary)];
        effective.extend(tail);
        let tokens_after = estimate_tokens(&effective);
        self.store.append(
            &session.id,
            Record::Compaction {
                summary: summary.clone(),
                up_to,
                tokens_before,
            },
        )?;
        session.messages = effective;
        Ok(CompactionInfo {
            summary,
            tokens_before,
            tokens_after,
        })
    }

    async fn summarize_messages(&self, messages: &[Message]) -> Result<String, EngineError> {
        let mut transcript = String::new();
        for message in messages {
            let role = match message.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
            };
            transcript.push_str(&format!("{role}: {}\n", message.content));
            for call in &message.tool_calls {
                transcript.push_str(&format!("tool_call {} {}\n", call.name, call.arguments));
            }
        }
        let prompt = format!(
            "Summarize this conversation concisely for continuing the work. Keep decisions, files touched, commands run, and open tasks.\n\n{transcript}"
        );
        let request = ProviderRequest {
            model: self.model.clone(),
            messages: vec![Message::user(prompt)],
            tools: Vec::new(),
        };
        let mut stream = self.provider.stream(request);
        let mut summary = String::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(ProviderEvent::TextDelta(text)) => summary.push_str(&text),
                Ok(_) => {}
                Err(error) => return Err(EngineError::Compaction(error.to_string())),
            }
        }
        let summary = summary.trim();
        Ok(if summary.is_empty() {
            "(empty summary)".to_string()
        } else {
            summary.to_string()
        })
    }

    fn permission_rule(&self, risk: Risk, resource: &str) -> Option<PermissionEffect> {
        let action = match risk {
            Risk::Read => "read",
            Risk::Write => "edit",
            Risk::Execute => "shell",
        };
        self.config
            .config
            .permission_rules
            .iter()
            .rfind(|rule| rule.action == action && rule_matches(resource, &rule.resource))
            .map(|rule| rule.effect)
    }

    async fn call_tool(
        &mut self,
        call: &ToolCall,
        ctx: &CallContext<'_>,
        events: &UnboundedSender<TurnEvent>,
    ) -> Result<Option<(bool, String, Option<TurnEvent>)>, EngineError> {
        let Some(tool) = self.tools.get(&call.name) else {
            return Ok(Some((false, format!("unknown tool `{}`", call.name), None)));
        };
        let spec = tool.spec();

        if ctx.mode == Mode::Spark && spec.risk == Risk::Write {
            return Ok(Some((
                false,
                format!("`{}` is not available in spark mode", spec.id),
                None,
            )));
        }

        let resource = tool_resource(call);
        let rule = self.permission_rule(spec.risk, &resource);
        if matches!(rule, Some(PermissionEffect::Deny)) {
            return Ok(Some((
                false,
                "Denied by permission rules".to_string(),
                None,
            )));
        }
        let default_auto = matches!(
            (self.permission(ctx.session_id), spec.risk),
            (_, Risk::Read) | (PermissionPreset::Blaze, _) | (PermissionPreset::Forge, Risk::Write)
        );
        let ask = match rule {
            Some(PermissionEffect::Allow) => false,
            Some(PermissionEffect::Ask) => true,
            _ => !default_auto,
        };

        if ask && !self.is_allowed(ctx.session_id, spec.id) {
            let request = ApprovalRequest {
                approval_id: uuid::Uuid::new_v4().to_string(),
                session_id: ctx.session_id.to_string(),
                tool: spec.id.to_string(),
                risk: match spec.risk {
                    Risk::Read => "read",
                    Risk::Write => "write",
                    Risk::Execute => "execute",
                }
                .to_string(),
                summary: tool.summary(&call.arguments),
                diff: tool.preview(&call.arguments, ctx.cwd),
            };
            let approver = self.approver.clone();
            let decision = tokio::select! {
                decision = approver.approve(request) => decision,
                _ = ctx.cancel.cancelled() => {
                    self.end_turn(ctx.session_id, ctx.turn_id, TurnEnd::Cancelled, events)?;
                    return Ok(None);
                }
            };
            match decision {
                ApprovalDecision::Deny => {
                    return Ok(Some((false, "Denied by the user.".to_string(), None)));
                }
                ApprovalDecision::AllowSession => {
                    self.allowlists
                        .entry(ctx.session_id.to_string())
                        .or_default()
                        .insert(spec.id.to_string());
                }
                ApprovalDecision::AllowOnce => {}
            }
        }

        let preview_before_write = if spec.risk == Risk::Write {
            tool.preview(&call.arguments, ctx.cwd)
        } else {
            None
        };
        let outcome = match tool.execute(call.arguments.clone(), ctx.cwd).await {
            Ok(output) => (true, output.content),
            Err(err) => (false, err.to_string()),
        };
        let change = if outcome.0 {
            preview_before_write.and_then(|diff| {
                let path = call.arguments["path"].as_str()?.to_string();
                let (added, removed) = diff_counts(&diff);
                Some(TurnEvent::FileChanged {
                    path,
                    diff,
                    added,
                    removed,
                })
            })
        } else {
            None
        };
        Ok(Some((outcome.0, outcome.1, change)))
    }

    async fn run_on(
        &mut self,
        session: &mut Session,
        prompt: String,
        events: &UnboundedSender<TurnEvent>,
        cancel: &CancellationToken,
    ) -> Result<(), EngineError> {
        let session_id = session.id.clone();
        let turn_id = uuid::Uuid::new_v4().to_string();

        let user = Message::user(prompt);
        session.messages.push(user.clone());
        self.persist(&session_id, &user)?;

        if cancel.is_cancelled() {
            return self.end_turn(&session_id, &turn_id, TurnEnd::Cancelled, events);
        }

        let mut context_retry_used = false;
        for _ in 0..MAX_STEPS {
            if cancel.is_cancelled() {
                return self.end_turn(&session_id, &turn_id, TurnEnd::Cancelled, events);
            }

            let mode = self.mode(&session_id);
            let tools: Vec<ToolSchema> = self
                .tools
                .specs()
                .into_iter()
                .filter(|spec| !(mode == Mode::Spark && spec.risk == Risk::Write))
                .map(|spec| ToolSchema {
                    name: spec.id.to_string(),
                    description: spec.description.to_string(),
                    parameters: spec.parameters,
                })
                .collect();
            let window = self.config.config.context_window(&self.model) as usize;
            let trigger_percent = self.config.config.compaction.trigger_percent as usize;
            let estimate = estimate_tokens(&session.messages) as usize;
            let auto_trigger = match self.autocompact(&session_id) {
                Some(limit) => estimate >= limit as usize,
                None => {
                    self.config.config.compaction.auto
                        && trigger_percent > 0
                        && estimate * 100 >= window * trigger_percent
                }
            };
            if auto_trigger {
                let info = self.compact_session_data(session).await?;
                let _ = events.send(TurnEvent::ContextCompacted {
                    summary: info.summary,
                    tokens_before: info.tokens_before,
                    tokens_after: info.tokens_after,
                });
            }
            let request = ProviderRequest {
                model: self.model.clone(),
                messages: session.messages.clone(),
                tools,
            };
            let mut stream = self.provider.stream(request);
            let mut assistant_text = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut provider_failed = false;
            let mut provider_error = String::new();
            let mut cancelled = false;

            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        cancelled = true;
                        break;
                    }
                    item = stream.next() => {
                        match item {
                            None => break,
                            Some(Ok(ProviderEvent::TextDelta(text))) => {
                                assistant_text.push_str(&text);
                                let _ = events.send(TurnEvent::TextDelta { text });
                            }
                            Some(Ok(ProviderEvent::ToolCall { id, name, arguments })) => {
                                let _ = events.send(TurnEvent::ToolCall {
                                    call_id: id.clone(),
                                    tool: name.clone(),
                                    arguments: arguments.clone(),
                                });
                                tool_calls.push(ToolCall { id, name, arguments });
                            }
                            Some(Ok(ProviderEvent::Finished { .. })) => break,
                            Some(Err(error)) => {
                                provider_error = error.to_string();
                                provider_failed = true;
                                break;
                            }
                        }
                    }
                }
            }

            if cancelled {
                if !assistant_text.is_empty() {
                    let partial = Message::assistant(assistant_text);
                    session.messages.push(partial.clone());
                    self.persist(&session_id, &partial)?;
                }
                return self.end_turn(&session_id, &turn_id, TurnEnd::Cancelled, events);
            }

            if provider_failed {
                let lower = provider_error.to_ascii_lowercase();
                let context_error = ["context", "too long", "maximum", "length", "token limit"]
                    .iter()
                    .any(|needle| lower.contains(needle));
                if !context_retry_used && context_error {
                    context_retry_used = true;
                    let info = self.compact_session_data(session).await?;
                    let _ = events.send(TurnEvent::ContextCompacted {
                        summary: info.summary,
                        tokens_before: info.tokens_before,
                        tokens_after: info.tokens_after,
                    });
                    continue;
                }
                return self.end_turn(&session_id, &turn_id, TurnEnd::Error, events);
            }

            if tool_calls.is_empty() {
                if !assistant_text.is_empty() {
                    let reply = Message::assistant(assistant_text);
                    session.messages.push(reply.clone());
                    self.persist(&session_id, &reply)?;
                }
                return self.end_turn(&session_id, &turn_id, TurnEnd::Completed, events);
            }

            let assistant = Message::assistant_tool_calls(tool_calls.clone(), assistant_text);
            session.messages.push(assistant.clone());
            self.persist(&session_id, &assistant)?;

            for call in &tool_calls {
                let ctx = CallContext {
                    session_id: &session_id,
                    cwd: &session.cwd,
                    mode,
                    cancel,
                    turn_id: &turn_id,
                };
                let outcome = self.call_tool(call, &ctx, events).await?;
                let Some((ok, content, change)) = outcome else {
                    return Ok(());
                };
                let _ = events.send(TurnEvent::ToolResult {
                    call_id: call.id.clone(),
                    ok,
                    content: content.clone(),
                });
                let result = Message::tool(call.id.clone(), content);
                session.messages.push(result.clone());
                self.persist(&session_id, &result)?;
                if let Some(change) = change {
                    let _ = events.send(change);
                }
            }
        }

        self.end_turn(&session_id, &turn_id, TurnEnd::Error, events)
    }
}

fn diff_counts(diff: &str) -> (u32, u32) {
    let mut added = 0;
    let mut removed = 0;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++ ") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            removed += 1;
        }
    }
    (added, removed)
}

fn message_tokens(message: &Message) -> u32 {
    let mut chars = message.content.chars().count();
    for call in &message.tool_calls {
        chars += call.name.chars().count() + call.arguments.to_string().chars().count();
    }
    (chars / 4).max(1) as u32
}

fn estimate_tokens(messages: &[Message]) -> u32 {
    messages.iter().map(message_tokens).sum()
}

fn tool_resource(call: &ToolCall) -> String {
    if let Some(path) = call.arguments.get("path").and_then(|value| value.as_str()) {
        return path.to_string();
    }
    if let Some(command) = call
        .arguments
        .get("command")
        .and_then(|value| value.as_str())
    {
        return command.to_string();
    }
    call.arguments.to_string()
}

fn rule_matches(resource: &str, pattern: &str) -> bool {
    if pattern.contains('*') || pattern.contains('?') {
        glob_match(resource, pattern)
    } else {
        resource == pattern || (!pattern.is_empty() && resource.starts_with(pattern))
    }
}

fn glob_match(text: &str, pattern: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star_pos) = star {
            pi = star_pos + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}
