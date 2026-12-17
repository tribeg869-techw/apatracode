//! Spawns `apatracode engine --stdio` and talks JSON-RPC over its pipes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use apatracode_protocol::rpc::Notification;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("could not start the engine: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("the engine connection closed")]
    Closed,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("engine error: {0}")]
    Rpc(String),
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

pub struct EngineClient {
    _child: tokio::process::Child,
    writer_tx: mpsc::UnboundedSender<String>,
    notifications: mpsc::UnboundedReceiver<Notification>,
    pending: Pending,
    next_id: u64,
}

impl EngineClient {
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let line = serde_json::to_string(&json!({
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(|err| ClientError::Protocol(err.to_string()))?;
        self.writer_tx.send(line).map_err(|_| ClientError::Closed)?;
        let response = rx.await.map_err(|_| ClientError::Closed)?;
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
        self.notifications.recv().await
    }
}

/// Spawns the engine as a child process of this binary.
pub fn spawn_engine() -> Result<EngineClient, ClientError> {
    let exe = std::env::current_exe()?;
    let mut child = tokio::process::Command::new(exe)
        .arg("engine")
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");

    let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(line) = writer_rx.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdin.write_all(b"\n").await.is_err() {
                break;
            }
            let _ = stdin.flush().await;
        }
    });

    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let pending_reader = pending.clone();
    let (notif_tx, notif_rx) = mpsc::unbounded_channel::<Notification>();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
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
                        let waiter = pending_reader.lock().unwrap().remove(&id);
                        if let Some(tx) = waiter {
                            let _ = tx.send(value);
                        }
                    } else if value.get("method").is_some() {
                        if let Ok(notification) = serde_json::from_value::<Notification>(value) {
                            let _ = notif_tx.send(notification);
                        }
                    }
                }
            }
        }
        // The engine went away: fail any request still waiting on a reply.
        pending_reader.lock().unwrap().clear();
    });

    Ok(EngineClient {
        _child: child,
        writer_tx,
        notifications: notif_rx,
        pending,
        next_id: 1,
    })
}

/// Where sessions live. `APATRACODE_DATA_DIR` overrides the platform default.
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("APATRACODE_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("Apatracode");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("apatracode");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local/share/apatracode");
    }
    PathBuf::from(".apatracode")
}
