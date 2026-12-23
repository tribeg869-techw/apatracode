//! The engine turn loop.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use apatracode_config::{PermissionEffect, PermissionPreset, SteeringMode, ToolFilter};
use apatracode_mcp::McpManager;
use apatracode_protocol::{
    ApprovalDecision, ApprovalRequest, QuestionRequest, TurnEnd, TurnEvent, VerificationEntry,
};
use apatracode_providers::{
    Message, Provider, ProviderEvent, ProviderRequest, Role, ToolCall, ToolSchema,
};
use apatracode_tools::{Registry, Risk};
use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::automation::{Automation, AutomationSchedule, AutomationStore};
use crate::config_state::ConfigState;
use crate::session::{
    QueuedMessage, Record, Session, SessionStore, SessionSummary, StoreError, compaction_message,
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
    #[error("config error: {0}")]
    Config(String),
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

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionCost {
    pub context_tokens: u32,
    pub context_window: u32,
    pub messages: usize,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cached_tokens: u32,
    pub cost_usd: Option<f64>,
    pub tools_tokens: u32,
    pub summary_tokens: u32,
    pub estimated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalState {
    pub goal: String,
    pub check_command: String,
    pub max_turns: u32,
    pub turns: u32,
    pub max_budget_tokens: Option<u32>,
    pub active: bool,
}

#[derive(Default)]
struct AttemptResult {
    text: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<(u32, u32, u32)>,
    error: Option<String>,
    cancelled: bool,
    emitted_any: bool,
}

#[derive(Clone)]
struct AttemptTarget {
    provider_id: String,
    model: String,
    provider: Arc<dyn Provider>,
}

struct AttemptInput<'a> {
    messages: &'a [Message],
    tools: &'a [ToolSchema],
    events: &'a UnboundedSender<TurnEvent>,
    cancel: &'a CancellationToken,
    system: &'a Option<String>,
}

struct ProviderLog<'a> {
    session_id: &'a str,
    turn_id: &'a str,
    provider_id: &'a str,
    model: &'a str,
    action: &'a str,
    attempt: usize,
    duration_ms: u64,
    error: Option<&'a str>,
    messages: &'a [Message],
    tools: &'a [ToolSchema],
}

#[async_trait::async_trait]
pub trait Approver: Send + Sync {
    async fn approve(&self, request: ApprovalRequest) -> ApprovalDecision;
}

#[async_trait::async_trait]
pub trait Asker: Send + Sync {
    async fn ask(&self, request: QuestionRequest) -> Option<String>;
}

pub struct AutoAsker;

#[async_trait::async_trait]
impl Asker for AutoAsker {
    async fn ask(&self, request: QuestionRequest) -> Option<String> {
        request
            .recommended
            .or_else(|| request.options.first().cloned())
    }
}

/// Default approver: every write or command is denied until a client can ask.
pub struct DenyAll;

#[async_trait::async_trait]
impl Approver for DenyAll {
    async fn approve(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Deny
    }
}

type PreparedReadTool = (Arc<dyn apatracode_tools::Tool>, std::path::PathBuf);
type PendingApproval = (ApprovalRequest, Arc<dyn Approver>);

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
    usage: HashMap<String, SessionUsage>,
    asker: Arc<dyn Asker>,
    automations: AutomationStore,
    goals: HashMap<String, GoalState>,
    subagent_cancels: Arc<tokio::sync::Mutex<HashMap<String, CancellationToken>>>,
    session_locks: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

struct CallContext<'a> {
    session_id: &'a str,
    cwd: &'a Path,
    mode: Mode,
    cancel: &'a CancellationToken,
    turn_id: &'a str,
    agent: Option<&'a str>,
}

/// Cancels one subagent token stored under `call_id:index`.
pub async fn cancel_subagent_token(
    cancellers: &tokio::sync::Mutex<HashMap<String, CancellationToken>>,
    call_id: &str,
    index: u32,
) -> bool {
    let key = format!("{call_id}:{index}");
    let guard = cancellers.lock().await;
    if let Some(token) = guard.get(&key) {
        token.cancel();
        true
    } else {
        false
    }
}

fn network_is_metered() -> bool {
    std::env::var("APATRACODE_METERED").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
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
            usage: HashMap::new(),
            asker: Arc::new(AutoAsker),
            automations: AutomationStore::default(),
            goals: HashMap::new(),
            subagent_cancels: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            session_locks: HashMap::new(),
        }
    }

    /// Returns the per-session mutex used to serialize turns/compaction on a single session
    /// without blocking unrelated sessions or RPCs.
    pub fn session_lock(&mut self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.session_locks
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn with_approver(mut self, approver: Arc<dyn Approver>) -> Self {
        self.approver = approver;
        self
    }

    pub fn with_asker(mut self, asker: Arc<dyn Asker>) -> Self {
        self.asker = asker;
        self
    }

    /// Cancels one running subagent by its tool call id and task index.
    pub async fn cancel_subagent(&self, call_id: &str, index: u32) -> bool {
        cancel_subagent_token(&self.subagent_cancels, call_id, index).await
    }

    /// Shared cancel map so a client can cancel a subagent while a turn holds the engine lock.
    pub fn subagent_cancel_handle(
        &self,
    ) -> Arc<tokio::sync::Mutex<HashMap<String, CancellationToken>>> {
        self.subagent_cancels.clone()
    }

    pub fn set_pinned(&mut self, session_id: &str, pinned: bool) -> Result<(), EngineError> {
        if !self.sessions.contains_key(session_id) {
            return Err(EngineError::UnknownSession(session_id.to_string()));
        }
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.pinned = pinned;
        }
        self.store.append(session_id, Record::Pin { pinned })?;
        Ok(())
    }

    /// Renames a session (trimmed, at most 120 chars); `None` or blank clears the title.
    pub fn rename_session(
        &mut self,
        session_id: &str,
        title: Option<String>,
    ) -> Result<Option<String>, EngineError> {
        let title = match title {
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.chars().count() > 120 {
                    return Err(EngineError::Config(
                        "session title must be at most 120 characters".into(),
                    ));
                }
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            None => None,
        };
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        session.title = title.clone();
        self.store.append(
            session_id,
            Record::Title {
                title: title.clone(),
            },
        )?;
        Ok(title)
    }

    /// Marks a session archived; archived sessions are hidden from lists and latest lookup.
    pub fn archive_session(&mut self, session_id: &str, archived: bool) -> Result<(), EngineError> {
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        session.archived = archived;
        self.store
            .append(session_id, Record::Archived { archived })?;
        Ok(())
    }

    /// Searches session titles, previews and message contents; archived sessions are skipped.
    pub fn search_sessions(&self, cwd: &Path, query: &str) -> Vec<SessionSummary> {
        let needle = query.trim().to_lowercase();
        let summaries = self.store.list_for_cwd(cwd);
        summaries
            .into_iter()
            .filter(|summary| {
                if summary.archived {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                if summary.preview.to_lowercase().contains(&needle)
                    || summary
                        .title
                        .as_deref()
                        .is_some_and(|title| title.to_lowercase().contains(&needle))
                {
                    return true;
                }
                self.store.load(&summary.session_id).is_ok_and(|session| {
                    session
                        .messages
                        .iter()
                        .any(|message| message.content.to_lowercase().contains(&needle))
                })
            })
            .collect()
    }

    /// Sets the agent profile for one session; `None` falls back to `defaultAgent`.
    pub fn set_agent(
        &mut self,
        session_id: &str,
        agent: Option<String>,
    ) -> Result<Option<String>, EngineError> {
        if let Some(name) = &agent
            && !self.config.config.agents.contains_key(name)
        {
            return Err(EngineError::Config(format!("unknown agent `{name}`")));
        }
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        session.agent = agent.clone();
        self.store.append(
            session_id,
            Record::Agent {
                name: agent.clone(),
            },
        )?;
        Ok(agent)
    }

    pub fn fork_session(
        &mut self,
        session_id: &str,
        up_to: Option<usize>,
    ) -> Result<Session, EngineError> {
        let source = self
            .sessions
            .get(session_id)
            .cloned()
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let mut fork = self.store.create(&source.cwd)?;
        if let Some(agent) = &source.agent {
            self.store.append(
                &fork.id,
                Record::Agent {
                    name: Some(agent.clone()),
                },
            )?;
            fork.agent = Some(agent.clone());
        }
        let count = up_to
            .unwrap_or(source.messages.len())
            .min(source.messages.len());
        for message in source.messages.iter().take(count) {
            self.store.append(
                &fork.id,
                Record::Message {
                    role: message.role.clone(),
                    content: message.content.clone(),
                    tool_calls: message.tool_calls.clone(),
                    tool_call_id: message.tool_call_id.clone(),
                },
            )?;
            fork.messages.push(message.clone());
        }
        self.sessions.insert(fork.id.clone(), fork.clone());
        Ok(fork)
    }

    pub fn enqueue(
        &mut self,
        session_id: &str,
        content: &str,
    ) -> Result<QueuedMessage, EngineError> {
        let content = content.trim().to_string();
        if content.is_empty() {
            return Err(EngineError::Config(
                "queued message must not be empty".into(),
            ));
        }
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let item = QueuedMessage {
            id: uuid::Uuid::new_v4().to_string(),
            content,
        };
        session.queue.push(item.clone());
        self.store.append(
            session_id,
            Record::QueueAdd {
                id: item.id.clone(),
                content: item.content.clone(),
            },
        )?;
        Ok(item)
    }

    pub fn queued(&self, session_id: &str) -> Result<Vec<QueuedMessage>, EngineError> {
        self.sessions
            .get(session_id)
            .map(|session| session.queue.clone())
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))
    }

    pub fn remove_queued(&mut self, session_id: &str, id: &str) -> Result<bool, EngineError> {
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let before = session.queue.len();
        session.queue.retain(|item| item.id != id);
        let removed = session.queue.len() != before;
        if removed {
            self.store
                .append(session_id, Record::QueueRemove { id: id.to_string() })?;
        }
        Ok(removed)
    }

    /// Replaces the text of one queued message.
    pub fn update_queued(
        &mut self,
        session_id: &str,
        id: &str,
        content: &str,
    ) -> Result<QueuedMessage, EngineError> {
        let content = content.trim();
        if content.is_empty() {
            return Err(EngineError::Config(
                "queued message must not be empty".into(),
            ));
        }
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let item = session
            .queue
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| EngineError::Config(format!("unknown queued message `{id}`")))?;
        item.content = content.to_string();
        let updated = item.clone();
        self.store.append(
            session_id,
            Record::QueueUpdate {
                id: updated.id.clone(),
                content: updated.content.clone(),
            },
        )?;
        Ok(updated)
    }

    /// Reorders the queue; `ids` must list every queued message exactly once.
    pub fn reorder_queued(
        &mut self,
        session_id: &str,
        ids: &[String],
    ) -> Result<Vec<QueuedMessage>, EngineError> {
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        if ids.len() != session.queue.len() {
            return Err(EngineError::Config(
                "reorder must list every queued message once".into(),
            ));
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for id in ids {
            if !seen.insert(id.as_str()) {
                return Err(EngineError::Config(format!(
                    "reorder lists queued message `{id}` twice"
                )));
            }
            if !session.queue.iter().any(|item| &item.id == id) {
                return Err(EngineError::Config(format!(
                    "reorder lists unknown queued message `{id}`"
                )));
            }
        }
        let reordered: Vec<QueuedMessage> = ids
            .iter()
            .filter_map(|id| session.queue.iter().find(|item| &item.id == id).cloned())
            .collect();
        session.queue = reordered.clone();
        self.store
            .append(session_id, Record::QueueReorder { ids: ids.to_vec() })?;
        Ok(reordered)
    }

    /// Removes one queued message and returns it, for a Send now action.
    pub fn take_queued(
        &mut self,
        session_id: &str,
        id: &str,
    ) -> Result<QueuedMessage, EngineError> {
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let pos = session
            .queue
            .iter()
            .position(|item| item.id == id)
            .ok_or_else(|| EngineError::Config(format!("unknown queued message `{id}`")))?;
        let item = session.queue.remove(pos);
        self.store
            .append(session_id, Record::QueueRemove { id: id.to_string() })?;
        Ok(item)
    }

    pub fn session_cwd(&self, session_id: &str) -> Option<std::path::PathBuf> {
        self.sessions
            .get(session_id)
            .map(|session| session.cwd.clone())
    }

    pub fn with_config(mut self, config: ConfigState) -> Self {
        let automations = AutomationStore::load(config.data_dir().as_deref());
        self.config = config;
        self.automations = automations;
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

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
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

    /// Resolves a read-only tool and session working directory without executing it,
    /// allowing callers to drop any lock on `Engine` before awaiting the tool.
    pub fn prepare_read_tool(
        &self,
        session_id: &str,
        tool_id: &str,
    ) -> Result<Result<PreparedReadTool, String>, EngineError> {
        let Some(session) = self.sessions.get(session_id) else {
            return Err(EngineError::UnknownSession(session_id.to_string()));
        };
        let Some(tool) = self.tools.get(tool_id) else {
            return Ok(Err(format!("unknown tool `{tool_id}`")));
        };
        if tool.spec().risk != Risk::Read {
            return Ok(Err("not allowed via tool/call".to_string()));
        }
        Ok(Ok((tool, session.cwd.clone())))
    }

    /// Runs a read-only tool on demand for a client panel (Files, Find).
    pub async fn call_read_tool(
        &self,
        session_id: &str,
        tool_id: &str,
        arguments: serde_json::Value,
    ) -> Result<Result<String, String>, EngineError> {
        let (tool, cwd) = match self.prepare_read_tool(session_id, tool_id)? {
            Ok(ready) => ready,
            Err(error) => return Ok(Err(error)),
        };
        match tool.execute(arguments, &cwd).await {
            Ok(output) => Ok(Ok(output.content)),
            Err(err) => Ok(Err(err.to_string())),
        }
    }

    fn append_message(&mut self, session_id: &str, message: Message) -> Result<(), EngineError> {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.messages.push(message.clone());
        }
        self.persist(session_id, &message)
    }

    fn pop_queued_for(&mut self, session_id: &str) -> Result<Option<QueuedMessage>, EngineError> {
        let Some(session) = self.sessions.get_mut(session_id) else {
            return Ok(None);
        };
        if session.queue.is_empty() {
            return Ok(None);
        }
        let item = session.queue.remove(0);
        self.store.append(
            session_id,
            Record::QueueRemove {
                id: item.id.clone(),
            },
        )?;
        Ok(Some(item))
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
        run_turn_with_access(
            &mut EngineAccess::Exclusive(self),
            session_id,
            prompt,
            events,
            cancel,
            None,
        )
        .await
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

    /// Context breakdown and recorded or estimated provider usage.
    pub fn session_cost(&self, session_id: &str) -> Result<SessionCost, EngineError> {
        let session = self
            .sessions
            .get(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        let context_tokens = estimate_tokens(&session.messages);
        let summary_tokens = session
            .messages
            .first()
            .filter(|message| {
                message
                    .content
                    .starts_with("[Summary of earlier conversation]")
            })
            .map(message_tokens)
            .unwrap_or(0);
        let tools_chars: usize = self
            .tools
            .specs()
            .iter()
            .map(|spec| {
                serde_json::to_string(&serde_json::json!({
                    "name": spec.id,
                    "description": spec.description,
                    "parameters": spec.parameters,
                }))
                .map(|text| text.chars().count())
                .unwrap_or(0)
            })
            .sum();
        let usage = self.usage.get(session_id).cloned().unwrap_or_default();
        Ok(SessionCost {
            context_tokens,
            context_window: self.effective_context_window(&self.model),
            messages: session.messages.len(),
            input_tokens: usage.input_tokens.min(u32::MAX as u64) as u32,
            output_tokens: usage.output_tokens.min(u32::MAX as u64) as u32,
            cached_tokens: usage.cached_tokens.min(u32::MAX as u64) as u32,
            cost_usd: (usage.cost_usd > 0.0).then_some(usage.cost_usd),
            tools_tokens: (tools_chars / 4) as u32,
            summary_tokens,
            estimated: true,
        })
    }

    fn effective_context_window(&self, model: &str) -> u32 {
        let base = self.config.config.context_window(model);
        self.config
            .config
            .learned_context_windows
            .get(model)
            .copied()
            .map_or(base, |learned| base.min(learned))
    }

    fn learn_context_limit(&mut self, model: &str, limit: u32) {
        let entry = self
            .config
            .config
            .learned_context_windows
            .entry(model.to_string())
            .or_insert(limit);
        *entry = (*entry).min(limit);
        let _ = self.config.persist();
    }

    /// Runs compaction on demand for a session.
    pub async fn compact(&mut self, session_id: &str) -> Result<CompactionInfo, EngineError> {
        compact_with_access(&mut EngineAccess::Exclusive(self), session_id, None, None).await
    }

    fn apply_compaction(
        &mut self,
        session_id: &str,
        messages: &[Message],
        summary: String,
        keep_override: Option<usize>,
    ) -> Result<CompactionInfo, EngineError> {
        let tokens_before = estimate_tokens(messages);
        let keep_tokens =
            keep_override.unwrap_or(self.config.config.compaction.keep_tokens as usize);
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
        let mut up_to = messages.len().saturating_sub(tail.len());
        // Never split an assistant tool call from its tool results: move the
        // boundary back until the kept tail does not start with an orphan Tool message.
        while up_to > 0 && matches!(messages[up_to].role, Role::Tool) {
            up_to -= 1;
        }
        let tail = messages[up_to..].to_vec();
        let mut effective = vec![compaction_message(&summary)];
        effective.extend(tail);
        let tokens_after = estimate_tokens(&effective);
        self.store.append(
            session_id,
            Record::Compaction {
                summary: summary.clone(),
                up_to,
                tokens_before,
            },
        )?;
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
        session.messages = effective;
        Ok(CompactionInfo {
            summary,
            tokens_before,
            tokens_after,
        })
    }

    fn agent_by_name(&self, name: Option<&str>) -> Option<&apatracode_config::AgentConfig> {
        self.config.config.agents.get(name?)
    }

    fn tool_allowed_by_agent(
        &self,
        agent_name: Option<&str>,
        spec: &apatracode_tools::ToolSpec,
    ) -> bool {
        let Some(agent) = self.agent_by_name(agent_name) else {
            return true;
        };
        if agent.read_only && spec.risk != Risk::Read {
            return false;
        }
        tool_filter_allows(&agent.tools, spec)
    }

    fn tool_allowed_by_model(&self, model: &str, spec: &apatracode_tools::ToolSpec) -> bool {
        self.config
            .config
            .model_tool_filter(model)
            .is_none_or(|filter| tool_filter_allows(filter, spec))
    }

    fn permission_setting(&self, risk: Risk, tool_name: &str) -> Option<PermissionEffect> {
        let permissions = &self.config.config.permissions;
        match risk {
            Risk::Read => permissions.read,
            Risk::Write if tool_name == "delete_file" => permissions.delete,
            Risk::Write => permissions.edit,
            Risk::Execute
                if matches!(
                    tool_name,
                    "web_search" | "web_fetch" | "http_request" | "git_push" | "git_pull"
                ) =>
            {
                permissions.network
            }
            Risk::Execute => permissions.shell,
        }
    }

    pub fn automations(&self) -> &AutomationStore {
        &self.automations
    }

    fn persist_automations(&self) -> Result<(), EngineError> {
        self.automations
            .save(self.config.data_dir().as_deref())
            .map_err(EngineError::Config)
    }

    pub fn add_automation(
        &mut self,
        prompt: String,
        schedule: AutomationSchedule,
        workspace: Option<String>,
        model: Option<String>,
    ) -> Result<Automation, EngineError> {
        self.add_automation_with_unmetered(prompt, schedule, workspace, model, false)
    }

    pub fn add_automation_with_unmetered(
        &mut self,
        prompt: String,
        schedule: AutomationSchedule,
        workspace: Option<String>,
        model: Option<String>,
        unmetered_only: bool,
    ) -> Result<Automation, EngineError> {
        let automation = self
            .automations
            .add_with_unmetered(prompt, schedule, workspace, model, unmetered_only)
            .map_err(EngineError::Config)?;
        self.persist_automations()?;
        Ok(automation)
    }

    pub fn remove_automation(&mut self, id: &str) -> Result<bool, EngineError> {
        let removed = self.automations.remove(id);
        if removed {
            self.persist_automations()?;
        }
        Ok(removed)
    }

    pub fn set_automation_enabled(
        &mut self,
        id: &str,
        enabled: bool,
    ) -> Result<Option<Automation>, EngineError> {
        let automation = self.automations.set_enabled(id, enabled);
        if automation.is_some() {
            self.persist_automations()?;
        }
        Ok(automation)
    }

    /// Runs each due automation once for `now_minute`, marking it before execution.
    pub async fn run_due_automations(
        &mut self,
        now_minute: i64,
    ) -> Result<Vec<String>, EngineError> {
        self.run_due_automations_with(now_minute, network_is_metered())
            .await
    }

    /// Like `run_due_automations`, with an explicit metered-network state for callers/tests.
    pub async fn run_due_automations_with(
        &mut self,
        now_minute: i64,
        metered: bool,
    ) -> Result<Vec<String>, EngineError> {
        run_due_automations_with_access(&mut EngineAccess::Exclusive(self), now_minute, metered)
            .await
    }

    pub fn set_goal(
        &mut self,
        session_id: &str,
        goal: Option<(String, String, u32, Option<u32>)>,
    ) -> Result<Option<GoalState>, EngineError> {
        if !self.sessions.contains_key(session_id) {
            return Err(EngineError::UnknownSession(session_id.to_string()));
        }
        let Some((goal, check, max_turns, budget)) = goal else {
            self.goals.remove(session_id);
            return Ok(None);
        };
        let goal = goal.trim().to_string();
        let check = check.trim().to_string();
        if goal.is_empty() || check.is_empty() {
            return Err(EngineError::Config(
                "goal and check command must not be empty".into(),
            ));
        }
        let state = GoalState {
            goal,
            check_command: check,
            max_turns: max_turns.clamp(1, 50),
            turns: 0,
            max_budget_tokens: budget,
            active: true,
        };
        self.goals.insert(session_id.to_string(), state.clone());
        Ok(Some(state))
    }

    pub fn goal(&self, session_id: &str) -> Option<&GoalState> {
        self.goals.get(session_id)
    }

    fn candidate_targets(
        &self,
        agent_name: Option<&str>,
        model_override: Option<&(String, Arc<dyn Provider>)>,
    ) -> Vec<AttemptTarget> {
        let (base_model, base_provider) = match model_override {
            Some((model, provider)) => (model.clone(), provider.clone()),
            None => (self.model.clone(), self.provider.clone()),
        };
        let primary_id = self
            .config
            .config
            .default_model
            .as_deref()
            .and_then(|value| value.split_once(':'))
            .map(|(provider, _)| provider.to_string())
            .unwrap_or_else(|| "primary".to_string());
        let base_primary = AttemptTarget {
            provider_id: primary_id.clone(),
            model: base_model,
            provider: base_provider.clone(),
        };
        let mut targets: Vec<AttemptTarget> = Vec::new();
        if let Some(agent) = self.agent_by_name(agent_name)
            && let Some(model_spec) = &agent.model
            && let Some((provider_id, model)) = model_spec.split_once(':')
        {
            if provider_id == primary_id {
                if self.config.config.provider_allowed(provider_id, model) {
                    targets.push(AttemptTarget {
                        provider_id: provider_id.to_string(),
                        model: model.to_string(),
                        provider: base_provider,
                    });
                }
            } else if self.config.config.provider_allowed(provider_id, model)
                && let Some(resolved) = self.config.resolved_for(provider_id, model)
                && let Ok(provider) = apatracode_providers::try_from_resolved(&resolved)
            {
                targets.push(AttemptTarget {
                    provider_id: provider_id.to_string(),
                    model: model.to_string(),
                    provider,
                });
            }
        }
        if targets.is_empty()
            && self
                .config
                .config
                .provider_allowed(&base_primary.provider_id, &base_primary.model)
        {
            targets.push(base_primary);
        }
        for target in &self.config.config.fallback {
            if !self
                .config
                .config
                .provider_allowed(&target.provider, &target.model)
            {
                continue;
            }
            if let Some(resolved) = self.config.resolved_for(&target.provider, &target.model)
                && let Ok(provider) = apatracode_providers::try_from_resolved(&resolved)
            {
                let duplicate = targets.iter().any(|existing| {
                    existing.provider_id == target.provider && existing.model == target.model
                });
                if !duplicate {
                    targets.push(AttemptTarget {
                        provider_id: target.provider.clone(),
                        model: target.model.clone(),
                        provider,
                    });
                }
            }
        }
        targets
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

    fn prepare_authorization(
        &self,
        session_id: &str,
        tool_id: &str,
        risk: Risk,
        resource: &str,
        summary: String,
        diff: Option<String>,
    ) -> Result<Option<PendingApproval>, String> {
        let rule = self.permission_rule(risk, resource);
        if matches!(rule, Some(PermissionEffect::Deny)) {
            return Err("Denied by permission rules".to_string());
        }
        let preset = self.permission(session_id);
        let default_auto = matches!(
            (preset, risk),
            (_, Risk::Read) | (PermissionPreset::Blaze, _) | (PermissionPreset::Forge, Risk::Write)
        );
        let ask = match rule {
            Some(PermissionEffect::Allow) => false,
            Some(PermissionEffect::Ask) => true,
            _ => match self.permission_setting(risk, tool_id) {
                Some(PermissionEffect::Deny) => {
                    return Err("Denied by permission settings".to_string());
                }
                Some(PermissionEffect::Ask) => true,
                _ => !default_auto,
            },
        };
        if ask && !self.is_allowed(session_id, tool_id) {
            let request = ApprovalRequest {
                approval_id: uuid::Uuid::new_v4().to_string(),
                session_id: session_id.to_string(),
                tool: tool_id.to_string(),
                risk: match risk {
                    Risk::Read => "read",
                    Risk::Write => "write",
                    Risk::Execute => "execute",
                }
                .to_string(),
                summary,
                diff,
            };
            return Ok(Some((request, self.approver.clone())));
        }
        Ok(None)
    }

    fn subagent_env(
        &self,
        session_id: &str,
        model_override: Option<&(String, Arc<dyn Provider>)>,
    ) -> SubagentEnv {
        let (model, provider) = match model_override {
            Some((model, provider)) => (model.clone(), provider.clone()),
            None => (self.model.clone(), self.provider.clone()),
        };
        SubagentEnv {
            provider,
            model,
            tools: self.tools.clone(),
            approver: self.approver.clone(),
            config: self.config.clone(),
            preset: self.permission(session_id),
            allowlist: self.allowlists.get(session_id).cloned().unwrap_or_default(),
        }
    }

    /// Runs an executable plugin command (`!cmd`) after the same approval gate as hooks.
    pub async fn run_plugin_command(
        &mut self,
        session_id: &str,
        cwd: &Path,
        name: &str,
        arguments: &str,
    ) -> Result<(bool, String), EngineError> {
        run_plugin_command_with_access(
            &mut EngineAccess::Exclusive(self),
            session_id,
            cwd,
            name,
            arguments,
        )
        .await
    }
}

enum EngineAccess<'a> {
    Exclusive(&'a mut Engine),
    Shared(&'a Arc<tokio::sync::Mutex<Engine>>),
}

impl EngineAccess<'_> {
    async fn with_engine<R>(&mut self, f: impl FnOnce(&Engine) -> R) -> R {
        match self {
            EngineAccess::Exclusive(engine) => f(engine),
            EngineAccess::Shared(engine) => {
                let guard = engine.lock().await;
                f(&guard)
            }
        }
    }

    async fn with_engine_mut<R>(&mut self, f: impl FnOnce(&mut Engine) -> R) -> R {
        match self {
            EngineAccess::Exclusive(engine) => f(engine),
            EngineAccess::Shared(engine) => {
                let mut guard = engine.lock().await;
                f(&mut guard)
            }
        }
    }

    async fn lock_session(&mut self, session_id: &str) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        match self {
            EngineAccess::Exclusive(_) => None,
            EngineAccess::Shared(engine) => {
                let lock = {
                    let mut guard = engine.lock().await;
                    guard.session_lock(session_id)
                };
                Some(lock.lock_owned().await)
            }
        }
    }
}

#[derive(Clone)]
struct SubagentEnv {
    provider: Arc<dyn Provider>,
    model: String,
    tools: Arc<Registry>,
    approver: Arc<dyn Approver>,
    config: ConfigState,
    preset: PermissionPreset,
    allowlist: HashSet<String>,
}

impl SubagentEnv {
    fn subagent_target(&self, model_override: Option<&str>) -> (String, Arc<dyn Provider>) {
        let model_spec = model_override.or(self.config.config.subagents.model.as_deref());
        if let Some(spec) = model_spec
            && let Some((provider_id, model)) = spec.split_once(':')
        {
            let primary_id = self
                .config
                .config
                .default_model
                .as_deref()
                .and_then(|value| value.split_once(':'))
                .map(|(provider, _)| provider.to_string())
                .unwrap_or_else(|| "primary".to_string());
            if provider_id == primary_id {
                return (model.to_string(), self.provider.clone());
            }
            if let Some(resolved) = self.config.resolved_for(provider_id, model)
                && let Ok(provider) = apatracode_providers::try_from_resolved(&resolved)
            {
                return (model.to_string(), provider);
            }
        }
        (self.model.clone(), self.provider.clone())
    }

    fn tool_allowed_by_agent(
        &self,
        agent_name: Option<&str>,
        spec: &apatracode_tools::ToolSpec,
    ) -> bool {
        let Some(agent) = agent_name.and_then(|name| self.config.config.agents.get(name)) else {
            return true;
        };
        if agent.read_only && spec.risk != Risk::Read {
            return false;
        }
        tool_filter_allows(&agent.tools, spec)
    }

    fn tool_allowed_by_model(&self, model: &str, spec: &apatracode_tools::ToolSpec) -> bool {
        self.config
            .config
            .model_tool_filter(model)
            .is_none_or(|filter| tool_filter_allows(filter, spec))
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

    fn permission_setting(&self, risk: Risk, tool_name: &str) -> Option<PermissionEffect> {
        let permissions = &self.config.config.permissions;
        match risk {
            Risk::Read => permissions.read,
            Risk::Write if tool_name == "delete_file" => permissions.delete,
            Risk::Write => permissions.edit,
            Risk::Execute
                if matches!(
                    tool_name,
                    "web_search" | "web_fetch" | "http_request" | "git_push" | "git_pull"
                ) =>
            {
                permissions.network
            }
            Risk::Execute => permissions.shell,
        }
    }

    async fn authorize_execute(
        &self,
        session_id: &str,
        tool_id: &str,
        risk: Risk,
        resource: &str,
        summary: String,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let rule = self.permission_rule(risk, resource);
        let default_auto = matches!(
            (self.preset, risk),
            (_, Risk::Read) | (PermissionPreset::Blaze, _) | (PermissionPreset::Forge, Risk::Write)
        );
        let ask = match rule {
            Some(PermissionEffect::Allow) => false,
            Some(PermissionEffect::Ask) => true,
            _ => match self.permission_setting(risk, tool_id) {
                Some(PermissionEffect::Deny) => {
                    return Err("Denied by permission settings".to_string());
                }
                Some(PermissionEffect::Ask) => true,
                _ => !default_auto,
            },
        };
        if ask && !self.allowlist.contains(tool_id) {
            let request = ApprovalRequest {
                approval_id: uuid::Uuid::new_v4().to_string(),
                session_id: session_id.to_string(),
                tool: tool_id.to_string(),
                risk: match risk {
                    Risk::Read => "read",
                    Risk::Write => "write",
                    Risk::Execute => "execute",
                }
                .to_string(),
                summary,
                diff: None,
            };
            let decision = tokio::select! {
                decision = self.approver.approve(request) => decision,
                _ = cancel.cancelled() => return Err("(cancelled)".to_string()),
            };
            if matches!(decision, ApprovalDecision::Deny) {
                return Err("Denied by the user.".to_string());
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_subagent(
        &self,
        session_id: &str,
        agent_name: Option<&str>,
        prompt: String,
        model_override: Option<String>,
        allow_actions: bool,
        cwd: &Path,
        cancel: &CancellationToken,
    ) -> String {
        let (model, provider) = self.subagent_target(model_override.as_deref());
        let system = crate::context::build_system_prompt(cwd, &self.config.config);
        let tools: Vec<ToolSchema> = self
            .tools
            .specs()
            .into_iter()
            .filter(|spec| allow_actions || spec.risk == Risk::Read)
            .filter(|spec| self.tool_allowed_by_agent(agent_name, spec))
            .filter(|spec| self.tool_allowed_by_model(&model, spec))
            .map(|spec| ToolSchema {
                name: spec.id.to_string(),
                description: spec.description.to_string(),
                parameters: spec.parameters,
            })
            .collect();
        let mut messages = vec![Message::user(prompt)];
        let max_steps = self.config.config.subagents.max_steps.clamp(1, 30);
        let mut last_text = String::new();
        for _ in 0..max_steps {
            if cancel.is_cancelled() {
                return "(cancelled)".into();
            }
            let request = ProviderRequest {
                model: model.clone(),
                messages: messages.clone(),
                tools: tools.clone(),
                system: system.clone(),
            };
            let mut stream = provider.stream(request);
            let mut text = String::new();
            let mut calls: Vec<ToolCall> = Vec::new();
            loop {
                let item = tokio::select! {
                    _ = cancel.cancelled() => return "(cancelled)".into(),
                    item = stream.next() => item,
                };
                match item {
                    None => break,
                    Some(Ok(ProviderEvent::ThinkingDelta(_))) => {}
                    Some(Ok(ProviderEvent::TextDelta(delta))) => text.push_str(&delta),
                    Some(Ok(ProviderEvent::ToolCall {
                        id,
                        name,
                        arguments,
                    })) => {
                        calls.push(ToolCall {
                            id,
                            name,
                            arguments,
                        });
                    }
                    Some(Ok(ProviderEvent::Finished { .. })) => break,
                    Some(Ok(ProviderEvent::Usage { .. })) => {}
                    Some(Err(error)) => {
                        return format!("subagent error: {error}");
                    }
                }
            }
            if text.is_empty() && calls.is_empty() {
                return "(empty subagent response)".into();
            }
            last_text = text.clone();
            if calls.is_empty() {
                return text;
            }
            messages.push(Message::assistant_tool_calls(calls.clone(), text));
            for call in calls {
                let result = match self.tools.get(&call.name) {
                    None => "unknown tool".to_string(),
                    Some(tool) if !allow_actions && tool.spec().risk != Risk::Read => {
                        "tool not available in a read-only subagent".to_string()
                    }
                    Some(tool) => {
                        let spec = tool.spec();
                        if spec.risk != Risk::Read {
                            let resource = tool_resource(&call);
                            let summary = format!(
                                "subagent {}: {}",
                                agent_name.unwrap_or("default"),
                                tool.summary(&call.arguments)
                            );
                            if let Err(reason) = self
                                .authorize_execute(
                                    session_id, &call.name, spec.risk, &resource, summary, cancel,
                                )
                                .await
                            {
                                messages.push(Message::tool(call.id, reason));
                                continue;
                            }
                        }
                        match tokio::select! {
                            _ = cancel.cancelled() => return "(cancelled)".into(),
                            result = tool.execute(call.arguments.clone(), cwd) => result,
                        } {
                            Ok(output) => output.content,
                            Err(error) => error.to_string(),
                        }
                    }
                };
                messages.push(Message::tool(call.id, result));
            }
        }
        if last_text.is_empty() {
            "(max subagent steps reached)".into()
        } else {
            last_text
        }
    }
}

/// Runs a turn against a shared `Arc<Mutex<Engine>>`, acquiring the engine mutex
/// only for brief synchronous state reads/writes and serializing only per session.
pub async fn run_turn_shared(
    engine: &Arc<tokio::sync::Mutex<Engine>>,
    session_id: &str,
    prompt: String,
    events: UnboundedSender<TurnEvent>,
    cancel: CancellationToken,
) -> Result<(), EngineError> {
    run_turn_with_access(
        &mut EngineAccess::Shared(engine),
        session_id,
        prompt,
        events,
        cancel,
        None,
    )
    .await
}

/// Runs compaction against a shared `Arc<Mutex<Engine>>` without holding the
/// engine lock while summarizing.
pub async fn compact_shared(
    engine: &Arc<tokio::sync::Mutex<Engine>>,
    session_id: &str,
) -> Result<CompactionInfo, EngineError> {
    let mut access = EngineAccess::Shared(engine);
    let _session_guard = access.lock_session(session_id).await;
    compact_with_access(&mut access, session_id, None, None).await
}

/// Runs an executable plugin command against a shared `Arc<Mutex<Engine>>`
/// without holding the engine lock during approval or command execution.
pub async fn run_plugin_command_shared(
    engine: &Arc<tokio::sync::Mutex<Engine>>,
    session_id: &str,
    cwd: &Path,
    name: &str,
    arguments: &str,
) -> Result<(bool, String), EngineError> {
    run_plugin_command_with_access(
        &mut EngineAccess::Shared(engine),
        session_id,
        cwd,
        name,
        arguments,
    )
    .await
}

/// Runs due automations against a shared `Arc<Mutex<Engine>>` without holding
/// the engine lock across automation turns or mutating the shared default model.
pub async fn run_due_automations_shared(
    engine: &Arc<tokio::sync::Mutex<Engine>>,
    now_minute: i64,
    metered: Option<bool>,
) -> Result<Vec<String>, EngineError> {
    let metered = metered.unwrap_or_else(network_is_metered);
    run_due_automations_with_access(&mut EngineAccess::Shared(engine), now_minute, metered).await
}

async fn summarize_messages_with(
    provider: &Arc<dyn Provider>,
    model: &str,
    messages: &[Message],
) -> Result<String, EngineError> {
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
        model: model.to_string(),
        messages: vec![Message::user(prompt)],
        tools: Vec::new(),
        system: None,
    };
    let mut stream = provider.stream(request);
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

async fn compact_with_access(
    access: &mut EngineAccess<'_>,
    session_id: &str,
    keep_override: Option<usize>,
    model_override: Option<&(String, Arc<dyn Provider>)>,
) -> Result<CompactionInfo, EngineError> {
    let (messages, model, provider) = access
        .with_engine(|engine| {
            let session = engine
                .sessions
                .get(session_id)
                .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
            let (model, provider) = match model_override {
                Some((model, provider)) => (model.clone(), provider.clone()),
                None => (engine.model.clone(), engine.provider.clone()),
            };
            Ok::<_, EngineError>((session.messages.clone(), model, provider))
        })
        .await?;
    let summary = summarize_messages_with(&provider, &model, &messages).await?;
    access
        .with_engine_mut(|engine| {
            engine.apply_compaction(session_id, &messages, summary, keep_override)
        })
        .await
}

async fn run_due_automations_with_access(
    access: &mut EngineAccess<'_>,
    now_minute: i64,
    metered: bool,
) -> Result<Vec<String>, EngineError> {
    let due = access
        .with_engine(|engine| engine.automations.due(now_minute))
        .await;
    let mut ran = Vec::new();
    for automation in due {
        if automation.unmetered_only && metered {
            continue;
        }
        let (session_id, model_override) = access
            .with_engine_mut(|engine| {
                engine.automations.mark_run(&automation.id, now_minute);
                engine.persist_automations()?;
                let cwd = std::path::PathBuf::from(
                    automation.workspace.clone().unwrap_or_else(|| ".".into()),
                );
                let session_id = if let Some(session) = engine.store.latest_for_cwd(&cwd) {
                    let id = session.id.clone();
                    engine.sessions.insert(id.clone(), session);
                    id
                } else {
                    engine.new_session(&cwd)?
                };
                let model_override = automation.model.as_deref().and_then(|spec| {
                    let (provider_id, model) = spec.split_once(':')?;
                    let resolved = engine.config.resolved_for(provider_id, model)?;
                    let provider = apatracode_providers::try_from_resolved(&resolved).ok()?;
                    Some((model.to_string(), provider))
                });
                Ok::<_, EngineError>((session_id, model_override))
            })
            .await?;
        let (events, _rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        run_turn_with_access(
            access,
            &session_id,
            automation.prompt.clone(),
            events,
            cancel,
            model_override,
        )
        .await?;
        ran.push(automation.id);
    }
    Ok(ran)
}

async fn run_plugin_command_with_access(
    access: &mut EngineAccess<'_>,
    session_id: &str,
    cwd: &Path,
    name: &str,
    arguments: &str,
) -> Result<(bool, String), EngineError> {
    let (command, shell, allow_key, pending_approval) = access
        .with_engine(|engine| {
            let data_dir = engine.config.data_dir();
            let commands = apatracode_config::plugins::plugin_commands(
                &engine.config.config,
                data_dir.as_deref(),
                Some(cwd),
            )
            .map_err(|error| EngineError::Config(error.to_string()))?;
            let Some(command) = commands.into_iter().find(|command| command.name == name) else {
                return Err(EngineError::Config(format!(
                    "unknown plugin command `{name}`"
                )));
            };
            let Some(shell) = command.shell.clone() else {
                return Err(EngineError::Config(format!(
                    "plugin command `{name}` is not an executable command"
                )));
            };
            if !engine.config.config.plugins.hooks_enabled {
                return Err(EngineError::Config(
                    "plugin commands are disabled; set plugins.hooksEnabled to true".into(),
                ));
            }
            let allow_key = format!("command:{}:{}", command.plugin, command.name);
            let auto = matches!(engine.permission(session_id), PermissionPreset::Blaze);
            let pending_approval = if !auto && !engine.is_allowed(session_id, &allow_key) {
                let request = ApprovalRequest {
                    approval_id: uuid::Uuid::new_v4().to_string(),
                    session_id: session_id.to_string(),
                    tool: allow_key.clone(),
                    risk: "execute".to_string(),
                    summary: format!(
                        "run plugin command {}/{} — {shell}",
                        command.plugin, command.name
                    ),
                    diff: None,
                };
                Some((request, engine.approver.clone()))
            } else {
                None
            };
            Ok((command, shell, allow_key, pending_approval))
        })
        .await?;
    if let Some((request, approver)) = pending_approval {
        match approver.approve(request).await {
            ApprovalDecision::Deny => {
                return Ok((false, "denied by the user".to_string()));
            }
            ApprovalDecision::AllowSession => {
                access
                    .with_engine_mut(|engine| {
                        engine
                            .allowlists
                            .entry(session_id.to_string())
                            .or_default()
                            .insert(allow_key);
                    })
                    .await;
            }
            ApprovalDecision::AllowOnce => {}
        }
    }
    let hook = apatracode_config::plugins::PluginHook {
        event: apatracode_config::plugins::HookEvent::BeforeTurn,
        command: shell.replace("$ARGUMENTS", arguments.trim()),
        timeout_seconds: 30,
        plugin: command.plugin,
    };
    let token = CancellationToken::new();
    Ok(run_hook_command_detached(&hook, cwd, &token).await)
}

async fn run_plugin_hooks_with_access(
    access: &mut EngineAccess<'_>,
    session_id: &str,
    cwd: &Path,
    event: &str,
    cancel: &CancellationToken,
    events: &UnboundedSender<TurnEvent>,
) -> Result<(), EngineError> {
    let hooks = access
        .with_engine(|engine| {
            let data_dir = engine.config.data_dir();
            apatracode_config::plugins::plugin_hooks(
                &engine.config.config,
                data_dir.as_deref(),
                Some(cwd),
            )
            .map_err(|error| EngineError::Config(error.to_string()))
        })
        .await?;
    for hook in hooks
        .into_iter()
        .filter(|hook| hook.event.as_str() == event)
    {
        if cancel.is_cancelled() {
            break;
        }
        let allow_key = format!("hook:{}:{}", hook.plugin, hook.event.as_str());
        let pending_approval = access
            .with_engine(|engine| {
                let auto = matches!(engine.permission(session_id), PermissionPreset::Blaze);
                if !auto && !engine.is_allowed(session_id, &allow_key) {
                    let request = ApprovalRequest {
                        approval_id: uuid::Uuid::new_v4().to_string(),
                        session_id: session_id.to_string(),
                        tool: allow_key.clone(),
                        risk: "execute".to_string(),
                        summary: format!(
                            "run plugin hook {} ({}) — {}",
                            hook.plugin,
                            hook.event.as_str(),
                            hook.command
                        ),
                        diff: None,
                    };
                    Some((request, engine.approver.clone()))
                } else {
                    None
                }
            })
            .await;
        if let Some((request, approver)) = pending_approval {
            let decision = tokio::select! {
                decision = approver.approve(request) => decision,
                _ = cancel.cancelled() => return Ok(()),
            };
            match decision {
                ApprovalDecision::Deny => {
                    let _ = events.send(TurnEvent::Hook {
                        plugin: hook.plugin.clone(),
                        event: hook.event.as_str().to_string(),
                        ok: false,
                        output: "denied by the user".to_string(),
                    });
                    continue;
                }
                ApprovalDecision::AllowSession => {
                    access
                        .with_engine_mut(|engine| {
                            engine
                                .allowlists
                                .entry(session_id.to_string())
                                .or_default()
                                .insert(allow_key);
                        })
                        .await;
                }
                ApprovalDecision::AllowOnce => {}
            }
        }
        let (ok, output) = run_hook_command_detached(&hook, cwd, cancel).await;
        let _ = events.send(TurnEvent::Hook {
            plugin: hook.plugin.clone(),
            event: hook.event.as_str().to_string(),
            ok,
            output,
        });
    }
    Ok(())
}

async fn run_goal_check_with_access(
    access: &mut EngineAccess<'_>,
    session_id: &str,
    command: &str,
    cwd: &Path,
    cancel: &CancellationToken,
) -> (bool, String) {
    let auth = access
        .with_engine(|engine| {
            engine.prepare_authorization(
                session_id,
                "goal_check",
                Risk::Execute,
                command,
                format!("goal check: {command}"),
                None,
            )
        })
        .await;
    match auth {
        Err(reason) => return (false, reason),
        Ok(Some((request, approver))) => {
            let decision = tokio::select! {
                decision = approver.approve(request) => decision,
                _ = cancel.cancelled() => return (false, "(cancelled)".to_string()),
            };
            if matches!(decision, ApprovalDecision::Deny) {
                return (false, "Denied by the user.".to_string());
            }
        }
        Ok(None) => {}
    }
    let hook = apatracode_config::plugins::PluginHook {
        event: apatracode_config::plugins::HookEvent::BeforeTurn,
        command: command.to_string(),
        timeout_seconds: 120,
        plugin: "goal".to_string(),
    };
    let (ok, output) = run_hook_command_detached(&hook, cwd, cancel).await;
    (ok, output.chars().take(500).collect())
}

async fn run_hook_command_detached(
    hook: &apatracode_config::plugins::PluginHook,
    cwd: &Path,
    cancel: &CancellationToken,
) -> (bool, String) {
    #[cfg(windows)]
    let mut command = {
        let mut command = tokio::process::Command::new("cmd");
        command.arg("/C").arg(&hook.command);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = tokio::process::Command::new("sh");
        command.arg("-c").arg(&hook.command);
        command
    };
    command
        .current_dir(cwd)
        .env_clear()
        .env("APATRA_HOOK_EVENT", hook.event.as_str())
        .env("APATRA_HOOK_PLUGIN", &hook.plugin)
        .env("APATRA_WORKSPACE", cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in std::env::vars() {
        if !apatracode_tools::file_util::is_sensitive_env_name(&key) {
            command.env(key, value);
        }
    }
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return (false, format!("could not start hook: {error}")),
    };
    let wait = child.wait_with_output();
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(
        hook.timeout_seconds.clamp(1, 120),
    ));
    tokio::pin!(wait);
    tokio::select! {
        _ = cancel.cancelled() => (false, "hook cancelled".to_string()),
        _ = deadline => (false, format!("hook timed out after {}s", hook.timeout_seconds)),
        result = &mut wait => match result {
            Ok(output) => {
                let mut text = String::from_utf8_lossy(&output.stdout).to_string();
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stderr.trim().is_empty() {
                    if !text.trim().is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&stderr);
                }
                let text: String = text.chars().take(4000).collect();
                (output.status.success(), text.trim().to_string())
            }
            Err(error) => (false, format!("hook failed: {error}")),
        },
    }
}

async fn stream_attempt_with(
    target: &AttemptTarget,
    stall_ms: u64,
    input: &AttemptInput<'_>,
) -> AttemptResult {
    let request = ProviderRequest {
        model: target.model.clone(),
        messages: input.messages.to_vec(),
        tools: input.tools.to_vec(),
        system: input.system.clone(),
    };
    let events = input.events;
    let cancel = input.cancel;
    let mut stream = target.provider.stream(request);
    let stall_ms = stall_ms.max(1);
    let mut result = AttemptResult::default();
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => {
                result.cancelled = true;
                break;
            }
            item = tokio::time::timeout(Duration::from_millis(stall_ms), stream.next()) => item,
        };
        match next {
            Err(_) => {
                result.error = Some(format!("provider stream stalled after {stall_ms} ms"));
                break;
            }
            Ok(None) => break,
            Ok(Some(Ok(ProviderEvent::ThinkingDelta(text)))) => {
                let _ = events.send(TurnEvent::ThinkingDelta { text });
            }
            Ok(Some(Ok(ProviderEvent::TextDelta(text)))) => {
                result.text.push_str(&text);
                result.emitted_any = true;
                let _ = events.send(TurnEvent::TextDelta { text });
            }
            Ok(Some(Ok(ProviderEvent::ToolCall {
                id,
                name,
                arguments,
            }))) => {
                result.emitted_any = true;
                let _ = events.send(TurnEvent::ToolCall {
                    call_id: id.clone(),
                    tool: name.clone(),
                    arguments: arguments.clone(),
                });
                result.tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                });
            }
            Ok(Some(Ok(ProviderEvent::Usage {
                input_tokens,
                output_tokens,
                cached_tokens,
            }))) => {
                result.usage = Some((input_tokens, output_tokens, cached_tokens));
            }
            Ok(Some(Ok(ProviderEvent::Finished { .. }))) => break,
            Ok(Some(Err(error))) => {
                result.error = Some(error.to_string());
                break;
            }
        }
    }
    result
}

async fn call_tool_with_access(
    access: &mut EngineAccess<'_>,
    call: &ToolCall,
    ctx: &CallContext<'_>,
    events: &UnboundedSender<TurnEvent>,
    model_override: Option<&(String, Arc<dyn Provider>)>,
) -> Result<Option<(bool, String, Option<TurnEvent>)>, EngineError> {
    if call.name == "task" {
        let task_plan = access
            .with_engine(|engine| {
                if !engine.config.config.subagents.enabled {
                    return Err("subagents are disabled".to_string());
                }
                let task_spec = task_tool_spec();
                if !engine.tool_allowed_by_agent(ctx.agent, &task_spec) {
                    return Err("tool `task` is not allowed for this agent".to_string());
                }
                let parent_read_only = engine
                    .agent_by_name(ctx.agent)
                    .is_some_and(|agent| agent.read_only);
                let allow_actions =
                    engine.config.config.subagents.allow_action_tools && !parent_read_only;
                if allow_actions && ctx.mode == Mode::Spark {
                    return Err("action subagents are not available in spark mode".to_string());
                }
                Ok((
                    allow_actions,
                    engine.subagent_env(ctx.session_id, model_override),
                    engine.subagent_cancels.clone(),
                ))
            })
            .await;
        let (allow_actions, subagent_env, subagent_cancels) = match task_plan {
            Ok(plan) => plan,
            Err(reason) => return Ok(Some((false, reason, None))),
        };
        let mut tasks: Vec<(String, Option<String>)> = Vec::new();
        if let Some(items) = call.arguments["tasks"].as_array() {
            for item in items {
                if let Some(prompt) = item["prompt"]
                    .as_str()
                    .map(str::trim)
                    .filter(|prompt| !prompt.is_empty())
                {
                    tasks.push((
                        prompt.to_string(),
                        item["model"].as_str().map(str::to_string),
                    ));
                }
            }
        } else if let Some(prompt) = call.arguments["prompt"]
            .as_str()
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
        {
            tasks.push((prompt.to_string(), None));
        }
        if tasks.is_empty() || tasks.len() > 8 {
            return Ok(Some((
                false,
                "task needs 1-8 prompts (`prompt` or `tasks[{prompt, model?}]`)".to_string(),
                None,
            )));
        }
        let cwd = ctx.cwd.to_path_buf();
        let total = tasks.len() as u32;
        let call_id = call.id.clone();
        let mut tokens: Vec<(String, CancellationToken)> = Vec::new();
        for index in 0..tasks.len() {
            let token = ctx.cancel.child_token();
            let key = format!("{call_id}:{index}");
            subagent_cancels
                .lock()
                .await
                .insert(key.clone(), token.clone());
            tokens.push((key, token));
        }
        let subagent_session = ctx.session_id.to_string();
        let subagent_agent = ctx.agent.map(str::to_string);
        let futures: Vec<_> = tasks
            .into_iter()
            .enumerate()
            .map(|(index, (prompt, model))| {
                let events = events.clone();
                let call_id = call_id.clone();
                let token = tokens[index].1.clone();
                let subagent_cwd = cwd.clone();
                let subagent_session = subagent_session.clone();
                let subagent_agent = subagent_agent.clone();
                let env = subagent_env.clone();
                let model_label = model
                    .clone()
                    .or_else(|| env.config.config.subagents.model.clone())
                    .unwrap_or_else(|| env.model.clone());
                async move {
                    let _ = events.send(TurnEvent::Subagent {
                        call_id: call_id.clone(),
                        index: index as u32,
                        total,
                        model: model_label.clone(),
                        status: "running".to_string(),
                        detail: String::new(),
                    });
                    let result = env
                        .run_subagent(
                            &subagent_session,
                            subagent_agent.as_deref(),
                            prompt,
                            model,
                            allow_actions,
                            &subagent_cwd,
                            &token,
                        )
                        .await;
                    let status = if token.is_cancelled() {
                        "cancelled"
                    } else if result.starts_with("subagent error:") {
                        "error"
                    } else if result == "(max subagent steps reached)" {
                        "max-steps"
                    } else {
                        "done"
                    };
                    let _ = events.send(TurnEvent::Subagent {
                        call_id,
                        index: index as u32,
                        total,
                        model: model_label,
                        status: status.to_string(),
                        detail: result.clone(),
                    });
                    result
                }
            })
            .collect();
        let results = tokio::select! {
            _ = ctx.cancel.cancelled() => {
                for (key, token) in &tokens {
                    token.cancel();
                    subagent_cancels.lock().await.remove(key);
                }
                access.with_engine(|engine| engine.end_turn(ctx.session_id, ctx.turn_id, TurnEnd::Cancelled, events)).await?;
                return Ok(None);
            }
            results = futures_util::future::join_all(futures) => results,
        };
        for (key, _) in &tokens {
            subagent_cancels.lock().await.remove(key);
        }
        let combined = results
            .into_iter()
            .enumerate()
            .map(|(index, result)| format!("Task {}:\n{result}", index + 1))
            .collect::<Vec<_>>()
            .join("\n\n");
        return Ok(Some((true, combined, None)));
    }
    if call.name == "ask_user" {
        let question = call.arguments["question"]
            .as_str()
            .map(str::trim)
            .filter(|question| !question.is_empty())
            .unwrap_or("Please choose:")
            .to_string();
        let options: Vec<String> = call.arguments["options"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let recommended = call.arguments["recommended"]
            .as_str()
            .map(str::to_string)
            .or_else(|| options.first().cloned());
        let request = QuestionRequest {
            question_id: uuid::Uuid::new_v4().to_string(),
            session_id: ctx.session_id.to_string(),
            question,
            options,
            recommended: recommended.clone(),
        };
        let (asker, timeout_secs) = access
            .with_engine(|engine| {
                (
                    engine.asker.clone(),
                    engine.config.config.ask_user_timeout_secs.max(1),
                )
            })
            .await;
        let answer = tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(timeout_secs), asker.ask(request)) => {
                result.ok().flatten()
            }
            _ = ctx.cancel.cancelled() => {
                access.with_engine(|engine| engine.end_turn(ctx.session_id, ctx.turn_id, TurnEnd::Cancelled, events)).await?;
                return Ok(None);
            }
        };
        let answer = answer
            .filter(|answer| !answer.trim().is_empty())
            .or(recommended)
            .unwrap_or_else(|| "(no answer)".to_string());
        return Ok(Some((true, format!("User answered: {answer}"), None)));
    }

    let prepared = access
        .with_engine(|engine| {
            let Some(tool) = engine.tools.get(&call.name) else {
                return Err(format!("unknown tool `{}`", call.name));
            };
            let spec = tool.spec();
            if !engine.tool_allowed_by_agent(ctx.agent, &spec) {
                return Err(format!("tool `{}` is not allowed for this agent", spec.id));
            }
            if ctx.mode == Mode::Spark && spec.risk == Risk::Write {
                return Err(format!("`{}` is not available in spark mode", spec.id));
            }
            let resource = tool_resource(call);
            let pending_approval = engine.prepare_authorization(
                ctx.session_id,
                spec.id,
                spec.risk,
                &resource,
                tool.summary(&call.arguments),
                tool.preview(&call.arguments, ctx.cwd),
            )?;
            Ok((tool, spec, pending_approval))
        })
        .await;
    let (tool, spec, pending_approval) = match prepared {
        Ok(ready) => ready,
        Err(reason) => return Ok(Some((false, reason, None))),
    };

    if let Some((request, approver)) = pending_approval {
        let decision = tokio::select! {
            decision = approver.approve(request) => decision,
            _ = ctx.cancel.cancelled() => {
                access.with_engine(|engine| engine.end_turn(ctx.session_id, ctx.turn_id, TurnEnd::Cancelled, events)).await?;
                return Ok(None);
            }
        };
        match decision {
            ApprovalDecision::Deny => {
                return Ok(Some((false, "Denied by the user.".to_string(), None)));
            }
            ApprovalDecision::AllowSession => {
                access
                    .with_engine_mut(|engine| {
                        engine
                            .allowlists
                            .entry(ctx.session_id.to_string())
                            .or_default()
                            .insert(spec.id.to_string());
                    })
                    .await;
            }
            ApprovalDecision::AllowOnce => {}
        }
    }

    let preview_before_write = if spec.risk == Risk::Write {
        tool.preview(&call.arguments, ctx.cwd)
    } else {
        None
    };
    let history_paths: Vec<String> = if spec.risk == Risk::Write {
        if call.name == "apply_patch" {
            call.arguments["patch"]
                .as_str()
                .and_then(|patch| apatracode_tools::patch::affected_paths(patch).ok())
                .unwrap_or_default()
        } else {
            call.arguments["path"]
                .as_str()
                .map(|path| vec![path.to_string()])
                .unwrap_or_default()
        }
    } else {
        Vec::new()
    };
    let history_before: Vec<(String, Option<Vec<u8>>)> = history_paths
        .iter()
        .map(|path| {
            let bytes = apatracode_tools::resolve_in_cwd(ctx.cwd, path)
                .ok()
                .and_then(|target| std::fs::read(target).ok());
            (path.clone(), bytes)
        })
        .collect();
    run_plugin_hooks_with_access(
        access,
        ctx.session_id,
        ctx.cwd,
        "before_tool",
        ctx.cancel,
        events,
    )
    .await?;
    let mut outcome = match tool.execute(call.arguments.clone(), ctx.cwd).await {
        Ok(output) => (true, output.content),
        Err(err) => (false, err.to_string()),
    };
    run_plugin_hooks_with_access(
        access,
        ctx.session_id,
        ctx.cwd,
        "after_tool",
        ctx.cancel,
        events,
    )
    .await?;
    let data_dir = access.with_engine(|engine| engine.config.data_dir()).await;
    if outcome.0
        && let Some(data_dir) = &data_dir
    {
        let root = apatracode_tools::file_history::history_root(data_dir);
        for (path, before) in &history_before {
            let after = apatracode_tools::resolve_in_cwd(ctx.cwd, path)
                .ok()
                .and_then(|target| std::fs::read(target).ok());
            let _ = apatracode_tools::file_history::record(
                &root,
                path,
                before.as_deref(),
                after.as_deref(),
            );
        }
    }
    // Persist long outputs and point the model at read_tool_output.
    if outcome.0
        && outcome.1.chars().count() > 4000
        && let Some(data_dir) = &data_dir
    {
        let root = data_dir.join("tool-outputs");
        if std::fs::create_dir_all(&root).is_ok() {
            let safe: String = call
                .id
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect();
            if std::fs::write(root.join(format!("{safe}.txt")), &outcome.1).is_ok() {
                let preview: String = outcome.1.chars().take(3000).collect();
                outcome.1 = format!(
                    "{preview}\n… output truncated ({} chars); call read_tool_output with call_id \"{}\" to page it",
                    outcome.1.chars().count(),
                    call.id
                );
            }
        }
    }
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

async fn run_turn_with_access(
    access: &mut EngineAccess<'_>,
    session_id: &str,
    prompt: String,
    events: UnboundedSender<TurnEvent>,
    cancel: CancellationToken,
    model_override: Option<(String, Arc<dyn Provider>)>,
) -> Result<(), EngineError> {
    let _session_guard = access.lock_session(session_id).await;
    let (cwd, mcp, workspace_key, workspace_names, servers) = access
        .with_engine_mut(|engine| {
            let cwd = engine
                .sessions
                .get(session_id)
                .map(|session| session.cwd.clone())
                .ok_or_else(|| EngineError::UnknownSession(session_id.to_string()))?;
            engine
                .config
                .reload_workspace_config(&cwd)
                .map_err(|error| EngineError::Config(error.to_string()))?;
            let mut workspace_names = apatracode_config::workspace_mcp_servers(&cwd);
            workspace_names.extend(apatracode_config::plugins::workspace_plugin_mcp_servers(
                &engine.config.config,
                engine.config.data_dir().as_deref(),
                &cwd,
            ));
            workspace_names.sort();
            workspace_names.dedup();
            let workspace_key = cwd.to_string_lossy().to_string();
            let mcp = engine.mcp.clone();
            mcp.set_context(apatracode_mcp::secrets::SecretContext::new(
                engine.config.credentials.clone(),
                Some(cwd.clone()),
                engine.config.data_dir(),
            ));
            let servers = engine.config.config.mcp.servers.clone();
            Ok::<_, EngineError>((cwd, mcp, workspace_key, workspace_names, servers))
        })
        .await?;
    mcp.sync_config(&servers, Some(&workspace_key), &workspace_names)
        .await;

    let session_id = session_id.to_string();
    let turn_id = uuid::Uuid::new_v4().to_string();
    let active_agent_name = access
        .with_engine_mut(|engine| {
            let session = engine
                .sessions
                .get(&session_id)
                .ok_or_else(|| EngineError::UnknownSession(session_id.clone()))?;
            let agent = session
                .agent
                .clone()
                .or_else(|| engine.config.config.default_agent.clone());
            let user = Message::user(prompt);
            engine.append_message(&session_id, user)?;
            Ok::<_, EngineError>(agent)
        })
        .await?;

    if cancel.is_cancelled() {
        return access
            .with_engine(|engine| {
                engine.end_turn(&session_id, &turn_id, TurnEnd::Cancelled, &events)
            })
            .await;
    }
    run_plugin_hooks_with_access(access, &session_id, &cwd, "before_turn", &cancel, &events)
        .await?;

    let system_prompt = access
        .with_engine(|engine| {
            let mut prompt = crate::context::build_system_prompt_for(
                &cwd,
                &engine.config.config,
                active_agent_name.as_deref(),
            );
            let instructions = engine.mcp.instructions();
            if !instructions.is_empty() {
                let mut section = String::from("# MCP server instructions");
                for (name, text) in instructions {
                    section.push_str(&format!("\n\n## {name}\n{text}"));
                }
                prompt = Some(match prompt {
                    Some(existing) => format!("{existing}\n\n{section}"),
                    None => section,
                });
            }
            prompt
        })
        .await;
    let mut context_retries = 0u8;
    let mut auto_continue_retries = 0u8;
    let mut verification: Vec<VerificationEntry> = Vec::new();
    let mut rounds_without_todo = 0u8;
    let mut todo_reminded = false;
    'steps: for _ in 0..MAX_STEPS {
        if cancel.is_cancelled() {
            return access
                .with_engine(|engine| {
                    engine.end_turn(&session_id, &turn_id, TurnEnd::Cancelled, &events)
                })
                .await;
        }

        let (mode, tools, auto_trigger, candidates, retry_cfg, config_snapshot, active_model, messages_snapshot) =
            access
                .with_engine(|engine| {
                    let mode = engine.mode(&session_id);
                    let active_model = model_override
                        .as_ref()
                        .map(|(model, _)| model.clone())
                        .unwrap_or_else(|| engine.model.clone());
                    let mut tools: Vec<ToolSchema> = engine
                        .tools
                        .specs()
                        .into_iter()
                        .filter(|spec| !(mode == Mode::Spark && spec.risk == Risk::Write))
                        .filter(|spec| {
                            engine.tool_allowed_by_agent(active_agent_name.as_deref(), spec)
                        })
                        .filter(|spec| engine.tool_allowed_by_model(&active_model, spec))
                        .map(|spec| ToolSchema {
                            name: spec.id.to_string(),
                            description: spec.description.to_string(),
                            parameters: spec.parameters,
                        })
                        .collect();
                    let task_spec = task_tool_spec();
                    let task_agent_blocked = engine
                        .agent_by_name(active_agent_name.as_deref())
                        .is_some_and(|agent| {
                            agent.read_only && engine.config.config.subagents.allow_action_tools
                        });
                    if engine.config.config.subagents.enabled
                        && !(mode == Mode::Spark
                            && engine.config.config.subagents.allow_action_tools)
                        && !task_agent_blocked
                        && engine.tool_allowed_by_agent(active_agent_name.as_deref(), &task_spec)
                        && engine.tool_allowed_by_model(&active_model, &task_spec)
                    {
                        tools.push(ToolSchema {
                            name: "task".to_string(),
                            description: "Run 1-8 parallel read-only subagents; each returns a concise result. Args: prompt or tasks[{prompt, model?}].".to_string(),
                            parameters: serde_json::json!({
                                "type": "object",
                                "properties": {
                                    "prompt": {"type": "string"},
                                    "tasks": {
                                        "type": "array",
                                        "items": {
                                            "type": "object",
                                            "properties": {
                                                "prompt": {"type": "string"},
                                                "model": {"type": "string"}
                                            },
                                            "required": ["prompt"]
                                        }
                                    }
                                }
                            }),
                        });
                    }
                    tools.push(ToolSchema {
                        name: "ask_user".to_string(),
                        description: "Ask the user a multiple-choice question (2-4 options) with an optional recommended answer. Args: question, options[], recommended?.".to_string(),
                        parameters: serde_json::json!({
                            "type": "object",
                            "properties": {
                                "question": {"type": "string"},
                                "options": {
                                    "type": "array",
                                    "items": {"type": "string"},
                                    "minItems": 2,
                                    "maxItems": 4
                                },
                                "recommended": {"type": "string"}
                            },
                            "required": ["question", "options"]
                        }),
                    });
                    let window = engine.effective_context_window(&active_model) as usize;
                    let trigger_percent = engine.config.config.compaction.trigger_percent as usize;
                    let messages_snapshot = engine
                        .sessions
                        .get(&session_id)
                        .map(|session| session.messages.clone())
                        .unwrap_or_default();
                    let estimate = estimate_tokens(&messages_snapshot) as usize;
                    let auto_trigger = match engine.autocompact(&session_id) {
                        Some(limit) => estimate >= limit as usize,
                        None => {
                            engine.config.config.compaction.auto
                                && trigger_percent > 0
                                && estimate * 100 >= window * trigger_percent
                        }
                    };
                    let candidates = engine.candidate_targets(
                        active_agent_name.as_deref(),
                        model_override.as_ref(),
                    );
                    let retry_cfg = engine.config.config.retry.clone();
                    let config_snapshot = engine.config.clone();
                    (
                        mode,
                        tools,
                        auto_trigger,
                        candidates,
                        retry_cfg,
                        config_snapshot,
                        active_model,
                        messages_snapshot,
                    )
                })
                .await;

        let mut messages_snapshot = messages_snapshot;
        if auto_trigger {
            let info =
                compact_with_access(access, &session_id, None, model_override.as_ref()).await?;
            let _ = events.send(TurnEvent::ContextCompacted {
                summary: info.summary,
                tokens_before: info.tokens_before,
                tokens_after: info.tokens_after,
            });
            messages_snapshot = access
                .with_engine(|engine| {
                    engine
                        .sessions
                        .get(&session_id)
                        .map(|session| session.messages.clone())
                        .unwrap_or_default()
                })
                .await;
        }

        let max_retries = retry_cfg.max_retries.min(5) as usize;
        let stall_ms = retry_cfg.stream_stall_timeout_ms;
        let mut success: Option<(AttemptResult, AttemptTarget)> = None;
        let mut cancelled_attempt: Option<AttemptResult> = None;
        let mut context_error: Option<(String, Option<u32>)> = None;
        let mut partial_failure = false;

        'candidates: for (index, target) in candidates.iter().enumerate() {
            let mut attempt_no = 0usize;
            loop {
                attempt_no += 1;
                let started = Instant::now();
                let result = stream_attempt_with(
                    target,
                    stall_ms,
                    &AttemptInput {
                        messages: &messages_snapshot,
                        tools: &tools,
                        events: &events,
                        cancel: &cancel,
                        system: &system_prompt,
                    },
                )
                .await;
                let duration_ms = started.elapsed().as_millis() as u64;
                let action = if result.cancelled {
                    "cancelled"
                } else if result.error.is_none() {
                    "request"
                } else {
                    "error"
                };
                write_provider_log(
                    &config_snapshot,
                    ProviderLog {
                        session_id: &session_id,
                        turn_id: &turn_id,
                        provider_id: &target.provider_id,
                        model: &target.model,
                        action,
                        attempt: attempt_no,
                        duration_ms,
                        error: result.error.as_deref(),
                        messages: &messages_snapshot,
                        tools: &tools,
                    },
                );
                if result.cancelled {
                    cancelled_attempt = Some(result);
                    break 'candidates;
                }
                if result.error.is_none() {
                    success = Some((result, target.clone()));
                    break 'candidates;
                }
                let error = result.error.clone().unwrap_or_default();
                if result.emitted_any {
                    // A partial streamed response is never retried or replayed.
                    partial_failure = true;
                    break 'candidates;
                }
                let kind = apatracode_providers::fallback::classify_text(&error);
                if kind == apatracode_providers::fallback::FailureKind::ContextTooLong {
                    let limit = apatracode_providers::fallback::parse_context_limit(&error);
                    context_error = Some((error, limit));
                    break 'candidates;
                }
                let retryable = apatracode_providers::fallback::is_retryable(kind);
                if retryable && attempt_no <= max_retries {
                    write_provider_log(
                        &config_snapshot,
                        ProviderLog {
                            session_id: &session_id,
                            turn_id: &turn_id,
                            provider_id: &target.provider_id,
                            model: &target.model,
                            action: "retry",
                            attempt: attempt_no,
                            duration_ms,
                            error: Some(&error),
                            messages: &messages_snapshot,
                            tools: &tools,
                        },
                    );
                    let shift = attempt_no.saturating_sub(1).min(6) as u32;
                    let delay = retry_cfg.base_delay_ms.saturating_mul(1u64 << shift);
                    let sleep = tokio::time::sleep(Duration::from_millis(delay));
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            cancelled_attempt = Some(AttemptResult {
                                cancelled: true,
                                ..AttemptResult::default()
                            });
                            break 'candidates;
                        }
                        _ = sleep => {}
                    }
                    continue;
                }
                if index + 1 < candidates.len() {
                    let next = &candidates[index + 1];
                    let from = format!("{}:{}", target.provider_id, target.model);
                    let to = format!("{}:{}", next.provider_id, next.model);
                    write_provider_log(
                        &config_snapshot,
                        ProviderLog {
                            session_id: &session_id,
                            turn_id: &turn_id,
                            provider_id: &target.provider_id,
                            model: &target.model,
                            action: "fallback",
                            attempt: attempt_no,
                            duration_ms,
                            error: Some(&error),
                            messages: &messages_snapshot,
                            tools: &tools,
                        },
                    );
                    let _ = events.send(TurnEvent::ModelFallback {
                        from,
                        to,
                        reason: error,
                    });
                    break;
                }
                break 'candidates;
            }
        }

        if let Some(result) = cancelled_attempt {
            access
                .with_engine_mut(|engine| {
                    if !result.text.is_empty() {
                        engine.append_message(&session_id, Message::assistant(result.text))?;
                    }
                    engine.end_turn(&session_id, &turn_id, TurnEnd::Cancelled, &events)
                })
                .await?;
            return Ok(());
        }

        if let Some((_error, limit)) = context_error
            && context_retries < 2
        {
            context_retries += 1;
            if let Some(limit) = limit {
                access
                    .with_engine_mut(|engine| engine.learn_context_limit(&active_model, limit))
                    .await;
            }
            let keep_override = limit.map(|limit| ((limit as usize) / 4).max(100));
            let info =
                compact_with_access(access, &session_id, keep_override, model_override.as_ref())
                    .await?;
            let _ = events.send(TurnEvent::ContextCompacted {
                summary: info.summary,
                tokens_before: info.tokens_before,
                tokens_after: info.tokens_after,
            });
            continue 'steps;
        }

        let Some((result, target)) = success else {
            let should_continue = access
                .with_engine(|engine| {
                    !partial_failure
                        && engine.config.config.auto_continue.enabled
                        && auto_continue_retries
                            < engine.config.config.auto_continue.max_retries.min(5)
                })
                .await;
            if should_continue {
                auto_continue_retries += 1;
                access
                    .with_engine_mut(|engine| {
                        engine.append_message(
                            &session_id,
                            Message::user("Continue from where you left off."),
                        )
                    })
                    .await?;
                continue 'steps;
            }
            return access
                .with_engine(|engine| {
                    engine.end_turn(&session_id, &turn_id, TurnEnd::Error, &events)
                })
                .await;
        };

        let assistant_text = result.text;
        let tool_calls = result.tool_calls;
        let estimated_input = estimate_request_tokens(&messages_snapshot, &tools);
        let estimated_output = (assistant_text.chars().count() / 4).max(1) as u32;
        let (input_tokens, output_tokens, cached_tokens) = match result.usage {
            Some((input, output, cached)) => (input, output, cached),
            None => (estimated_input, estimated_output, 0),
        };
        let (cost, goal_and_used) = access
            .with_engine_mut(|engine| {
                let cost = calculate_cost(
                    &engine.config.config,
                    &target.model,
                    input_tokens,
                    output_tokens,
                    cached_tokens,
                );
                let usage = engine.usage.entry(session_id.clone()).or_default();
                usage.input_tokens += input_tokens as u64;
                usage.output_tokens += output_tokens as u64;
                usage.cached_tokens += cached_tokens as u64;
                if let Some(cost) = cost {
                    usage.cost_usd += cost;
                }
                let used = usage.input_tokens + usage.output_tokens;
                let goal = engine.goals.get(&session_id).cloned();
                (cost, (goal, used))
            })
            .await;
        let _ = events.send(TurnEvent::Usage {
            input_tokens,
            output_tokens,
            cached_tokens,
            cost,
        });

        if tool_calls.is_empty() {
            if !assistant_text.is_empty() {
                access
                    .with_engine_mut(|engine| {
                        engine.append_message(&session_id, Message::assistant(assistant_text))
                    })
                    .await?;
            }
            if let (Some(goal), used) = goal_and_used
                && goal.active
            {
                let budget_exceeded = goal
                    .max_budget_tokens
                    .is_some_and(|budget| used >= budget as u64);
                if budget_exceeded {
                    access
                        .with_engine_mut(|engine| {
                            engine.goals.remove(&session_id);
                        })
                        .await;
                    let _ = events.send(TurnEvent::GoalStatus {
                        active: false,
                        turns: goal.turns,
                        max_turns: goal.max_turns,
                        message: "goal stopped at token budget".into(),
                    });
                } else {
                    let (ok, detail) = run_goal_check_with_access(
                        access,
                        &session_id,
                        &goal.check_command,
                        &cwd,
                        &cancel,
                    )
                    .await;
                    let turns = goal.turns + 1;
                    if ok {
                        access
                            .with_engine_mut(|engine| {
                                engine.goals.remove(&session_id);
                            })
                            .await;
                        let _ = events.send(TurnEvent::GoalStatus {
                            active: false,
                            turns,
                            max_turns: goal.max_turns,
                            message: "goal check passed".into(),
                        });
                    } else if turns >= goal.max_turns {
                        access
                            .with_engine_mut(|engine| {
                                engine.goals.remove(&session_id);
                            })
                            .await;
                        let _ = events.send(TurnEvent::GoalStatus {
                            active: false,
                            turns,
                            max_turns: goal.max_turns,
                            message: format!("goal stopped at max turns: {detail}"),
                        });
                    } else {
                        access
                            .with_engine_mut(|engine| {
                                if let Some(state) = engine.goals.get_mut(&session_id) {
                                    state.turns = turns;
                                }
                                let message = Message::user(format!(
                                    "Goal check failed: {detail}\nContinue improving toward the goal: {}",
                                    goal.goal
                                ));
                                engine.append_message(&session_id, message)
                            })
                            .await?;
                        let _ = events.send(TurnEvent::GoalStatus {
                            active: true,
                            turns,
                            max_turns: goal.max_turns,
                            message: format!("goal check failed: {detail}"),
                        });
                        continue 'steps;
                    }
                }
            }
            let queued = access
                .with_engine_mut(|engine| engine.pop_queued_for(&session_id))
                .await?;
            if let Some(next) = queued {
                access
                    .with_engine_mut(|engine| {
                        engine.append_message(&session_id, Message::user(next.content))
                    })
                    .await?;
                continue 'steps;
            }
            if !verification.is_empty() {
                let _ = events.send(TurnEvent::Verification {
                    commands: verification.clone(),
                });
            }
            run_plugin_hooks_with_access(access, &session_id, &cwd, "after_turn", &cancel, &events)
                .await?;
            return access
                .with_engine(|engine| {
                    engine.end_turn(&session_id, &turn_id, TurnEnd::Completed, &events)
                })
                .await;
        }

        let assistant = Message::assistant_tool_calls(tool_calls.clone(), assistant_text);
        access
            .with_engine_mut(|engine| engine.append_message(&session_id, assistant))
            .await?;

        for call in &tool_calls {
            let ctx = CallContext {
                session_id: &session_id,
                cwd: &cwd,
                mode,
                cancel: &cancel,
                turn_id: &turn_id,
                agent: active_agent_name.as_deref(),
            };
            let outcome =
                call_tool_with_access(access, call, &ctx, &events, model_override.as_ref()).await?;
            let Some((ok, content, change)) = outcome else {
                return Ok(());
            };
            if call.name == "run_command" {
                let command = call.arguments["command"].as_str().unwrap_or("").to_string();
                verification.push(VerificationEntry { command, ok });
            } else if ok
                && matches!(
                    call.name.as_str(),
                    "write_file" | "edit_file" | "apply_patch" | "move_file" | "delete_file"
                )
            {
                verification.clear();
            }
            let mut content = content;
            if call.name == "todo_write" {
                rounds_without_todo = 0;
                todo_reminded = false;
            } else {
                rounds_without_todo = rounds_without_todo.saturating_add(1);
                if rounds_without_todo >= 3
                    && !todo_reminded
                    && !apatracode_tools::todo::snapshot(ctx.cwd).is_empty()
                {
                    content.push_str(
                        "\n\n[todo reminder: update the task list with todo_write when steps finish]",
                    );
                    todo_reminded = true;
                }
            }
            let _ = events.send(TurnEvent::ToolResult {
                call_id: call.id.clone(),
                ok,
                content: content.clone(),
            });
            access
                .with_engine_mut(|engine| {
                    engine.append_message(&session_id, Message::tool(call.id.clone(), content))
                })
                .await?;
            if let Some(change) = change {
                let _ = events.send(change);
            }
        }
        let steered = access
            .with_engine_mut(|engine| {
                if engine.config.config.steering == SteeringMode::Steer {
                    engine.pop_queued_for(&session_id)
                } else {
                    Ok(None)
                }
            })
            .await?;
        if let Some(next) = steered {
            access
                .with_engine_mut(|engine| {
                    engine.append_message(&session_id, Message::user(next.content))
                })
                .await?;
        }
    }

    access
        .with_engine(|engine| engine.end_turn(&session_id, &turn_id, TurnEnd::Error, &events))
        .await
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

fn task_tool_spec() -> apatracode_tools::ToolSpec {
    apatracode_tools::ToolSpec {
        id: "task",
        description: "Run 1-8 parallel subagents",
        parameters: serde_json::Value::Null,
        risk: Risk::Read,
    }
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
        return glob_match(resource, pattern);
    }
    if pattern.is_empty() {
        return false;
    }
    if resource == pattern {
        return true;
    }
    let Some(rest) = resource.strip_prefix(pattern) else {
        return false;
    };
    pattern.ends_with('/') || rest.starts_with('/') || rest.starts_with(' ')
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

fn write_provider_log(state: &ConfigState, record: ProviderLog<'_>) {
    let config = &state.config.request_log;
    if !config.enabled || config.paused || !config.keep_on_device {
        return;
    }
    let Some(data_dir) = state.data_dir() else {
        return;
    };
    let mut entry = serde_json::json!({
        "session_id": record.session_id,
        "turn_id": record.turn_id,
        "provider_id": record.provider_id,
        "model": record.model,
        "action": record.action,
        "attempt": record.attempt,
        "duration_ms": record.duration_ms,
    });
    if let Some(error) = record.error {
        entry["error"] = serde_json::Value::String(error.to_string());
    }
    if config.include_headers {
        let mut headers: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        if let Some(resolved) = state.resolved_for(record.provider_id, record.model) {
            for (name, value) in &resolved.headers {
                headers.insert(name.clone(), value.clone());
            }
            if resolved.api_key.is_some() || !resolved.api_keys.is_empty() {
                let auth = match resolved.service {
                    apatracode_config::ProviderService::Anthropic => "x-api-key",
                    apatracode_config::ProviderService::Gemini => "x-goog-api-key",
                    apatracode_config::ProviderService::OpenRouter
                    | apatracode_config::ProviderService::OpenAiCompatible => "authorization",
                };
                headers
                    .entry(auth.to_string())
                    .or_insert_with(|| "***".to_string());
            }
        }
        entry["headers"] = apatracode_providers::debug_log::mask_headers(&headers);
    }
    if config.include_bodies {
        let tools: Vec<serde_json::Value> = record
            .tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                })
            })
            .collect();
        entry["body"] = serde_json::json!({
            "messages": record.messages,
            "tools": tools,
        });
    }
    let secrets = state.secrets();
    apatracode_providers::debug_log::append_entry(&data_dir, config, entry, &secrets);
}

fn estimate_request_tokens(messages: &[Message], tools: &[ToolSchema]) -> u32 {
    let tool_chars: usize = tools
        .iter()
        .map(|tool| {
            tool.name.chars().count()
                + tool.description.chars().count()
                + tool.parameters.to_string().chars().count()
        })
        .sum();
    estimate_tokens(messages) + (tool_chars / 4) as u32
}

fn calculate_cost(
    config: &apatracode_config::Config,
    model: &str,
    input_tokens: u32,
    output_tokens: u32,
    cached_tokens: u32,
) -> Option<f64> {
    let entry = config.model_entry(model)?;
    let input_price = entry.input_price?;
    let output_price = entry.output_price?;
    let cache_price = entry.cache_input_price.unwrap_or(input_price);
    let cached = cached_tokens.min(input_tokens) as f64;
    let billable_input = (input_tokens as f64 - cached).max(0.0);
    Some(
        billable_input / 1_000_000.0 * input_price
            + cached / 1_000_000.0 * cache_price
            + output_tokens as f64 / 1_000_000.0 * output_price,
    )
}

fn tool_filter_allows(filter: &ToolFilter, spec: &apatracode_tools::ToolSpec) -> bool {
    if filter
        .deny
        .iter()
        .any(|pattern| tool_pattern_matches(spec, pattern))
    {
        return false;
    }
    filter.allow.is_empty()
        || filter
            .allow
            .iter()
            .any(|pattern| tool_pattern_matches(spec, pattern))
}

fn tool_pattern_matches(spec: &apatracode_tools::ToolSpec, pattern: &str) -> bool {
    let pattern = pattern.trim();
    match pattern {
        "read" => spec.risk == Risk::Read,
        "write" | "edit" => spec.risk == Risk::Write,
        "delete" => spec.id == "delete_file",
        "shell" => matches!(
            spec.id,
            "run_command" | "run_command_background" | "list_background" | "kill_background"
        ),
        "network" => matches!(
            spec.id,
            "web_search" | "web_fetch" | "http_request" | "git_push" | "git_pull"
        ),
        glob => apatracode_skills::glob_match(spec.id, glob),
    }
}

#[cfg(test)]
mod rule_matches_tests {
    use super::{rule_matches, tool_filter_allows};
    use apatracode_config::ToolFilter;
    use apatracode_tools::{Risk, ToolSpec};

    fn spec(id: &'static str, risk: Risk) -> ToolSpec {
        ToolSpec {
            id,
            description: "",
            parameters: serde_json::json!({}),
            risk,
        }
    }

    #[test]
    fn plain_rules_match_at_path_or_argument_boundaries() {
        assert!(rule_matches("secrets/a.txt", "secrets"));
        assert!(rule_matches("secrets/sub/a.txt", "secrets/"));
        assert!(rule_matches("git status", "git"));
        assert!(rule_matches("src/a.rs", "src/a.rs"));
        assert!(!rule_matches("secrets-backup/a.txt", "secrets"));
        assert!(!rule_matches("github status", "git"));
        assert!(!rule_matches("anything", ""));
        assert!(rule_matches("secrets/a.txt", "secrets/*"));
    }

    #[test]
    fn tool_filter_policy_allows_and_denies_by_name_or_risk() {
        let read = spec("read_file", Risk::Read);
        let shell = spec("run_command", Risk::Execute);
        let default = ToolFilter::default();
        assert!(tool_filter_allows(&default, &read));
        assert!(tool_filter_allows(&default, &shell));
        let deny_shell = ToolFilter {
            allow: vec![],
            deny: vec!["shell".into()],
        };
        assert!(tool_filter_allows(&deny_shell, &read));
        assert!(!tool_filter_allows(&deny_shell, &shell));
        let allow_read = ToolFilter {
            allow: vec!["read_file".into()],
            deny: vec![],
        };
        assert!(tool_filter_allows(&allow_read, &read));
        assert!(!tool_filter_allows(&allow_read, &shell));
        let deny_wins = ToolFilter {
            allow: vec!["run_*".into()],
            deny: vec!["run_command".into()],
        };
        assert!(!tool_filter_allows(&deny_wins, &shell));
    }
}

#[cfg(test)]
mod cost_tests {
    use super::calculate_cost;
    use apatracode_config::{Config, ModelConfig};

    #[test]
    fn cost_uses_cache_price_for_cached_tokens_and_input_price_fallback() {
        let mut config = Config::default();
        config.providers.get_mut("openai").unwrap().models = vec![ModelConfig {
            id: "m".into(),
            context_window: Some(128_000),
            reasoning: false,
            vision: false,
            input_price: Some(10.0),
            output_price: Some(20.0),
            cache_input_price: Some(1.0),
            thinking: None,
            tools: Default::default(),
        }];
        let cost = calculate_cost(&config, "m", 1_000_000, 0, 400_000).unwrap();
        assert!((cost - 6.4).abs() < 1e-9, "{cost}");
        config.providers.get_mut("openai").unwrap().models[0].cache_input_price = None;
        let cost = calculate_cost(&config, "m", 1_000_000, 10, 400_000).unwrap();
        assert!((cost - 10.0002).abs() < 1e-9, "{cost}");
        assert!(calculate_cost(&config, "missing", 1, 1, 0).is_none());
    }
}
