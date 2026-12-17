//! The engine turn loop.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEnd, TurnEvent};
use apatracode_providers::{
    Message, Provider, ProviderEvent, ProviderRequest, ToolCall, ToolSchema,
};
use apatracode_tools::{Registry, Risk};
use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::session::{Record, Session, SessionStore, SessionSummary, StoreError};

pub const MAX_STEPS: usize = 25;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("session `{0}` is not open in this engine")]
    UnknownSession(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Build,
    Plan,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Mode> {
        match value {
            "build" => Some(Mode::Build),
            "plan" => Some(Mode::Plan),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Build => "build",
            Mode::Plan => "plan",
        }
    }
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
        Self {
            provider,
            tools,
            store,
            model,
            approver: Arc::new(DenyAll),
            sessions: HashMap::new(),
            modes: HashMap::new(),
            allowlists: HashMap::new(),
        }
    }

    pub fn with_approver(mut self, approver: Arc<dyn Approver>) -> Self {
        self.approver = approver;
        self
    }

    pub fn store(&self) -> &SessionStore {
        &self.store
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
        self.modes.get(session_id).copied().unwrap_or(Mode::Build)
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

        if ctx.mode == Mode::Plan && spec.risk == Risk::Write {
            return Ok(Some((
                false,
                format!("`{}` is not available in plan mode", spec.id),
                None,
            )));
        }

        if spec.risk != Risk::Read && !self.is_allowed(ctx.session_id, spec.id) {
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
                Some(TurnEvent::FileChanged { path, diff, added, removed })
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

        for _ in 0..MAX_STEPS {
            if cancel.is_cancelled() {
                return self.end_turn(&session_id, &turn_id, TurnEnd::Cancelled, events);
            }

            let mode = self.mode(&session_id);
            let tools: Vec<ToolSchema> = self
                .tools
                .specs()
                .into_iter()
                .filter(|spec| !(mode == Mode::Plan && spec.risk == Risk::Write))
                .map(|spec| ToolSchema {
                    name: spec.id.to_string(),
                    description: spec.description.to_string(),
                    parameters: spec.parameters,
                })
                .collect();
            let request = ProviderRequest {
                model: self.model.clone(),
                messages: session.messages.clone(),
                tools,
            };
            let mut stream = self.provider.stream(request);
            let mut assistant_text = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut provider_failed = false;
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
                            Some(Err(_)) => {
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
