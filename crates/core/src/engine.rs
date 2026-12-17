//! The engine turn loop.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use apatracode_protocol::{TurnEnd, TurnEvent};
use apatracode_providers::{
    Message, Provider, ProviderEvent, ProviderRequest, ToolCall, ToolSchema,
};
use apatracode_tools::Registry;
use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::session::{Record, Session, SessionStore, StoreError};

pub const MAX_STEPS: usize = 25;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("session `{0}` is not open in this engine")]
    UnknownSession(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub struct Engine {
    provider: Arc<dyn Provider>,
    tools: Arc<Registry>,
    store: SessionStore,
    model: String,
    sessions: HashMap<String, Session>,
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
            sessions: HashMap::new(),
        }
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

    async fn run_on(
        &self,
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

            let request = ProviderRequest {
                model: self.model.clone(),
                messages: session.messages.clone(),
                tools: self
                    .tools
                    .specs()
                    .into_iter()
                    .map(|spec| ToolSchema {
                        name: spec.id.to_string(),
                        description: spec.description.to_string(),
                        parameters: spec.parameters,
                    })
                    .collect(),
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
                let (ok, content) = match self.tools.get(&call.name) {
                    Some(tool) => match tool.execute(call.arguments.clone(), &session.cwd).await {
                        Ok(output) => (true, output.content),
                        Err(err) => (false, err.to_string()),
                    },
                    None => (false, format!("unknown tool `{}`", call.name)),
                };
                let _ = events.send(TurnEvent::ToolResult {
                    call_id: call.id.clone(),
                    ok,
                    content: content.clone(),
                });
                let result = Message::tool(call.id.clone(), content);
                session.messages.push(result.clone());
                self.persist(&session_id, &result)?;
            }
        }

        self.end_turn(&session_id, &turn_id, TurnEnd::Error, events)
    }
}
