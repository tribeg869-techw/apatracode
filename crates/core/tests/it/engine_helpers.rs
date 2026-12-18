use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_config::PermissionPreset;
use apatracode_core::{Approver, ConfigState, Engine, SessionStore};
use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEvent};
use apatracode_providers::{
    Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream, StopReason,
};
use apatracode_tools::{EditFile, Grep, ListFiles, ReadFile, Registry, RunCommand, WriteFile};
use futures_util::stream;
use tokio_util::sync::CancellationToken;

pub struct Scripted {
    replies: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    calls: Mutex<Vec<ProviderRequest>>,
}

impl Scripted {
    pub fn new(replies: Vec<Vec<Result<ProviderEvent, ProviderError>>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            calls: Mutex::new(Vec::new()),
        })
    }

    pub fn calls(&self) -> Vec<ProviderRequest> {
        self.calls.lock().unwrap().clone()
    }
}

impl Provider for Scripted {
    fn stream(&self, request: ProviderRequest) -> ProviderStream {
        self.calls.lock().unwrap().push(request);
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(stream::iter(reply))
    }
}

pub fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "apatracode-engine-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry.register(Arc::new(ReadFile));
    registry.register(Arc::new(WriteFile));
    registry.register(Arc::new(EditFile));
    registry.register(Arc::new(RunCommand));
    registry.register(Arc::new(ListFiles));
    registry.register(Arc::new(Grep));
    Arc::new(registry)
}

pub fn make_engine(provider: Arc<Scripted>, tag: &str) -> (Engine, SessionStore) {
    let store = SessionStore::new(temp_dir(tag).join("sessions"));
    let engine = Engine::new(provider, registry(), store.clone(), "test-model".into());
    (engine, store)
}

pub fn make_engine_approver(
    provider: Arc<Scripted>,
    tag: &str,
    approver: Arc<dyn Approver>,
) -> (Engine, SessionStore) {
    let store = SessionStore::new(temp_dir(tag).join("sessions"));
    let mut state = ConfigState::default();
    state.config.permission = PermissionPreset::Guard;
    let engine = Engine::new(provider, registry(), store.clone(), "test-model".into())
        .with_approver(approver)
        .with_config(state);
    (engine, store)
}

pub struct RecordingApprover {
    decisions: Mutex<VecDeque<ApprovalDecision>>,
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl RecordingApprover {
    pub fn new(decisions: Vec<ApprovalDecision>) -> Arc<Self> {
        Arc::new(Self {
            decisions: Mutex::new(decisions.into()),
            requests: Mutex::new(Vec::new()),
        })
    }

    pub fn requests(&self) -> Vec<ApprovalRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Approver for RecordingApprover {
    async fn approve(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().unwrap().push(request);
        self.decisions
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ApprovalDecision::Deny)
    }
}

pub async fn run_turn_text(engine: &mut Engine, session_id: &str, prompt: &str) -> Vec<TurnEvent> {
    run_turn_with(engine, session_id, prompt, CancellationToken::new()).await
}

pub async fn run_turn_with(
    engine: &mut Engine,
    session_id: &str,
    prompt: &str,
    token: CancellationToken,
) -> Vec<TurnEvent> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine
        .run_turn(session_id, prompt.to_string(), tx, token)
        .await
        .expect("turn");
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

pub fn text_reply(text: &str) -> Vec<Result<ProviderEvent, ProviderError>> {
    vec![
        Ok(ProviderEvent::TextDelta(text.to_string())),
        Ok(ProviderEvent::Finished {
            stop: StopReason::EndTurn,
        }),
    ]
}

pub fn tool_reply(
    id: &str,
    name: &str,
    arguments: serde_json::Value,
) -> Vec<Result<ProviderEvent, ProviderError>> {
    vec![
        Ok(ProviderEvent::ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments,
        }),
        Ok(ProviderEvent::Finished {
            stop: StopReason::ToolCalls,
        }),
    ]
}

pub fn cwd_with_file(tag: &str, name: &str, content: &str) -> PathBuf {
    let cwd = temp_dir(tag);
    std::fs::write(cwd.join(name), content).unwrap();
    cwd
}
