//! Shared engine client: JSON-RPC over any async byte stream, plus the
//! default engine construction from environment variables.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use apatracode_core::{Engine, SessionStore};
use apatracode_protocol::rpc::Notification;
use apatracode_providers::Provider;
use apatracode_tools::{
    ApplyPatch, BackgroundKillTool, BackgroundListTool, BackgroundShell, BackgroundStartTool,
    DeleteFile, EditFile, FileHistoryTool, FileRestoreTool, ForgetTool, GitBranch, GitCheckout,
    GitCommit, GitDiff, GitLog, GitPull, GitPush, GitShow, GitStatus, Grep, HttpRequestTool,
    ListFiles, MoveFile, ReadFile, ReadToolOutputTool, RecallTool, RedactingRunCommand,
    ReferenceReadTool, Registry, RememberTool, TodoWriteTool, WebFetchTool, WebSearchTool,
    WriteFile,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

fn lock_pending(
    pending: &Pending,
) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Value>>> {
    pending.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("engine I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("the engine connection closed")]
    Closed,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("engine error: {0}")]
    Rpc(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("timed out after {0}s waiting for the engine")]
    Timeout(u64),
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

pub struct EngineClient {
    _child: Option<tokio::process::Child>,
    writer_tx: mpsc::UnboundedSender<String>,
    notifications: Option<mpsc::UnboundedReceiver<Notification>>,
    pending: Pending,
    next_id: u64,
}

impl EngineClient {
    /// Wraps any async reader/writer pair that carries line-delimited JSON-RPC.
    pub fn from_io<R, W>(reader: R, mut writer: W) -> EngineClient
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = writer_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if writer.write_all(b"\n").await.is_err() {
                    break;
                }
                let _ = writer.flush().await;
            }
        });

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let pending_reader = pending.clone();
        let (notif_tx, notif_rx) = mpsc::unbounded_channel::<Notification>();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if let Some(id) = value.get("id").and_then(Value::as_u64) {
                            let waiter = lock_pending(&pending_reader).remove(&id);
                            if let Some(tx) = waiter {
                                let _ = tx.send(value);
                            }
                        } else if value.get("method").is_some()
                            && let Ok(notification) = serde_json::from_value::<Notification>(value)
                        {
                            let _ = notif_tx.send(notification);
                        }
                    }
                }
            }
            // The engine went away: fail any request still waiting on a reply.
            lock_pending(&pending_reader).clear();
        });

        EngineClient {
            _child: None,
            writer_tx,
            notifications: Some(notif_rx),
            pending,
            next_id: 1,
        }
    }

    /// Spawns an engine process and talks to it over its piped stdio.
    pub fn spawn_child(exe: &Path, args: &[&str]) -> Result<EngineClient, ClientError> {
        let mut child = tokio::process::Command::new(exe)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ClientError::Protocol("engine stdin was not piped".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ClientError::Protocol("engine stdout was not piped".into()))?;
        let mut client = EngineClient::from_io(stdout, stdin);
        client._child = Some(child);
        Ok(client)
    }

    /// Spawns this executable in its hidden engine mode (used by the TUI).
    pub fn spawn_engine() -> Result<EngineClient, ClientError> {
        let exe = std::env::current_exe()?;
        EngineClient::spawn_child(&exe, &["--engine-stdio"])
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let (tx, rx) = oneshot::channel();
        lock_pending(&self.pending).insert(id, tx);
        let line = serde_json::to_string(&json!({
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(|err| ClientError::Protocol(err.to_string()))?;
        if self.writer_tx.send(line).is_err() {
            lock_pending(&self.pending).remove(&id);
            return Err(ClientError::Closed);
        }
        let response = match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => return Err(ClientError::Closed),
            Err(_) => {
                lock_pending(&self.pending).remove(&id);
                return Err(ClientError::Timeout(REQUEST_TIMEOUT.as_secs()));
            }
        };
        if let Some(error) = response.get("error").and_then(Value::as_object) {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_string();
            return Err(ClientError::Rpc(message));
        }
        Ok(response.get("result").cloned().unwrap_or(Value::Null))
    }

    pub async fn next_notification(&mut self) -> Option<Notification> {
        match self.notifications.as_mut() {
            Some(receiver) => receiver.recv().await,
            None => None,
        }
    }

    /// Hands the notification stream to a background task (the desktop keeps
    /// requests and notifications on separate tasks).
    pub fn take_notifications(&mut self) -> Option<mpsc::UnboundedReceiver<Notification>> {
        self.notifications.take()
    }
}

/// Where sessions live. `APATRACODE_DATA_DIR` overrides the platform default.
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("APATRACODE_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("Apatracode");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("apatracode");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local/share/apatracode");
    }
    PathBuf::from(".apatracode")
}

fn build_registry(
    config: &apatracode_config::Config,
    secrets: Vec<String>,
    data_dir: Option<std::path::PathBuf>,
) -> Arc<Registry> {
    let registry = Registry::new();
    registry.register(Arc::new(ReadFile));
    registry.register(Arc::new(WriteFile));
    registry.register(Arc::new(EditFile));
    registry.register(Arc::new(RedactingRunCommand::new(secrets)));
    registry.register(Arc::new(ListFiles));
    registry.register(Arc::new(Grep));
    registry.register(Arc::new(GitStatus));
    registry.register(Arc::new(GitDiff));
    registry.register(Arc::new(GitLog));
    registry.register(Arc::new(GitShow));
    registry.register(Arc::new(GitBranch));
    registry.register(Arc::new(GitCommit));
    registry.register(Arc::new(GitCheckout));
    registry.register(Arc::new(GitPush));
    registry.register(Arc::new(GitPull));
    registry.register(Arc::new(WebFetchTool));
    registry.register(Arc::new(HttpRequestTool));
    registry.register(Arc::new(WebSearchTool {
        config: config.web_search.clone(),
    }));
    registry.register(Arc::new(ReferenceReadTool {
        references: config.references.clone(),
    }));
    if config.memory.enabled {
        registry.register(Arc::new(RememberTool {
            config: config.memory.clone(),
        }));
        registry.register(Arc::new(RecallTool {
            config: config.memory.clone(),
        }));
        registry.register(Arc::new(ForgetTool {
            config: config.memory.clone(),
        }));
    }
    registry.register(Arc::new(apatracode_tools::CodeGraphTool));
    if !config.lsp.servers.is_empty() {
        registry.register(Arc::new(apatracode_tools::LspTool::new(config.lsp.clone())));
    }
    let shell = BackgroundShell::new();
    registry.register(Arc::new(BackgroundStartTool {
        shell: shell.clone(),
    }));
    registry.register(Arc::new(BackgroundListTool {
        shell: shell.clone(),
    }));
    registry.register(Arc::new(BackgroundKillTool { shell }));
    registry.register(Arc::new(TodoWriteTool));
    registry.register(Arc::new(ApplyPatch));
    registry.register(Arc::new(MoveFile));
    registry.register(Arc::new(DeleteFile));
    if let Some(data_dir) = &data_dir {
        let history = apatracode_tools::file_history::history_root(data_dir);
        registry.register(Arc::new(FileHistoryTool {
            root: history.clone(),
        }));
        registry.register(Arc::new(FileRestoreTool { root: history }));
        registry.register(Arc::new(ReadToolOutputTool {
            root: data_dir.join("tool-outputs"),
        }));
    }
    let catalog = apatracode_tools::SkillCatalog::new(data_dir, config.skills.clone());
    registry.register(Arc::new(apatracode_tools::SkillsListTool::new(
        catalog.clone(),
    )));
    registry.register(Arc::new(apatracode_tools::SkillViewTool::new(
        catalog.clone(),
    )));
    registry.register(Arc::new(apatracode_tools::SkillReadTool::new(catalog)));
    Arc::new(registry)
}

fn load_model() -> Result<(apatracode_config::Loaded, apatracode_config::ResolvedModel), ClientError>
{
    let dir = data_dir();
    let loaded =
        apatracode_config::load(&dir).map_err(|error| ClientError::Config(error.to_string()))?;
    let resolved = apatracode_config::resolve_model(&loaded.config, &loaded.credentials)
        .ok_or_else(|| {
            ClientError::Config(
                "no model configured (set APATRACODE_MODEL or defaultModel in config.jsonc)".into(),
            )
        })?;
    Ok((loaded, resolved))
}

/// Builds the engine from `config.jsonc` and credentials, connects configured
/// MCP servers, and applies `APATRACODE_*` environment overrides.
pub async fn engine_from_config() -> Result<Engine, ClientError> {
    let (loaded, resolved) = load_model()?;
    let model = resolved.model.clone();
    let dir = data_dir();
    let store = SessionStore::new(dir.join("sessions"));
    let mut secrets: Vec<String> = loaded.credentials.keys.values().cloned().collect();
    for pool in loaded.credentials.pools.values() {
        for entry in pool {
            if entry.enabled && !entry.key.is_empty() {
                secrets.push(entry.key.clone());
            }
        }
    }
    if let Ok(key) = std::env::var("APATRACODE_API_KEY") {
        secrets.push(key);
    }
    let registry = build_registry(&loaded.config, secrets, Some(dir.clone()));
    let mcp = Arc::new(apatracode_mcp::McpManager::new(registry.clone()));
    mcp.set_context(apatracode_mcp::secrets::SecretContext::new(
        loaded.credentials.clone(),
        None,
        Some(dir.clone()),
    ));
    mcp.sync_config(&loaded.config.mcp.servers, None, &[]).await;
    let provider: Arc<dyn Provider> = apatracode_providers::try_from_resolved(&resolved)
        .map_err(|error| ClientError::Config(error.to_string()))?;
    let state = apatracode_core::ConfigState {
        config: loaded.config,
        credentials: loaded.credentials,
        config_path: loaded.config_path,
    };
    Ok(Engine::new(provider, registry, store, model)
        .with_config(state)
        .with_mcp(mcp))
}
