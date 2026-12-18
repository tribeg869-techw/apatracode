//! Line-delimited JSON-RPC server that fronts an [`Engine`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use apatracode_protocol::rpc::{self, ClientMessage, Notification, Request, Response};
use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEvent};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::config_state::{list_models, test_provider};
use crate::engine::{Approver, Engine, Mode};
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

pub async fn serve<R, W>(engine: Engine, mut input: R, output: W) -> Result<(), ServeError>
where
    R: AsyncBufRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let writer: SharedWriter<W> = Arc::new(Mutex::new(output));
    let approvals: ApprovalMap = Arc::new(Mutex::new(HashMap::new()));
    let approver = Arc::new(RpcApprover {
        writer: writer.clone(),
        pending: approvals.clone(),
    });
    let engine = Arc::new(Mutex::new(engine.with_approver(approver)));
    let cancels: CancelMap = Arc::new(Mutex::new(HashMap::new()));
    let mut line = String::new();

    loop {
        line.clear();
        if input.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        match rpc::parse_line(line.trim()) {
            Ok(ClientMessage::Request(request)) => {
                dispatch(request, &engine, &writer, &cancels, &approvals).await?;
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
        rpc::SESSION_NEW
        | rpc::SESSION_RESUME
        | rpc::SESSION_SET_MODE
        | rpc::SESSION_SET_PERMISSION
        | rpc::SESSION_COMPACT
        | rpc::CONFIG_GET
        | rpc::CONFIG_SET
        | rpc::PROVIDER_TEST
        | rpc::PROVIDER_MODELS
        | rpc::MCP_LIST
        | rpc::MCP_SET_SERVER
        | rpc::MCP_REMOVE_SERVER
        | rpc::MCP_RECONNECT
        | rpc::SKILLS_LIST
        | rpc::SKILLS_GET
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

                {
                    let mut guard = engine.lock().await;
                    let _ = guard.run_turn(&session_id, prompt, tx, token).await;
                }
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
            let result = engine
                .lock()
                .await
                .call_read_tool(&session_id, &tool, arguments)
                .await;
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
            let result = engine.lock().await.compact(&session_id).await;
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
            let state = engine.lock().await.config_state().clone();
            match test_provider(&state, &provider_id, &model).await {
                Ok(models) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": true, "models": models })),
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
            match list_models(&state, &provider_id).await {
                Ok(models) => {
                    write_line(
                        writer,
                        &Response::ok(id, json!({ "ok": true, "models": models })),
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
            let manager = {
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
                guard.mcp().clone()
            };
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
            let manager = engine.lock().await.mcp().clone();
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
            let data_dir = engine.lock().await.config_state().data_dir();
            let skills = crate::skills::list_skills(Path::new(&cwd), data_dir.as_deref());
            let items: Vec<Value> = skills
                .into_iter()
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "description": skill.description,
                        "topic": skill.topic,
                    })
                })
                .collect();
            write_line(writer, &Response::ok(id, json!({ "skills": items }))).await?;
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
            let data_dir = engine.lock().await.config_state().data_dir();
            match crate::skills::get_skill(Path::new(&cwd), data_dir.as_deref(), &name) {
                Some(skill) => {
                    write_line(
                        writer,
                        &Response::ok(
                            id,
                            json!({
                                "name": skill.name,
                                "description": skill.description,
                                "topic": skill.topic,
                                "content": skill.content,
                            }),
                        ),
                    )
                    .await?;
                }
                None => {
                    write_line(
                        writer,
                        &Response::error(Some(id), -32000, format!("unknown skill `{name}`")),
                    )
                    .await?;
                }
            }
        }
        rpc::SESSION_LIST => {
            let Some(cwd) = request.params["cwd"].as_str().map(str::to_string) else {
                return write_line(writer, &Response::error(Some(id), -32602, "missing `cwd`"))
                    .await;
            };
            let sessions = engine.lock().await.list_sessions(Path::new(&cwd));
            let entries: Vec<Value> = sessions
                .into_iter()
                .map(|session| {
                    json!({
                        "session_id": session.session_id,
                        "cwd": session.cwd,
                        "updated_at": session.updated_at,
                        "preview": session.preview,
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
