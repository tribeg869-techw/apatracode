//! Line-delimited JSON-RPC messages used between the engine and its clients.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SESSION_NEW: &str = "session/new";
pub const SESSION_RESUME: &str = "session/resume";
pub const SESSION_LIST: &str = "session/list";
pub const SESSION_SET_MODE: &str = "session/set_mode";
pub const SESSION_SET_PERMISSION: &str = "session/set_permission";
pub const SESSION_COMPACT: &str = "session/compact";
pub const SESSION_SET_AUTOCOMPACT: &str = "session/set_autocompact";
pub const SESSION_COST: &str = "session/cost";
pub const WORKSPACE_INIT_AGENTS: &str = "workspace/init_agents";
pub const DOCTOR_RUN: &str = "doctor/run";
pub const SERVICE_STATUS: &str = "service/status";
pub const LOG_GET: &str = "log/get";
pub const LOG_CLEAR: &str = "log/clear";
pub const LOG_EXPORT: &str = "log/export";
pub const CONFIG_GET: &str = "config/get";
pub const CONFIG_SET: &str = "config/set";
pub const PROVIDER_TEST: &str = "provider/test";
pub const PROVIDER_MODELS: &str = "provider/models";
pub const MCP_LIST: &str = "mcp/list";
pub const MCP_SET_SERVER: &str = "mcp/set_server";
pub const MCP_REMOVE_SERVER: &str = "mcp/remove_server";
pub const MCP_RECONNECT: &str = "mcp/reconnect";
pub const MCP_APPROVE: &str = "mcp/approve";
pub const MCP_IMPORT: &str = "mcp/import";
pub const MCP_OAUTH_BEGIN: &str = "mcp/oauth_begin";
pub const SKILLS_LIST: &str = "skills/list";
pub const SKILLS_GET: &str = "skills/get";
pub const SKILLS_SET_ENABLED: &str = "skills/set_enabled";
pub const SKILLS_SAVE: &str = "skills/save";
pub const SKILLS_DELETE: &str = "skills/delete";
pub const SESSION_LATEST: &str = "session/latest";
pub const TURN_START: &str = "turn/start";
pub const TURN_CANCEL: &str = "turn/cancel";
pub const TURN_EVENT: &str = "turn/event";
pub const TOOL_CALL: &str = "tool/call";
pub const TOOLS_LIST: &str = "tools/list";
pub const APPROVAL_REQUEST: &str = "approval/request";
pub const APPROVAL_RESPOND: &str = "approval/respond";
pub const QUESTION_REQUEST: &str = "question/request";
pub const QUESTION_RESPOND: &str = "question/respond";
pub const SESSION_TODOS: &str = "session/todos";
pub const SESSION_PIN: &str = "session/pin";
pub const SESSION_FORK: &str = "session/fork";
pub const QUEUE_ADD: &str = "queue/add";
pub const QUEUE_LIST: &str = "queue/list";
pub const QUEUE_REMOVE: &str = "queue/remove";
pub const SESSION_SET_GOAL: &str = "session/set_goal";
pub const SESSION_GOAL: &str = "session/goal";
pub const SESSION_SET_AGENT: &str = "session/set_agent";
pub const SESSION_RENAME: &str = "session/rename";
pub const SESSION_ARCHIVE: &str = "session/archive";
pub const SESSION_SEARCH: &str = "session/search";
pub const QUEUE_UPDATE: &str = "queue/update";
pub const QUEUE_REORDER: &str = "queue/reorder";
pub const QUEUE_SEND_NOW: &str = "queue/send_now";
pub const MEMORY_LIST: &str = "memory/list";
pub const MEMORY_SAVE: &str = "memory/save";
pub const MEMORY_REMOVE: &str = "memory/remove";
pub const SUBAGENT_CANCEL: &str = "subagent/cancel";
pub const FILE_READ: &str = "file/read";
pub const FILE_WRITE: &str = "file/write";
pub const FILE_REWIND: &str = "file/rewind";
pub const BACKUP_EXPORT: &str = "backup/export";
pub const BACKUP_PREVIEW: &str = "backup/preview";
pub const BACKUP_RESTORE: &str = "backup/restore";
pub const BACKUP_EXPORT_SETTINGS: &str = "backup/export_settings";
pub const BACKUP_RESTORE_SETTINGS: &str = "backup/restore_settings";
pub const BACKUP_PREVIEW_SETTINGS: &str = "backup/preview_settings";
pub const PLUGINS_LIST: &str = "plugins/list";
pub const PLUGINS_INSTALL: &str = "plugins/install";
pub const PLUGINS_UPDATE: &str = "plugins/update";
pub const PLUGINS_UNINSTALL: &str = "plugins/uninstall";
pub const PLUGINS_SET_ENABLED: &str = "plugins/set_enabled";
pub const PLUGINS_NPM_INSTALL: &str = "plugins/npm_install";
pub const PLUGINS_RUN_COMMAND: &str = "plugins/run_command";
pub const PLUGINS_COMMANDS: &str = "plugins/commands";
pub const AUTOMATION_LIST: &str = "automation/list";
pub const AUTOMATION_ADD: &str = "automation/add";
pub const AUTOMATION_REMOVE: &str = "automation/remove";
pub const AUTOMATION_SET_ENABLED: &str = "automation/set_enabled";
pub const AUTOMATION_RUN_DUE: &str = "automation/run_due";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            id: Some(id),
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: Option<u64>, code: i64, message: impl Into<String>) -> Self {
        Self {
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ClientMessage {
    Request(Request),
    Notification(Notification),
}

/// Parses one line of client input. A line with a numeric `id` is a request;
/// without one it is a notification.
pub fn parse_line(line: &str) -> Result<ClientMessage, RpcError> {
    let value: Value = serde_json::from_str(line).map_err(|err| RpcError {
        code: -32700,
        message: format!("parse error: {err}"),
    })?;
    let object = value.as_object().ok_or_else(|| RpcError {
        code: -32600,
        message: "message must be a JSON object".into(),
    })?;
    let method = object
        .get("method")
        .and_then(|method| method.as_str())
        .ok_or_else(|| RpcError {
            code: -32600,
            message: "missing `method`".into(),
        })?
        .to_string();
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match object.get("id") {
        None => Ok(ClientMessage::Notification(Notification { method, params })),
        Some(id) => match id.as_u64() {
            Some(id) => Ok(ClientMessage::Request(Request { id, method, params })),
            None => Err(RpcError {
                code: -32600,
                message: "`id` must be a non-negative integer".into(),
            }),
        },
    }
}
