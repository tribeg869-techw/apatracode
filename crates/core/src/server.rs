//! Line-delimited JSON-RPC server that fronts an [`Engine`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use apatracode_protocol::TurnEvent;
use apatracode_protocol::rpc::{self, ClientMessage, Notification, Request, Response};
use serde_json::json;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::engine::Engine;

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("server I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to encode JSON: {0}")]
    Json(#[from] serde_json::Error),
}

type SharedWriter<W> = Arc<Mutex<W>>;
type CancelMap = Arc<Mutex<HashMap<String, CancellationToken>>>;

async fn write_line<W: AsyncWrite + Unpin>(
    writer: &SharedWriter<W>,
    value: &impl serde::Serialize,
) -> Result<(), ServeError> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    let mut guard = writer.lock().await;
    guard.write_all(line.as_bytes()).await?;
    guard.flush().await?;
    Ok(())
}

pub async fn serve<R, W>(engine: Engine, mut input: R, output: W) -> Result<(), ServeError>
where
    R: AsyncBufRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let engine = Arc::new(Mutex::new(engine));
    let writer: SharedWriter<W> = Arc::new(Mutex::new(output));
    let cancels: CancelMap = Arc::new(Mutex::new(HashMap::new()));
    let mut line = String::new();

    loop {
        line.clear();
        if input.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        match rpc::parse_line(line.trim()) {
            Ok(ClientMessage::Request(request)) => {
                dispatch(request, &engine, &writer, &cancels).await?;
            }
            Ok(ClientMessage::Notification(_)) => {}
            Err(error) => {
                write_line(&writer, &Response::error(None, error.code, error.message)).await?;
            }
        }
    }
}

/// Requests that touch the engine run in their own task so the read loop keeps
/// reading: `turn/cancel` must be answerable while a turn holds the engine lock.
async fn dispatch<W: AsyncWrite + Unpin + Send + 'static>(
    request: Request,
    engine: &Arc<Mutex<Engine>>,
    writer: &SharedWriter<W>,
    cancels: &CancelMap,
) -> Result<(), ServeError> {
    match request.method.as_str() {
        rpc::TURN_CANCEL => {
            if let Some(turn_id) = request.params["turn_id"].as_str() {
                if let Some(token) = cancels.lock().await.get(turn_id) {
                    token.cancel();
                }
            }
            write_line(writer, &Response::ok(request.id, json!({}))).await?;
        }
        rpc::SESSION_NEW | rpc::SESSION_RESUME | rpc::TURN_START => {
            let engine = engine.clone();
            let writer = writer.clone();
            let cancels = cancels.clone();
            tokio::spawn(async move {
                let _ = handle_engine_request(request, &engine, &writer, &cancels).await;
            });
        }
        other => {
            write_line(
                writer,
                &Response::error(Some(request.id), -32601, format!("unknown method `{other}`")),
            )
            .await?;
        }
    }
    Ok(())
}

async fn handle_engine_request<W: AsyncWrite + Unpin + Send + 'static>(
    request: Request,
    engine: &Arc<Mutex<Engine>>,
    writer: &SharedWriter<W>,
    cancels: &CancelMap,
) -> Result<(), ServeError> {
    let id = request.id;
    match request.method.as_str() {
        rpc::SESSION_NEW => {
            let Some(cwd) = request.params["cwd"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`")).await;
            };
            let result = engine.lock().await.new_session(Path::new(&cwd));
            match result {
                Ok(session_id) => {
                    write_line(writer, &Response::ok(id, json!({ "session_id": session_id }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_RESUME => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `session_id`")).await;
            };
            let result = engine.lock().await.resume_session(&session_id);
            match result {
                Ok(session) => {
                    let payload = json!({
                        "session_id": session.id,
                        "cwd": session.cwd,
                        "messages": session.messages,
                    });
                    write_line(writer, &Response::ok(id, payload)).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::TURN_START => {
            let (Some(session_id), Some(prompt)) = (
                request.params["session_id"].as_str().map(str::to_string),
                request.params["prompt"].as_str().map(str::to_string),
            ) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "turn/start needs `session_id` and `prompt`"),
                )
                .await;
            };
            let known = engine.lock().await.has_session(&session_id);
            if !known {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, format!("unknown session `{session_id}`")),
                )
                .await;
            }
            let turn_id = uuid::Uuid::new_v4().to_string();
            let token = CancellationToken::new();
            cancels.lock().await.insert(turn_id.clone(), token.clone());
            write_line(writer, &Response::ok(id, json!({ "turn_id": turn_id }))).await?;

            let engine = engine.clone();
            let writer = writer.clone();
            let cancels = cancels.clone();
            let turn_id_for_task = turn_id.clone();
            tokio::spawn(async move {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<TurnEvent>();
                let forward_writer = writer.clone();
                let forward_session = session_id.clone();
                let forward_turn = turn_id_for_task.clone();
                let forward = tokio::spawn(async move {
                    while let Some(event) = rx.recv().await {
                        let notification = Notification {
                            method: rpc::TURN_EVENT.to_string(),
                            params: json!({
                                "session_id": forward_session,
                                "turn_id": forward_turn,
                                "event": event,
                            }),
                        };
                        let _ = write_line(&forward_writer, &notification).await;
                    }
                });

                {
                    let mut guard = engine.lock().await;
                    let _ = guard.run_turn(&session_id, prompt, tx, token).await;
                }
                let _ = forward.await;
                cancels.lock().await.remove(&turn_id_for_task);
            });
        }
        other => {
            write_line(
                writer,
                &Response::error(Some(id), -32601, format!("unknown method `{other}`")),
            )
            .await?;
        }
    }
    Ok(())
}
