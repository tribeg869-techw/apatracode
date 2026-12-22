//! Line-delimited JSON-RPC server that fronts an [`Engine`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apatracode_protocol::rpc::{self, ClientMessage, Notification, Request, Response};
use apatracode_protocol::{ApprovalDecision, ApprovalRequest, QuestionRequest, TurnEvent};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::config_state::test_provider;
use crate::engine::{Approver, Asker, Engine, Mode, cancel_subagent_token};
use apatracode_config::PermissionPreset;

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("server I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to encode JSON: {0}")]
    Json(#[from] serde_json::Error),
}

type SharedWriter<W> = Arc<Mutex<W>>;
type CancelMap = Arc<Mutex<HashMap<String, CancellationToken>>>;
type ApprovalMap = Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>;
type QuestionMap = Arc<Mutex<HashMap<String, oneshot::Sender<Option<String>>>>>;
type SubagentCancelMap = Arc<Mutex<HashMap<String, CancellationToken>>>;
static SERVE_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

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

/// Approver that turns each request into an `approval/request` notification for
/// the connected client and waits for `approval/respond`.
struct RpcApprover<W> {
    writer: SharedWriter<W>,
    pending: ApprovalMap,
}

#[async_trait::async_trait]
impl<W: AsyncWrite + Unpin + Send + 'static> Approver for RpcApprover<W> {
    async fn approve(&self, request: ApprovalRequest) -> ApprovalDecision {
        let approval_id = request.approval_id.clone();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(approval_id.clone(), tx);
        let notification = Notification {
            method: rpc::APPROVAL_REQUEST.to_string(),
            params: serde_json::to_value(&request).unwrap_or(Value::Null),
        };
        if write_line(&self.writer, &notification).await.is_err() {
            self.pending.lock().await.remove(&approval_id);
            return ApprovalDecision::Deny;
        }
        rx.await.unwrap_or(ApprovalDecision::Deny)
    }
}

struct RpcAsker<W> {
    writer: SharedWriter<W>,
    pending: QuestionMap,
}

#[async_trait::async_trait]
impl<W: AsyncWrite + Unpin + Send + 'static> Asker for RpcAsker<W> {
    async fn ask(&self, request: QuestionRequest) -> Option<String> {
        let question_id = request.question_id.clone();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(question_id.clone(), tx);
        let notification = Notification {
            method: rpc::QUESTION_REQUEST.to_string(),
            params: serde_json::to_value(&request).unwrap_or(Value::Null),
        };
        if write_line(&self.writer, &notification).await.is_err() {
            self.pending.lock().await.remove(&question_id);
            return None;
        }
        rx.await.ok().flatten()
    }
}

pub async fn serve<R, W>(engine: Engine, mut input: R, output: W) -> Result<(), ServeError>
where
    R: AsyncBufRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let _ = SERVE_START.set(std::time::Instant::now());
    let writer: SharedWriter<W> = Arc::new(Mutex::new(output));
    let approvals: ApprovalMap = Arc::new(Mutex::new(HashMap::new()));
    let approver = Arc::new(RpcApprover {
        writer: writer.clone(),
        pending: approvals.clone(),
    });
    let questions: QuestionMap = Arc::new(Mutex::new(HashMap::new()));
    let asker = Arc::new(RpcAsker {
        writer: writer.clone(),
        pending: questions.clone(),
    });
    let engine = Arc::new(Mutex::new(engine.with_approver(approver).with_asker(asker)));
    let subagent_cancels: SubagentCancelMap = engine.lock().await.subagent_cancel_handle();
    let cancels: CancelMap = Arc::new(Mutex::new(HashMap::new()));
    let mut line = String::new();
    let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + std::time::Duration::from_secs(30),
        std::time::Duration::from_secs(30),
    );

    loop {
        line.clear();
        tokio::select! {
            read = input.read_line(&mut line) => {
                if read? == 0 {
                    return Ok(());
                }
            }
            _ = ticker.tick() => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| (duration.as_secs() / 60) as i64)
                        .unwrap_or(0);
                    let _ = crate::engine::run_due_automations_shared(&engine, now, None).await;
                });
                continue;
            }
        }
        match rpc::parse_line(line.trim()) {
            Ok(ClientMessage::Request(request)) => {
                dispatch(
                    request,
                    &engine,
                    &writer,
                    &cancels,
                    &approvals,
                    &questions,
                    &subagent_cancels,
                )
                .await?;
            }
            Ok(ClientMessage::Notification(_)) => {}
            Err(error) => {
                write_line(&writer, &Response::error(None, error.code, error.message)).await?;
            }
        }
    }
}

/// Requests that touch the engine run in their own task so the read loop keeps
/// reading: `turn/cancel` and `approval/respond` must be answerable while a turn
/// holds the engine lock.
async fn dispatch<W: AsyncWrite + Unpin + Send + 'static>(
    request: Request,
    engine: &Arc<Mutex<Engine>>,
    writer: &SharedWriter<W>,
    cancels: &CancelMap,
    approvals: &ApprovalMap,
    questions: &QuestionMap,
    subagent_cancels: &SubagentCancelMap,
) -> Result<(), ServeError> {
    match request.method.as_str() {
        rpc::TURN_CANCEL => {
            if let Some(turn_id) = request.params["turn_id"].as_str()
                && let Some(token) = cancels.lock().await.get(turn_id)
            {
                token.cancel();
            }
            write_line(writer, &Response::ok(request.id, json!({}))).await?;
        }
        rpc::SUBAGENT_CANCEL => {
            let call_id = request.params["call_id"]
                .as_str()
                .or_else(|| request.params["callId"].as_str())
                .map(str::to_string);
            let index = request.params["index"].as_u64().map(|value| value as u32);
            let (Some(call_id), Some(index)) = (call_id, index) else {
                return write_line(
                    writer,
                    &Response::error(Some(request.id), -32602, "missing `call_id` or `index`"),
                )
                .await;
            };
            let cancelled = cancel_subagent_token(subagent_cancels, &call_id, index).await;
            write_line(
                writer,
                &Response::ok(request.id, json!({ "cancelled": cancelled })),
            )
            .await?;
        }
        rpc::FILE_READ => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let path = request.params["path"].as_str().map(str::to_string);
            let (Some(cwd), Some(path)) = (cwd, path) else {
                return write_line(
                    writer,
                    &Response::error(Some(request.id), -32602, "missing `cwd` or `path`"),
                )
                .await;
            };
            let target = match apatracode_tools::resolve_in_cwd(Path::new(&cwd), &path) {
                Ok(target) => target,
                Err(err) => {
                    return write_line(
                        writer,
                        &Response::error(Some(request.id), -32000, err.to_string()),
                    )
                    .await;
                }
            };
            let bytes = match std::fs::read(&target) {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    write_line(
                        writer,
                        &Response::ok(
                            request.id,
                            json!({
                                "exists": false,
                                "path": path,
                                "content": "",
                                "sha256": null,
                            }),
                        ),
                    )
                    .await?;
                    return Ok(());
                }
                Err(err) => {
                    return write_line(
                        writer,
                        &Response::error(Some(request.id), -32000, err.to_string()),
                    )
                    .await;
                }
            };
            if bytes.len() > 2 * 1024 * 1024 {
                return write_line(
                    writer,
                    &Response::error(
                        Some(request.id),
                        -32000,
                        "file is too large for the editor (over 2 MB)",
                    ),
                )
                .await;
            }
            let Ok(content) = String::from_utf8(bytes) else {
                return write_line(
                    writer,
                    &Response::error(Some(request.id), -32000, "file is not UTF-8 text"),
                )
                .await;
            };
            let sha256 = apatracode_tools::file_util::sha256_hex(content.as_bytes());
            write_line(
                writer,
                &Response::ok(
                    request.id,
                    json!({
                        "exists": true,
                        "path": path,
                        "content": content,
                        "sha256": sha256,
                    }),
                ),
            )
            .await?;
        }
        rpc::FILE_WRITE => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let path = request.params["path"].as_str().map(str::to_string);
            let content = request.params["content"].as_str().map(str::to_string);
            let (Some(cwd), Some(path), Some(content)) = (cwd, path, content) else {
                return write_line(
                    writer,
                    &Response::error(
                        Some(request.id),
                        -32602,
                        "missing `cwd`, `path` or `content`",
                    ),
                )
                .await;
            };
            let base_sha256 = request.params["base_sha256"]
                .as_str()
                .or_else(|| request.params["baseSha256"].as_str())
                .map(str::to_string);
            let target = match apatracode_tools::resolve_in_cwd(Path::new(&cwd), &path) {
                Ok(target) => target,
                Err(err) => {
                    return write_line(
                        writer,
                        &Response::error(Some(request.id), -32000, err.to_string()),
                    )
                    .await;
                }
            };
            if let Err(err) = apatracode_tools::file_util::ensure_not_symlink(&target, &path) {
                return write_line(
                    writer,
                    &Response::error(Some(request.id), -32000, err.to_string()),
                )
                .await;
            }
            let current = std::fs::read(&target).ok();
            match (&base_sha256, &current) {
                (Some(base), Some(bytes)) => {
                    let current_hex = apatracode_tools::file_util::sha256_hex(bytes);
                    if &current_hex != base {
                        return write_line(
                            writer,
                            &Response::error(
                                Some(request.id),
                                -32000,
                                format!(
                                    "stale save: file changed on disk (current sha256 {current_hex})"
                                ),
                            ),
                        )
                        .await;
                    }
                }
                (Some(_), None) => {
                    return write_line(
                        writer,
                        &Response::error(
                            Some(request.id),
                            -32000,
                            "stale save: file no longer exists",
                        ),
                    )
                    .await;
                }
                (None, Some(_)) => {
                    return write_line(
                        writer,
                        &Response::error(
                            Some(request.id),
                            -32000,
                            "stale save: file already exists; reload before saving",
                        ),
                    )
                    .await;
                }
                (None, None) => {}
            }
            if let Err(err) = apatracode_tools::file_util::atomic_write(&target, content.as_bytes())
            {
                return write_line(writer, &Response::error(Some(request.id), -32000, err)).await;
            }
            let sha256 = apatracode_tools::file_util::sha256_hex(content.as_bytes());
            write_line(
                writer,
                &Response::ok(
                    request.id,
                    json!({ "ok": true, "path": path, "sha256": sha256 }),
                ),
            )
            .await?;
        }
        rpc::APPROVAL_RESPOND => {
            let approval_id = request.params["approval_id"].as_str().map(str::to_string);
            let decision =
                serde_json::from_value::<ApprovalDecision>(request.params["decision"].clone()).ok();
            let (Some(approval_id), Some(decision)) = (approval_id, decision) else {
                write_line(
                    writer,
                    &Response::error(
                        Some(request.id),
                        -32602,
                        "approval/respond needs `approval_id` and a valid `decision`",
                    ),
                )
                .await?;
                return Ok(());
            };
            let sender = approvals.lock().await.remove(&approval_id);
            match sender {
                Some(sender) => {
                    let _ = sender.send(decision);
                    write_line(writer, &Response::ok(request.id, json!({}))).await?;
                }
                None => {
                    write_line(
                        writer,
                        &Response::error(
                            Some(request.id),
                            -32000,
                            format!("unknown approval `{approval_id}`"),
                        ),
                    )
                    .await?;
                }
            }
        }
        rpc::QUESTION_RESPOND => {
            let question_id = request.params["question_id"].as_str().map(str::to_string);
            let Some(question_id) = question_id else {
                write_line(
                    writer,
                    &Response::error(Some(request.id), -32602, "missing `question_id`"),
                )
                .await?;
                return Ok(());
            };
            let answer = request.params.get("answer").and_then(|value| {
                if value.is_null() {
                    None
                } else {
                    value.as_str().map(str::to_string)
                }
            });
            let sender = questions.lock().await.remove(&question_id);
            match sender {
                Some(sender) => {
                    let _ = sender.send(answer);
                    write_line(writer, &Response::ok(request.id, json!({}))).await?;
                }
                None => {
                    write_line(
                        writer,
                        &Response::error(
                            Some(request.id),
                            -32000,
                            format!("unknown question `{question_id}`"),
                        ),
                    )
                    .await?;
                }
            }
        }
        rpc::SESSION_NEW
        | rpc::SESSION_RESUME
        | rpc::SESSION_SET_MODE
        | rpc::SESSION_SET_PERMISSION
        | rpc::SESSION_COMPACT
        | rpc::SESSION_SET_AUTOCOMPACT
        | rpc::SESSION_COST
        | rpc::SESSION_TODOS
        | rpc::SESSION_PIN
        | rpc::SESSION_FORK
        | rpc::QUEUE_ADD
        | rpc::QUEUE_LIST
        | rpc::QUEUE_REMOVE
        | rpc::QUEUE_UPDATE
        | rpc::QUEUE_REORDER
        | rpc::QUEUE_SEND_NOW
        | rpc::SESSION_SET_GOAL
        | rpc::SESSION_GOAL
        | rpc::SESSION_SET_AGENT
        | rpc::SESSION_RENAME
        | rpc::SESSION_ARCHIVE
        | rpc::SESSION_SEARCH
        | rpc::MEMORY_LIST
        | rpc::MEMORY_SAVE
        | rpc::MEMORY_REMOVE
        | rpc::BACKUP_EXPORT
        | rpc::BACKUP_PREVIEW
        | rpc::BACKUP_RESTORE
        | rpc::BACKUP_EXPORT_SETTINGS
        | rpc::BACKUP_RESTORE_SETTINGS
        | rpc::BACKUP_PREVIEW_SETTINGS
        | rpc::PLUGINS_LIST
        | rpc::PLUGINS_INSTALL
        | rpc::PLUGINS_UPDATE
        | rpc::PLUGINS_UNINSTALL
        | rpc::PLUGINS_SET_ENABLED
        | rpc::PLUGINS_NPM_INSTALL
        | rpc::PLUGINS_RUN_COMMAND
        | rpc::FILE_REWIND
        | rpc::PLUGINS_COMMANDS
        | rpc::AUTOMATION_LIST
        | rpc::AUTOMATION_ADD
        | rpc::AUTOMATION_REMOVE
        | rpc::AUTOMATION_SET_ENABLED
        | rpc::AUTOMATION_RUN_DUE
        | rpc::WORKSPACE_INIT_AGENTS
        | rpc::DOCTOR_RUN
        | rpc::SERVICE_STATUS
        | rpc::LOG_GET
        | rpc::LOG_CLEAR
        | rpc::LOG_EXPORT
        | rpc::CONFIG_GET
        | rpc::CONFIG_SET
        | rpc::PROVIDER_TEST
        | rpc::PROVIDER_MODELS
        | rpc::MCP_LIST
        | rpc::MCP_SET_SERVER
        | rpc::MCP_REMOVE_SERVER
        | rpc::MCP_RECONNECT
        | rpc::MCP_APPROVE
        | rpc::MCP_IMPORT
        | rpc::MCP_OAUTH_BEGIN
        | rpc::SKILLS_LIST
        | rpc::SKILLS_GET
        | rpc::SKILLS_SET_ENABLED
        | rpc::SKILLS_SAVE
        | rpc::SKILLS_DELETE
        | rpc::SESSION_LATEST
        | rpc::SESSION_LIST
        | rpc::TOOL_CALL
        | rpc::TOOLS_LIST
        | rpc::TURN_START => {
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
                &Response::error(
                    Some(request.id),
                    -32601,
                    format!("unknown method `{other}`"),
                ),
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
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`"))
                    .await;
            };
            let result = engine.lock().await.new_session(Path::new(&cwd));
            match result {
                Ok(session_id) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "session_id": session_id })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_RESUME => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let result = engine.lock().await.resume_session(&session_id);
            match result {
                Ok(session) => {
                    let payload = json!({
                        "session_id": session.id,
                        "cwd": session.cwd,
                        "messages": session.messages,
                        "agent": session.agent,
                        "title": session.title,
                        "archived": session.archived,
                    });
                    write_line(writer, &Response::ok(id, payload)).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_LATEST => {
            let Some(cwd) = request.params["cwd"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`"))
                    .await;
            };
            match engine.lock().await.resume_latest(Path::new(&cwd)) {
                Ok(Some(session)) => {
                    let payload = json!({
                        "session": {
                            "session_id": session.id,
                            "cwd": session.cwd,
                            "messages": session.messages,
                            "agent": session.agent,
                            "title": session.title,
                            "archived": session.archived,
                        }
                    });
                    write_line(writer, &Response::ok(id, payload)).await?;
                }
                Ok(None) => {
                    write_line(writer, &Response::ok(id, json!({ "session": null }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_SET_MODE => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let mode_value = request.params["mode"].as_str();
            let (Some(session_id), Some(mode_value)) = (session_id, mode_value) else {
                return write_line(
                    writer,
                    &Response::error(
                        Some(id),
                        -32602,
                        "session/set_mode needs `session_id` and `mode`",
                    ),
                )
                .await;
            };
            let Some(mode) = Mode::parse(mode_value) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "`mode` must be `build` or `plan`"),
                )
                .await;
            };
            match engine.lock().await.set_mode(&session_id, mode) {
                Ok(()) => {
                    write_line(writer, &Response::ok(id, json!({}))).await?;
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
                    &Response::error(
                        Some(id),
                        -32602,
                        "turn/start needs `session_id` and `prompt`",
                    ),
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

                let _ =
                    crate::engine::run_turn_shared(&engine, &session_id, prompt, tx, token).await;
                let _ = forward.await;
                cancels.lock().await.remove(&turn_id_for_task);
            });
        }
        rpc::TOOL_CALL => {
            let (Some(session_id), Some(tool)) = (
                request.params["session_id"].as_str().map(str::to_string),
                request.params["tool"].as_str().map(str::to_string),
            ) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "tool/call needs `session_id` and `tool`"),
                )
                .await;
            };
            let arguments = request.params["arguments"].clone();
            let arguments = if arguments.is_null() {
                json!({})
            } else {
                arguments
            };
            let prepared = engine.lock().await.prepare_read_tool(&session_id, &tool);
            let result = match prepared {
                Ok(Ok((tool, cwd))) => match tool.execute(arguments, &cwd).await {
                    Ok(output) => Ok(Ok(output.content)),
                    Err(err) => Ok(Err(err.to_string())),
                },
                Ok(Err(error)) => Ok(Err(error)),
                Err(error) => Err(error),
            };
            match result {
                Ok(Ok(content)) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": true, "content": content })),
                    )
                    .await?;
                }
                Ok(Err(error)) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": false, "content": "", "error": error })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_SET_PERMISSION => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let preset_value = request.params["permission"].as_str();
            let (Some(session_id), Some(preset_value)) = (session_id, preset_value) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id` or `permission`"),
                )
                .await;
            };
            let preset: PermissionPreset = match preset_value {
                "guard" => PermissionPreset::Guard,
                "forge" => PermissionPreset::Forge,
                "blaze" => PermissionPreset::Blaze,
                other => {
                    return write_line(
                        writer,
                        &Response::error(Some(id), -32602, format!("unknown permission `{other}`")),
                    )
                    .await;
                }
            };
            let result = engine.lock().await.set_permission(&session_id, preset);
            match result {
                Ok(()) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "permission": preset_value })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_COMPACT => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let result = crate::engine::compact_shared(engine, &session_id).await;
            match result {
                Ok(info) => {
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "summary": info.summary,
                                "tokens_before": info.tokens_before,
                                "tokens_after": info.tokens_after,
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_SET_AUTOCOMPACT => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let Some(session_id) = session_id else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let tokens = match request.params.get("tokens") {
                None | Some(Value::Null) => None,
                Some(value) => match value.as_u64().and_then(|tokens| u32::try_from(tokens).ok()) {
                    Some(tokens) if tokens > 0 => Some(tokens),
                    _ => {
                        return write_line(
                            writer,
                            &Response::error(
                                Some(id),
                                -32602,
                                "`tokens` must be a positive integer or null",
                            ),
                        )
                        .await;
                    }
                },
            };
            let result = engine.lock().await.set_autocompact(&session_id, tokens);
            match result {
                Ok(()) => {
                    write_line(writer, &Response::ok(id, json!({ "tokens": tokens }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_COST => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            match engine.lock().await.session_cost(&session_id) {
                Ok(cost) => {
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "tokens": cost.context_tokens,
                                "context_window": cost.context_window,
                                "messages": cost.messages,
                                "input_tokens": cost.input_tokens,
                                "output_tokens": cost.output_tokens,
                                "cached_tokens": cost.cached_tokens,
                                "cost": cost.cost_usd,
                                "breakdown": {
                                    "tools": cost.tools_tokens,
                                    "summary": cost.summary_tokens,
                                    "messages": cost.context_tokens.saturating_sub(cost.summary_tokens),
                                    "cache": cost.cached_tokens,
                                },
                                "estimated": cost.estimated,
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::WORKSPACE_INIT_AGENTS => {
            let Some(cwd) = request.params["cwd"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`"))
                    .await;
            };
            let path = Path::new(&cwd);
            if !path.is_dir() {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "workspace is not a directory"),
                )
                .await;
            }
            let file = path.join("AGENTS.md");
            if file.exists() {
                write_line(
                    writer,
                    &Response::ok(id, json!({ "created": false, "existed": true })),
                )
                .await?;
            } else {
                let template = "# Project instructions\n\nDescribe how agents should work in this repository: layout, commands, conventions and checks.\n";
                match std::fs::write(&file, template) {
                    Ok(()) => {
                        write_line(
                            writer,
                            &Response::ok(id, json!({ "created": true, "existed": false })),
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_line(writer, &Response::error(Some(id), -32000, err.to_string()))
                            .await?;
                    }
                }
            }
        }
        rpc::SERVICE_STATUS => {
            let guard = engine.lock().await;
            let uptime_ms = SERVE_START
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_millis() as u64;
            let info = json!({
                "version": env!("CARGO_PKG_VERSION"),
                "uptime_ms": uptime_ms,
                "pid": std::process::id(),
                "model": guard.model(),
                "sessions": guard.session_count(),
            });
            drop(guard);
            write_line(writer, &Response::ok(id, info)).await?;
        }
        rpc::DOCTOR_RUN => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let include_paths = request.params["include_paths"]
                .as_bool()
                .or_else(|| request.params["includePaths"].as_bool())
                .unwrap_or(false);
            let guard = engine.lock().await;
            let state = guard.config_state().clone();
            let mcp: Vec<(String, bool)> = guard
                .mcp()
                .list()
                .into_iter()
                .map(|status| (status.name.clone(), status.connected))
                .collect();
            let tool_count = guard.tool_specs().len();
            drop(guard);
            let checks = crate::doctor::run(
                &state,
                tool_count,
                &mcp,
                cwd.as_deref().map(Path::new),
                include_paths,
            );
            let report = crate::doctor::report(&checks, &state.secrets());
            let checks_json: Vec<Value> = checks
                .iter()
                .map(crate::doctor::DoctorCheck::to_json)
                .collect();
            write_line(
                writer,
                &Response::ok(id, json!({ "checks": checks_json, "report": report })),
            )
            .await?;
        }
        rpc::LOG_GET => {
            let data_dir = engine.lock().await.config_state().data_dir();
            let entries = data_dir
                .as_deref()
                .map(apatracode_providers::debug_log::read_entries)
                .unwrap_or_default();
            write_line(writer, &Response::ok(id, json!({ "entries": entries }))).await?;
        }
        rpc::LOG_CLEAR => {
            let data_dir = engine.lock().await.config_state().data_dir();
            if let Some(data_dir) = data_dir {
                apatracode_providers::debug_log::clear(&data_dir);
            }
            write_line(writer, &Response::ok(id, json!({ "cleared": true }))).await?;
        }
        rpc::LOG_EXPORT => {
            let data_dir = engine.lock().await.config_state().data_dir();
            let text = data_dir
                .as_deref()
                .map(apatracode_providers::debug_log::export_text)
                .unwrap_or_default();
            write_line(writer, &Response::ok(id, json!({ "text": text }))).await?;
        }
        rpc::SESSION_TODOS => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let cwd = engine.lock().await.session_cwd(&session_id);
            let todos = cwd
                .as_deref()
                .map(apatracode_tools::todo::snapshot)
                .unwrap_or_default();
            write_line(writer, &Response::ok(id, json!({ "todos": todos }))).await?;
        }
        rpc::CONFIG_GET => {
            let state = engine.lock().await.config_state().sanitized();
            write_line(writer, &Response::ok(id, state)).await?;
        }
        rpc::CONFIG_SET => {
            let patch = request
                .params
                .get("config")
                .unwrap_or(&request.params)
                .clone();
            let mut guard = engine.lock().await;
            match guard.config_state_mut().apply_patch(&patch) {
                Ok(()) => {
                    let state = guard.config_state().sanitized();
                    write_line(writer, &Response::ok(id, state)).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32602, err.to_string())).await?;
                }
            }
        }
        rpc::PROVIDER_TEST => {
            let provider_id = request.params["provider_id"]
                .as_str()
                .or_else(|| request.params["providerId"].as_str())
                .map(str::to_string);
            let model = request.params["model"].as_str().map(str::to_string);
            let (Some(provider_id), Some(model)) = (provider_id, model) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `providerId` or `model`"),
                )
                .await;
            };
            let key_name = request.params["keyName"]
                .as_str()
                .or_else(|| request.params["key_name"].as_str())
                .map(str::to_string);
            let state = engine.lock().await.config_state().clone();
            match test_provider(&state, &provider_id, &model, key_name.as_deref()).await {
                Ok(models) => {
                    let details = crate::config_state::list_models_catalog(&state, &provider_id)
                        .await
                        .unwrap_or_default();
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({ "ok": true, "models": models, "details": details }),
                        ),
                    )
                    .await?;
                }
                Err(error) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": false, "error": error })),
                    )
                    .await?;
                }
            }
        }
        rpc::PROVIDER_MODELS => {
            let provider_id = request.params["provider_id"]
                .as_str()
                .or_else(|| request.params["providerId"].as_str())
                .map(str::to_string);
            let Some(provider_id) = provider_id else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `providerId`"),
                )
                .await;
            };
            let state = engine.lock().await.config_state().clone();
            match crate::config_state::list_models_catalog(&state, &provider_id).await {
                Ok(models) => {
                    let ids: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": true, "models": ids, "details": models })),
                    )
                    .await?;
                }
                Err(error) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": false, "error": error })),
                    )
                    .await?;
                }
            }
        }
        rpc::MCP_LIST => {
            let servers = engine.lock().await.mcp().list();
            write_line(writer, &Response::ok(id, json!({ "servers": servers }))).await?;
        }
        rpc::MCP_SET_SERVER => {
            let Some(name) = request.params["name"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `name`"))
                    .await;
            };
            let Some(config_value) = request.params.get("config").cloned() else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `config`"),
                )
                .await;
            };
            let config: apatracode_config::McpServerConfig =
                match serde_json::from_value(config_value) {
                    Ok(config) => config,
                    Err(err) => {
                        return write_line(
                            writer,
                            &Response::error(Some(id), -32602, err.to_string()),
                        )
                        .await;
                    }
                };
            let (manager, context) = {
                let mut guard = engine.lock().await;
                guard
                    .config_state_mut()
                    .config
                    .mcp
                    .servers
                    .insert(name.clone(), config.clone());
                if let Err(err) = guard.config_state().persist() {
                    return write_line(writer, &Response::error(Some(id), -32000, err.to_string()))
                        .await;
                }
                (
                    guard.mcp().clone(),
                    apatracode_mcp::secrets::SecretContext::new(
                        guard.config_state().credentials.clone(),
                        None,
                        guard.config_state().data_dir(),
                    ),
                )
            };
            manager.set_context(context);
            manager.set_server(&name, config).await;
            let status = manager
                .list()
                .into_iter()
                .find(|status| status.name == name);
            write_line(writer, &Response::ok(id, json!({ "server": status }))).await?;
        }
        rpc::MCP_REMOVE_SERVER => {
            let Some(name) = request.params["name"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `name`"))
                    .await;
            };
            let manager = {
                let mut guard = engine.lock().await;
                guard.config_state_mut().config.mcp.servers.remove(&name);
                if let Err(err) = guard.config_state().persist() {
                    return write_line(writer, &Response::error(Some(id), -32000, err.to_string()))
                        .await;
                }
                guard.mcp().clone()
            };
            manager.remove_server(&name);
            write_line(writer, &Response::ok(id, json!({}))).await?;
        }
        rpc::MCP_RECONNECT => {
            let Some(name) = request.params["name"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `name`"))
                    .await;
            };
            let (manager, context) = {
                let guard = engine.lock().await;
                (
                    guard.mcp().clone(),
                    apatracode_mcp::secrets::SecretContext::new(
                        guard.config_state().credentials.clone(),
                        None,
                        guard.config_state().data_dir(),
                    ),
                )
            };
            manager.set_context(context);
            match manager.reconnect(&name).await {
                Some(status) => {
                    write_line(writer, &Response::ok(id, json!({ "server": status }))).await?;
                }
                None => {
                    write_line(
                        writer,
                        &Response::error(Some(id), -32000, format!("unknown server `{name}`")),
                    )
                    .await?;
                }
            }
        }
        rpc::MCP_APPROVE => {
            let Some(name) = request.params["name"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `name`"))
                    .await;
            };
            let (manager, context) = {
                let guard = engine.lock().await;
                (
                    guard.mcp().clone(),
                    apatracode_mcp::secrets::SecretContext::new(
                        guard.config_state().credentials.clone(),
                        None,
                        guard.config_state().data_dir(),
                    ),
                )
            };
            manager.set_context(context);
            match manager.approve(&name).await {
                Some(status) => {
                    write_line(writer, &Response::ok(id, json!({ "server": status }))).await?;
                }
                None => {
                    write_line(
                        writer,
                        &Response::error(Some(id), -32000, format!("unknown server `{name}`")),
                    )
                    .await?;
                }
            }
        }
        rpc::MCP_OAUTH_BEGIN => {
            let Some(name) = request.params["name"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `name`"))
                    .await;
            };
            let (manager, context, redirect_port) = {
                let guard = engine.lock().await;
                (
                    guard.mcp().clone(),
                    apatracode_mcp::secrets::SecretContext::new(
                        guard.config_state().credentials.clone(),
                        None,
                        guard.config_state().data_dir(),
                    ),
                    guard.config_state().config.oauth.redirect_port,
                )
            };
            manager.set_context(context);
            match manager.begin_sign_in_on(&name, redirect_port).await {
                Ok(url) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "authorization_url": url })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::MCP_IMPORT => {
            let Some(text) = request.params["text"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `text`"))
                    .await;
            };
            let servers = match apatracode_mcp::import::parse_import(&text) {
                Ok(servers) => servers,
                Err(err) => {
                    return write_line(writer, &Response::error(Some(id), -32602, err.to_string()))
                        .await;
                }
            };
            let (manager, context) = {
                let mut guard = engine.lock().await;
                for (name, config) in &servers {
                    guard
                        .config_state_mut()
                        .config
                        .mcp
                        .servers
                        .insert(name.clone(), config.clone());
                }
                if let Err(err) = guard.config_state().persist() {
                    return write_line(writer, &Response::error(Some(id), -32000, err.to_string()))
                        .await;
                }
                (
                    guard.mcp().clone(),
                    apatracode_mcp::secrets::SecretContext::new(
                        guard.config_state().credentials.clone(),
                        None,
                        guard.config_state().data_dir(),
                    ),
                )
            };
            manager.set_context(context);
            for (name, config) in servers {
                manager.set_server(&name, config).await;
            }
            let statuses = manager.list();
            write_line(writer, &Response::ok(id, json!({ "servers": statuses }))).await?;
        }
        rpc::TOOLS_LIST => {
            let specs = engine.lock().await.tool_specs();
            let tools: Vec<Value> = specs
                .into_iter()
                .map(|spec| {
                    json!({
                        "id": spec.id,
                        "description": spec.description,
                        "risk": match spec.risk {
                            apatracode_tools::Risk::Read => "read",
                            apatracode_tools::Risk::Write => "write",
                            apatracode_tools::Risk::Execute => "execute",
                        },
                    })
                })
                .collect();
            write_line(writer, &Response::ok(id, json!({ "tools": tools }))).await?;
        }
        rpc::SKILLS_LIST => {
            let Some(cwd) = request.params["cwd"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`"))
                    .await;
            };
            let (data_dir, skills_config) = {
                let guard = engine.lock().await;
                (
                    guard.config_state().data_dir(),
                    guard.config_state().config.skills.clone(),
                )
            };
            match crate::skills::discover(Path::new(&cwd), data_dir.as_deref(), &skills_config) {
                Ok(skills) => {
                    let items: Vec<Value> = skills
                        .into_iter()
                        .map(|skill| {
                            json!({
                                "name": skill.name,
                                "description": skill.description,
                                "topic": skill.topic,
                                "source": skill.source.as_str(),
                                "enabled": skill.enabled,
                                "files": skill.files,
                            })
                        })
                        .collect();
                    write_line(writer, &Response::ok(id, json!({ "skills": items }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SKILLS_GET => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let name = request.params["name"].as_str().map(str::to_string);
            let (Some(cwd), Some(name)) = (cwd, name) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `cwd` or `name`"),
                )
                .await;
            };
            let (data_dir, skills_config) = {
                let guard = engine.lock().await;
                (
                    guard.config_state().data_dir(),
                    guard.config_state().config.skills.clone(),
                )
            };
            match crate::skills::get(Path::new(&cwd), data_dir.as_deref(), &skills_config, &name) {
                Ok(Some(skill)) => {
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "name": skill.name,
                                "description": skill.description,
                                "topic": skill.topic,
                                "content": skill.content,
                                "source": skill.source.as_str(),
                                "enabled": skill.enabled,
                                "files": skill.files,
                            }),
                        ),
                    )
                    .await?;
                }
                Ok(None) => {
                    write_line(
                        writer,
                        &Response::error(Some(id), -32000, format!("unknown skill `{name}`")),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SKILLS_SET_ENABLED => {
            let name = request.params["name"].as_str().map(str::to_string);
            let enabled = request.params["enabled"].as_bool();
            let (Some(name), Some(enabled)) = (name, enabled) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `name` or `enabled`"),
                )
                .await;
            };
            let mut guard = engine.lock().await;
            if enabled {
                guard
                    .config_state_mut()
                    .config
                    .skills
                    .disable
                    .retain(|entry| entry != &name);
            } else if !guard
                .config_state()
                .config
                .skills
                .disable
                .iter()
                .any(|entry| entry == &name)
            {
                guard
                    .config_state_mut()
                    .config
                    .skills
                    .disable
                    .push(name.clone());
            }
            match guard.config_state().persist() {
                Ok(()) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "name": name, "enabled": enabled })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SKILLS_SAVE => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let name = request.params["name"].as_str().map(str::to_string);
            let content = request.params["content"].as_str().map(str::to_string);
            let (Some(cwd), Some(name), Some(content)) = (cwd, name, content) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `cwd`, `name` or `content`"),
                )
                .await;
            };
            let (data_dir, skills_config) = {
                let guard = engine.lock().await;
                (
                    guard.config_state().data_dir(),
                    guard.config_state().config.skills.clone(),
                )
            };
            let cwd_path = Path::new(&cwd);
            let existing = crate::skills::get(cwd_path, data_dir.as_deref(), &skills_config, &name)
                .ok()
                .flatten();
            let target_dir = match &existing {
                Some(skill) if skill.source == crate::skills::SkillSource::Workspace => {
                    skill.root.clone()
                }
                Some(skill) if skill.source == crate::skills::SkillSource::User => {
                    skill.root.clone()
                }
                Some(skill) if skill.source == crate::skills::SkillSource::Extra => Some(
                    cwd_path
                        .join(".apatracode")
                        .join("skills")
                        .join(safe_dir_name(&name)),
                ),
                _ => data_dir
                    .as_ref()
                    .map(|dir| dir.join("skills").join(safe_dir_name(&name))),
            };
            let Some(target_dir) = target_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no writable skills directory"),
                )
                .await;
            };
            let result = (|| -> Result<(), String> {
                if content.len() > 512 * 1024 {
                    return Err("skill content is too large".into());
                }
                std::fs::create_dir_all(&target_dir).map_err(|error| error.to_string())?;
                std::fs::write(target_dir.join("SKILL.md"), &content)
                    .map_err(|error| error.to_string())
            })();
            match result {
                Ok(()) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "name": name, "saved": true })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::SKILLS_DELETE => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let name = request.params["name"].as_str().map(str::to_string);
            let (Some(cwd), Some(name)) = (cwd, name) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `cwd` or `name`"),
                )
                .await;
            };
            let (data_dir, skills_config) = {
                let guard = engine.lock().await;
                (
                    guard.config_state().data_dir(),
                    guard.config_state().config.skills.clone(),
                )
            };
            match crate::skills::get(Path::new(&cwd), data_dir.as_deref(), &skills_config, &name) {
                Ok(Some(skill))
                    if matches!(
                        skill.source,
                        crate::skills::SkillSource::User | crate::skills::SkillSource::Workspace
                    ) =>
                {
                    let result = match &skill.root {
                        Some(root) => {
                            std::fs::remove_dir_all(root).map_err(|error| error.to_string())
                        }
                        None => Err("skill has no directory".to_string()),
                    };
                    match result {
                        Ok(()) => {
                            write_line(
                                writer,
                                &Response::ok(id, json!({ "name": name, "deleted": true })),
                            )
                            .await?;
                        }
                        Err(err) => {
                            write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                        }
                    }
                }
                Ok(Some(_)) => {
                    write_line(
                        writer,
                        &Response::error(
                            Some(id),
                            -32000,
                            "only user and workspace skills can be deleted",
                        ),
                    )
                    .await?;
                }
                Ok(None) => {
                    write_line(
                        writer,
                        &Response::error(Some(id), -32000, format!("unknown skill `{name}`")),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_SET_GOAL => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let goal_value = request.params.get("goal");
            let goal = match goal_value {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let Some(goal) = value.as_str().map(str::to_string) else {
                        return write_line(
                            writer,
                            &Response::error(Some(id), -32602, "`goal` must be a string or null"),
                        )
                        .await;
                    };
                    if goal.trim().is_empty() {
                        None
                    } else {
                        let Some(check) = request.params["check_command"]
                            .as_str()
                            .or_else(|| request.params["checkCommand"].as_str())
                            .map(str::to_string)
                        else {
                            return write_line(
                                writer,
                                &Response::error(Some(id), -32602, "missing `check_command`"),
                            )
                            .await;
                        };
                        let max_turns = match request.params["max_turns"]
                            .as_u64()
                            .or_else(|| request.params["maxTurns"].as_u64())
                            .unwrap_or(5)
                        {
                            value if value <= u32::MAX as u64 => value as u32,
                            _ => {
                                return write_line(
                                    writer,
                                    &Response::error(Some(id), -32602, "`max_turns` is too large"),
                                )
                                .await;
                            }
                        };
                        let budget = match request.params["max_budget_tokens"]
                            .as_u64()
                            .or_else(|| request.params["maxBudgetTokens"].as_u64())
                        {
                            Some(value) => match u32::try_from(value) {
                                Ok(budget) => Some(budget),
                                Err(_) => {
                                    return write_line(
                                        writer,
                                        &Response::error(
                                            Some(id),
                                            -32602,
                                            "`max_budget_tokens` is too large",
                                        ),
                                    )
                                    .await;
                                }
                            },
                            None => None,
                        };
                        Some((goal, check, max_turns, budget))
                    }
                }
            };
            match engine.lock().await.set_goal(&session_id, goal) {
                Ok(state) => {
                    let payload = match state {
                        Some(state) => json!({
                            "active": state.active,
                            "goal": state.goal,
                            "check_command": state.check_command,
                            "max_turns": state.max_turns,
                            "turns": state.turns,
                        }),
                        None => Value::Null,
                    };
                    write_line(writer, &Response::ok(id, json!({ "goal": payload }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_GOAL => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let guard = engine.lock().await;
            let goal = guard.goal(&session_id);
            let payload = match goal {
                Some(state) => json!({
                    "active": state.active,
                    "goal": state.goal,
                    "check_command": state.check_command,
                    "max_turns": state.max_turns,
                    "turns": state.turns,
                }),
                None => Value::Null,
            };
            write_line(writer, &Response::ok(id, json!({ "goal": payload }))).await?;
        }
        rpc::AUTOMATION_LIST => {
            let guard = engine.lock().await;
            let items = guard.automations().items.clone();
            write_line(writer, &Response::ok(id, json!({ "automations": items }))).await?;
        }
        rpc::AUTOMATION_ADD => {
            let Some(prompt) = request.params["prompt"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `prompt`"),
                )
                .await;
            };
            let Some(schedule_value) = request.params.get("schedule").cloned() else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `schedule`"),
                )
                .await;
            };
            let schedule: crate::automation::AutomationSchedule =
                match serde_json::from_value(schedule_value) {
                    Ok(schedule) => schedule,
                    Err(err) => {
                        return write_line(
                            writer,
                            &Response::error(Some(id), -32602, err.to_string()),
                        )
                        .await;
                    }
                };
            let workspace = request.params["workspace"].as_str().map(str::to_string);
            let model = request.params["model"].as_str().map(str::to_string);
            let unmetered_only = request.params["unmetered_only"]
                .as_bool()
                .or_else(|| request.params["unmeteredOnly"].as_bool())
                .unwrap_or(false);
            match engine.lock().await.add_automation_with_unmetered(
                prompt,
                schedule,
                workspace,
                model,
                unmetered_only,
            ) {
                Ok(automation) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "automation": automation })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32602, err.to_string())).await?;
                }
            }
        }
        rpc::AUTOMATION_REMOVE => {
            let Some(automation_id) = request.params["id"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `id`"))
                    .await;
            };
            match engine.lock().await.remove_automation(&automation_id) {
                Ok(removed) => {
                    write_line(writer, &Response::ok(id, json!({ "removed": removed }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::AUTOMATION_SET_ENABLED => {
            let automation_id = request.params["id"].as_str().map(str::to_string);
            let enabled = request.params["enabled"].as_bool();
            let (Some(automation_id), Some(enabled)) = (automation_id, enabled) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `id` or `enabled`"),
                )
                .await;
            };
            match engine
                .lock()
                .await
                .set_automation_enabled(&automation_id, enabled)
            {
                Ok(Some(automation)) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "automation": automation })),
                    )
                    .await?;
                }
                Ok(None) => {
                    write_line(
                        writer,
                        &Response::error(Some(id), -32000, "unknown automation"),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::AUTOMATION_RUN_DUE => {
            let now_minute = request.params["now_minute"]
                .as_i64()
                .or_else(|| request.params["nowMinute"].as_i64())
                .unwrap_or_else(|| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| (duration.as_secs() / 60) as i64)
                        .unwrap_or(0)
                });
            let metered = request.params["metered"].as_bool();
            let result =
                crate::engine::run_due_automations_shared(engine, now_minute, metered).await;
            match result {
                Ok(ran) => {
                    write_line(writer, &Response::ok(id, json!({ "ran": ran }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_PIN => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let pinned = request.params["pinned"].as_bool();
            let (Some(session_id), Some(pinned)) = (session_id, pinned) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id` or `pinned`"),
                )
                .await;
            };
            match engine.lock().await.set_pinned(&session_id, pinned) {
                Ok(()) => {
                    write_line(writer, &Response::ok(id, json!({ "pinned": pinned }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_FORK => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let up_to = request.params["up_to"].as_u64().map(|value| value as usize);
            match engine.lock().await.fork_session(&session_id, up_to) {
                Ok(session) => {
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "session_id": session.id,
                                "cwd": session.cwd,
                                "messages": session.messages,
                                "pinned": session.pinned,
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::QUEUE_ADD => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let content = request.params["content"].as_str().map(str::to_string);
            let (Some(session_id), Some(content)) = (session_id, content) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id` or `content`"),
                )
                .await;
            };
            match engine.lock().await.enqueue(&session_id, &content) {
                Ok(item) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "id": item.id, "content": item.content })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::QUEUE_LIST => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            match engine.lock().await.queued(&session_id) {
                Ok(items) => {
                    let items: Vec<Value> = items
                        .into_iter()
                        .map(|item| json!({ "id": item.id, "content": item.content }))
                        .collect();
                    write_line(writer, &Response::ok(id, json!({ "queue": items }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::QUEUE_REMOVE => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let item_id = request.params["id"].as_str().map(str::to_string);
            let (Some(session_id), Some(item_id)) = (session_id, item_id) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id` or `id`"),
                )
                .await;
            };
            match engine.lock().await.remove_queued(&session_id, &item_id) {
                Ok(removed) => {
                    write_line(writer, &Response::ok(id, json!({ "removed": removed }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::QUEUE_UPDATE => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let item_id = request.params["id"].as_str().map(str::to_string);
            let content = request.params["content"].as_str().map(str::to_string);
            let (Some(session_id), Some(item_id), Some(content)) = (session_id, item_id, content)
            else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`, `id` or `content`"),
                )
                .await;
            };
            match engine
                .lock()
                .await
                .update_queued(&session_id, &item_id, &content)
            {
                Ok(item) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "id": item.id, "content": item.content })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::QUEUE_REORDER => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let ids: Option<Vec<String>> = request.params["ids"].as_array().and_then(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().map(str::to_string))
                    .collect()
            });
            let Some(ids) = ids else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "`ids` must be a string list"),
                )
                .await;
            };
            match engine.lock().await.reorder_queued(&session_id, &ids) {
                Ok(items) => {
                    let items: Vec<Value> = items
                        .into_iter()
                        .map(|item| json!({ "id": item.id, "content": item.content }))
                        .collect();
                    write_line(writer, &Response::ok(id, json!({ "queue": items }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::QUEUE_SEND_NOW => {
            let session_id = request.params["session_id"].as_str().map(str::to_string);
            let item_id = request.params["id"].as_str().map(str::to_string);
            let (Some(session_id), Some(item_id)) = (session_id, item_id) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id` or `id`"),
                )
                .await;
            };
            match engine.lock().await.take_queued(&session_id, &item_id) {
                Ok(item) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "id": item.id, "content": item.content })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_SET_AGENT => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let agent = match request.params.get("agent") {
                None | Some(Value::Null) => None,
                Some(Value::String(name)) if name.trim().is_empty() => None,
                Some(Value::String(name)) => Some(name.trim().to_string()),
                Some(_) => {
                    return write_line(
                        writer,
                        &Response::error(Some(id), -32602, "`agent` must be a string or null"),
                    )
                    .await;
                }
            };
            match engine.lock().await.set_agent(&session_id, agent) {
                Ok(agent) => {
                    write_line(writer, &Response::ok(id, json!({ "agent": agent }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::MEMORY_LIST => {
            let Some(cwd) = request.params["cwd"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`"))
                    .await;
            };
            let folder = request.params["folder"].as_str();
            let entries: Vec<Value> =
                apatracode_tools::memory::list_entries(Path::new(&cwd), folder)
                    .into_iter()
                    .map(memory_entry_json)
                    .collect();
            write_line(writer, &Response::ok(id, json!({ "entries": entries }))).await?;
        }
        rpc::MEMORY_SAVE => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let content = request.params["content"].as_str().map(str::to_string);
            let (Some(cwd), Some(content)) = (cwd, content) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `cwd` or `content`"),
                )
                .await;
            };
            let folder = request.params["folder"].as_str().map(str::to_string);
            let keywords: Vec<String> = match request.params.get("keywords") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let mut out = Vec::new();
                    for item in items {
                        match item.as_str() {
                            Some(keyword) => out.push(keyword.to_string()),
                            None => {
                                return write_line(
                                    writer,
                                    &Response::error(
                                        Some(id),
                                        -32602,
                                        "`keywords` must be a string list",
                                    ),
                                )
                                .await;
                            }
                        }
                    }
                    out
                }
                Some(_) => {
                    return write_line(
                        writer,
                        &Response::error(Some(id), -32602, "`keywords` must be a string list"),
                    )
                    .await;
                }
            };
            let trigger_only = request.params["trigger_only"]
                .as_bool()
                .or_else(|| request.params["triggerOnly"].as_bool())
                .unwrap_or(false);
            let memory = engine.lock().await.config_state().config.memory.clone();
            let cwd_path = Path::new(&cwd);
            if let Some(value) = request
                .params
                .get("replace")
                .filter(|value| !value.is_null())
            {
                let (Some(old_folder), Some(old_content)) = (
                    value["folder"].as_str().map(str::to_string),
                    value["content"].as_str().map(str::to_string),
                ) else {
                    return write_line(
                        writer,
                        &Response::error(
                            Some(id),
                            -32602,
                            "`replace` needs `folder` and `content`",
                        ),
                    )
                    .await;
                };
                let target: String = old_content.split_whitespace().collect::<Vec<_>>().join(" ");
                let Some(old) = apatracode_tools::memory::list_entries(cwd_path, Some(&old_folder))
                    .into_iter()
                    .find(|entry| entry.content == target)
                else {
                    return write_line(
                        writer,
                        &Response::error(Some(id), -32000, "memory entry to replace was not found"),
                    )
                    .await;
                };
                if let Err(err) =
                    apatracode_tools::memory::remove_exact(cwd_path, &old.folder, &old.content)
                {
                    return write_line(writer, &Response::error(Some(id), -32000, err)).await;
                }
                match apatracode_tools::memory::remember(
                    cwd_path,
                    &memory,
                    &content,
                    folder.as_deref(),
                    &keywords,
                    trigger_only,
                ) {
                    Ok(entry) => {
                        write_line(
                            writer,
                            &Response::ok(id, json!({ "entry": memory_entry_json(entry) })),
                        )
                        .await?;
                    }
                    Err(err) => {
                        let _ = apatracode_tools::memory::remember(
                            cwd_path,
                            &memory,
                            &old.content,
                            Some(&old.folder),
                            &old.keywords,
                            old.trigger_only,
                        );
                        write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                    }
                }
                return Ok(());
            }
            match apatracode_tools::memory::remember(
                cwd_path,
                &memory,
                &content,
                folder.as_deref(),
                &keywords,
                trigger_only,
            ) {
                Ok(entry) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "entry": memory_entry_json(entry) })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::MEMORY_REMOVE => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let folder = request.params["folder"].as_str().map(str::to_string);
            let content = request.params["content"].as_str().map(str::to_string);
            let (Some(cwd), Some(folder), Some(content)) = (cwd, folder, content) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `cwd`, `folder` or `content`"),
                )
                .await;
            };
            let memory = engine.lock().await.config_state().config.memory.clone();
            if !memory.enabled {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "memory is disabled in config"),
                )
                .await;
            }
            match apatracode_tools::memory::remove_exact(Path::new(&cwd), &folder, &content) {
                Ok(removed) => {
                    write_line(writer, &Response::ok(id, json!({ "removed": removed }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::BACKUP_EXPORT => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let store_dir = {
                let guard = engine.lock().await;
                guard.store().dir().to_path_buf()
            };
            match crate::backup::export_chat(&store_dir, cwd.as_deref().map(Path::new)) {
                Ok(backup) => match crate::backup::encode_chat(&backup) {
                    Ok(archive) => {
                        write_line(
                            writer,
                            &Response::ok(
                                id,
                                json!({
                                    "archive": archive,
                                    "sessions": backup.sessions.len(),
                                    "memories": backup.memories.len(),
                                }),
                            ),
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                    }
                },
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::BACKUP_PREVIEW => {
            let Some(archive) = request.params["archive"].as_str() else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `archive`"),
                )
                .await;
            };
            match crate::backup::decode_chat(archive) {
                Ok(backup) => {
                    let session_files: Vec<&str> = backup
                        .sessions
                        .iter()
                        .map(|file| file.name.as_str())
                        .collect();
                    let memory_files: Vec<&str> = backup
                        .memories
                        .iter()
                        .map(|file| file.name.as_str())
                        .collect();
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "version": backup.version,
                                "sessions": backup.sessions.len(),
                                "memories": backup.memories.len(),
                                "session_files": session_files,
                                "memory_files": memory_files,
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::BACKUP_RESTORE => {
            let archive = request.params["archive"].as_str().map(str::to_string);
            let mode = request.params["mode"].as_str().map(str::to_string);
            let (Some(archive), Some(mode)) = (archive, mode) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `archive` or `mode`"),
                )
                .await;
            };
            let Some(mode) = crate::backup::RestoreMode::parse(&mode) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "`mode` must be skip or keep_both"),
                )
                .await;
            };
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let backup = match crate::backup::decode_chat(&archive) {
                Ok(backup) => backup,
                Err(err) => {
                    return write_line(writer, &Response::error(Some(id), -32000, err)).await;
                }
            };
            let store_dir = {
                let guard = engine.lock().await;
                guard.store().dir().to_path_buf()
            };
            match crate::backup::restore_chat(
                &backup,
                &store_dir,
                cwd.as_deref().map(Path::new),
                mode,
            ) {
                Ok(report) => {
                    write_line(writer, &Response::ok(id, report.to_json())).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::BACKUP_EXPORT_SETTINGS => {
            let Some(password) = request.params["password"].as_str() else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `password`"),
                )
                .await;
            };
            let include_secrets = request.params["include_secrets"]
                .as_bool()
                .or_else(|| request.params["includeSecrets"].as_bool())
                .unwrap_or(false);
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            match crate::backup::export_settings(&data_dir, include_secrets, password) {
                Ok(archive) => {
                    write_line(writer, &Response::ok(id, json!({ "archive": archive }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::BACKUP_PREVIEW_SETTINGS => {
            let archive = request.params["archive"].as_str().map(str::to_string);
            let password = request.params["password"].as_str().map(str::to_string);
            let (Some(archive), Some(password)) = (archive, password) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `archive` or `password`"),
                )
                .await;
            };
            match crate::backup::preview_settings(&archive, &password) {
                Ok(files) => {
                    write_line(writer, &Response::ok(id, json!({ "files": files }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::BACKUP_RESTORE_SETTINGS => {
            let archive = request.params["archive"].as_str().map(str::to_string);
            let password = request.params["password"].as_str().map(str::to_string);
            let mode = request.params["mode"].as_str().map(str::to_string);
            let (Some(archive), Some(password), Some(mode)) = (archive, password, mode) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `archive`, `password` or `mode`"),
                )
                .await;
            };
            let Some(mode) = crate::backup::RestoreMode::parse(&mode) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "`mode` must be skip or keep_both"),
                )
                .await;
            };
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            match crate::backup::restore_settings(&archive, &data_dir, &password, mode) {
                Ok(report) => {
                    let reloaded = crate::config_state::ConfigState::load(&data_dir).ok();
                    let mut reloaded_ok = false;
                    if let Some(loaded) = reloaded {
                        let mut guard = engine.lock().await;
                        *guard.config_state_mut() = loaded;
                        reloaded_ok = true;
                    }
                    let mut payload = report.to_json();
                    payload["reloaded"] = Value::Bool(reloaded_ok);
                    write_line(writer, &Response::ok(id, payload)).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::PLUGINS_LIST => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let (config, data_dir) = {
                let guard = engine.lock().await;
                (
                    guard.config_state().config.clone(),
                    guard.config_state().data_dir(),
                )
            };
            match apatracode_config::plugins::load_bundles(
                &config,
                data_dir.as_deref(),
                cwd.as_deref().map(Path::new),
            ) {
                Ok(bundles) => {
                    let installed = data_dir
                        .as_deref()
                        .map(apatracode_config::plugins::installed_plugins)
                        .unwrap_or_default();
                    let plugins: Vec<Value> = bundles
                        .iter()
                        .map(|bundle| {
                            let source = installed
                                .iter()
                                .find(|item| item.name == bundle.name)
                                .and_then(|item| item.source.clone());
                            json!({
                                "name": bundle.name,
                                "scope": match bundle.scope {
                                    apatracode_config::plugins::PluginScope::Global => "global",
                                    apatracode_config::plugins::PluginScope::Workspace => "workspace",
                                },
                                "enabled": bundle.enabled,
                                "description": bundle.description,
                                "version": bundle.version,
                                "directory": bundle.directory,
                                "skills": bundle.skills.is_some(),
                                "instructions": bundle.instructions.len(),
                                "mcp_servers": bundle
                                    .mcp
                                    .servers
                                    .keys()
                                    .cloned()
                                    .collect::<Vec<_>>(),
                                "source": source,
                                "agents": bundle.agents.keys().cloned().collect::<Vec<_>>(),
                                "commands": bundle
                                    .commands
                                    .iter()
                                    .map(|command| command.name.clone())
                                    .collect::<Vec<_>>(),
                            })
                        })
                        .collect();
                    write_line(writer, &Response::ok(id, json!({ "plugins": plugins }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::PLUGINS_INSTALL => {
            let source = request.params["source"].as_str().map(str::to_string);
            let url = request.params["url"].as_str().map(str::to_string);
            if source.is_none() && url.is_none() {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `source` or `url`"),
                )
                .await;
            }
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            let result: Result<apatracode_config::plugins::PluginBundle, String> = if let Some(
                url,
            ) = url
            {
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    Err("`url` must start with http:// or https://".to_string())
                } else {
                    match reqwest::Client::builder()
                        .timeout(std::time::Duration::from_secs(30))
                        .redirect(reqwest::redirect::Policy::limited(5))
                        .build()
                    {
                        Ok(client) => match client.get(&url).send().await {
                            Ok(response) => {
                                if !response.status().is_success() {
                                    Err(format!("download failed: HTTP {}", response.status()))
                                } else if response
                                    .content_length()
                                    .is_some_and(|length| length > 20 * 1024 * 1024)
                                {
                                    Err("archive is too large (over 20 MB)".to_string())
                                } else {
                                    match response.bytes().await {
                                        Ok(bytes) => {
                                            if bytes.len() > 20 * 1024 * 1024 {
                                                Err("archive is too large (over 20 MB)".to_string())
                                            } else {
                                                apatracode_config::plugins::install_archive_bytes(
                                                    &data_dir, &bytes,
                                                )
                                            }
                                        }
                                        Err(error) => Err(format!("download failed: {error}")),
                                    }
                                }
                            }
                            Err(error) => Err(format!("download failed: {error}")),
                        },
                        Err(error) => Err(format!("cannot build HTTP client: {error}")),
                    }
                }
            } else if let Some(source) = source {
                let path = Path::new(&source);
                if path.is_dir() {
                    apatracode_config::plugins::install_folder(&data_dir, path)
                } else if path.is_file() {
                    apatracode_config::plugins::install_archive(&data_dir, path)
                } else {
                    Err(format!("plugin source `{source}` was not found"))
                }
            } else {
                Err("missing `source` or `url`".to_string())
            };
            match result {
                Ok(bundle) => {
                    if let Ok(loaded) = crate::config_state::ConfigState::load(&data_dir) {
                        *engine.lock().await.config_state_mut() = loaded;
                    }
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "name": bundle.name,
                                "directory": bundle.directory,
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::PLUGINS_UPDATE => {
            let Some(name) = request.params["name"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `name`"))
                    .await;
            };
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            match apatracode_config::plugins::update_plugin(&data_dir, &name) {
                Ok(bundle) => {
                    if let Ok(loaded) = crate::config_state::ConfigState::load(&data_dir) {
                        *engine.lock().await.config_state_mut() = loaded;
                    }
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "name": bundle.name,
                                "version": bundle.version,
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::PLUGINS_UNINSTALL => {
            let Some(name) = request.params["name"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `name`"))
                    .await;
            };
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            match apatracode_config::plugins::uninstall_plugin(&data_dir, &name) {
                Ok(removed) => {
                    if let Ok(loaded) = crate::config_state::ConfigState::load(&data_dir) {
                        *engine.lock().await.config_state_mut() = loaded;
                    }
                    write_line(writer, &Response::ok(id, json!({ "removed": removed }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::PLUGINS_SET_ENABLED => {
            let name = request.params["name"].as_str().map(str::to_string);
            let enabled = request.params["enabled"].as_bool();
            let (Some(name), Some(enabled)) = (name, enabled) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `name` or `enabled`"),
                )
                .await;
            };
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            match apatracode_config::plugins::set_installed_enabled(&data_dir, &name, enabled) {
                Ok(bundle) => {
                    if let Ok(loaded) = crate::config_state::ConfigState::load(&data_dir) {
                        *engine.lock().await.config_state_mut() = loaded;
                    }
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "plugin": {
                                    "name": bundle.name,
                                    "enabled": bundle.enabled,
                                }
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::PLUGINS_COMMANDS => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let (config, data_dir) = {
                let guard = engine.lock().await;
                (
                    guard.config_state().config.clone(),
                    guard.config_state().data_dir(),
                )
            };
            match apatracode_config::plugins::plugin_commands(
                &config,
                data_dir.as_deref(),
                cwd.as_deref().map(Path::new),
            ) {
                Ok(commands) => {
                    let items: Vec<Value> = commands
                        .into_iter()
                        .map(|command| {
                            json!({
                                "name": command.name,
                                "description": command.description,
                                "prompt": command.prompt,
                                "shell": command.shell,
                                "plugin": command.plugin,
                                "scope": match command.scope {
                                    apatracode_config::plugins::PluginScope::Global => "global",
                                    apatracode_config::plugins::PluginScope::Workspace => "workspace",
                                },
                            })
                        })
                        .collect();
                    write_line(writer, &Response::ok(id, json!({ "commands": items }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::PLUGINS_NPM_INSTALL => {
            let Some(package) = request.params["package"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `package`"),
                )
                .await;
            };
            if package.trim().is_empty() {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "`package` must not be empty"),
                )
                .await;
            }
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            let registry = request.params["registry"].as_str().map(str::to_string);
            let path = PathBuf::from(&package);
            let scoped = package.starts_with('@');
            let path_like = !scoped
                && (package.contains('/')
                    || package.contains('\\')
                    || package.starts_with('.')
                    || package.starts_with('~'));
            let result: Result<apatracode_config::plugins::PluginBundle, String> = if path.exists()
                || path_like
            {
                apatracode_config::plugins::install_npm(&data_dir, &path)
            } else {
                match reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(30))
                    .redirect(reqwest::redirect::Policy::limited(5))
                    .build()
                {
                    Ok(client) => {
                        match crate::npm::fetch_npm_tarball(&client, registry.as_deref(), &package)
                            .await
                        {
                            Ok((_name, _version, bytes)) => {
                                apatracode_config::plugins::install_archive_bytes(&data_dir, &bytes)
                            }
                            Err(err) => Err(err),
                        }
                    }
                    Err(err) => Err(format!("cannot build HTTP client: {err}")),
                }
            };
            match result {
                Ok(bundle) => {
                    if let Ok(loaded) = crate::config_state::ConfigState::load(&data_dir) {
                        *engine.lock().await.config_state_mut() = loaded;
                    }
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "name": bundle.name,
                                "directory": bundle.directory,
                            }),
                        ),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err)).await?;
                }
            }
        }
        rpc::PLUGINS_RUN_COMMAND => {
            let name = request.params["name"].as_str().map(str::to_string);
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let arguments = request.params["arguments"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let session_id = request.params["session_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let (Some(name), Some(cwd)) = (name, cwd) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `name` or `cwd`"),
                )
                .await;
            };
            match crate::engine::run_plugin_command_shared(
                engine,
                &session_id,
                Path::new(&cwd),
                &name,
                &arguments,
            )
            .await
            {
                Ok((ok, output)) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": ok, "output": output })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::FILE_REWIND => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let path = request.params["path"].as_str().map(str::to_string);
            let (Some(cwd), Some(path)) = (cwd, path) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `cwd` or `path`"),
                )
                .await;
            };
            let data_dir = {
                let guard = engine.lock().await;
                guard.config_state().data_dir()
            };
            let Some(data_dir) = data_dir else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32000, "no data directory configured"),
                )
                .await;
            };
            let root = apatracode_tools::file_history::history_root(&data_dir);
            let entries = apatracode_tools::file_history::list(&root, Some(&path));
            let Some(entry) = entries
                .iter()
                .rev()
                .find(|entry| entry.before_blob.is_some())
            else {
                return write_line(
                    writer,
                    &Response::error(
                        Some(id),
                        -32000,
                        format!("no recorded history for `{path}`"),
                    ),
                )
                .await;
            };
            match apatracode_tools::file_history::restore(
                &root,
                Path::new(&cwd),
                &entry.id,
                "before",
                None,
                true,
            ) {
                Ok(message) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "message": message, "path": path })),
                    )
                    .await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_LIST => {
            let Some(cwd) = request.params["cwd"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`"))
                    .await;
            };
            let include_archived = request.params["include_archived"]
                .as_bool()
                .or_else(|| request.params["includeArchived"].as_bool())
                .unwrap_or(false);
            let sessions = engine.lock().await.list_sessions(Path::new(&cwd));
            let entries: Vec<Value> = sessions
                .into_iter()
                .filter(|session| include_archived || !session.archived)
                .map(|session| {
                    json!({
                        "session_id": session.session_id,
                        "cwd": session.cwd,
                        "updated_at": session.updated_at,
                        "preview": session.preview,
                        "pinned": session.pinned,
                        "agent": session.agent,
                        "title": session.title,
                        "archived": session.archived,
                    })
                })
                .collect();
            write_line(writer, &Response::ok(id, json!({ "sessions": entries }))).await?;
        }
        rpc::SESSION_RENAME => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let title = match request.params.get("title") {
                None | Some(Value::Null) => None,
                Some(Value::String(title)) => Some(title.clone()),
                Some(_) => {
                    return write_line(
                        writer,
                        &Response::error(Some(id), -32602, "`title` must be a string or null"),
                    )
                    .await;
                }
            };
            match engine.lock().await.rename_session(&session_id, title) {
                Ok(title) => {
                    write_line(writer, &Response::ok(id, json!({ "title": title }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_ARCHIVE => {
            let Some(session_id) = request.params["session_id"].as_str().map(str::to_string) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `session_id`"),
                )
                .await;
            };
            let Some(archived) = request.params["archived"].as_bool() else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `archived`"),
                )
                .await;
            };
            match engine.lock().await.archive_session(&session_id, archived) {
                Ok(()) => {
                    write_line(writer, &Response::ok(id, json!({ "archived": archived }))).await?;
                }
                Err(err) => {
                    write_line(writer, &Response::error(Some(id), -32000, err.to_string())).await?;
                }
            }
        }
        rpc::SESSION_SEARCH => {
            let cwd = request.params["cwd"].as_str().map(str::to_string);
            let query = request.params["query"].as_str().map(str::to_string);
            let (Some(cwd), Some(query)) = (cwd, query) else {
                return write_line(
                    writer,
                    &Response::error(Some(id), -32602, "missing `cwd` or `query`"),
                )
                .await;
            };
            let sessions = engine.lock().await.search_sessions(Path::new(&cwd), &query);
            let entries: Vec<Value> = sessions
                .into_iter()
                .map(|session| {
                    json!({
                        "session_id": session.session_id,
                        "cwd": session.cwd,
                        "updated_at": session.updated_at,
                        "preview": session.preview,
                        "pinned": session.pinned,
                        "agent": session.agent,
                        "title": session.title,
                        "archived": session.archived,
                    })
                })
                .collect();
            write_line(writer, &Response::ok(id, json!({ "sessions": entries }))).await?;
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

fn safe_dir_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    if cleaned.is_empty() {
        "skill".to_string()
    } else {
        cleaned
    }
}

fn memory_entry_json(entry: apatracode_tools::memory::MemoryEntry) -> Value {
    json!({
        "folder": entry.folder,
        "content": entry.content,
        "keywords": entry.keywords,
        "trigger_only": entry.trigger_only,
    })
}
