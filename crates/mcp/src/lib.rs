//! MCP client with stdio and Streamable HTTP transports.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use apatracode_config::McpServerConfig;
use apatracode_tools::{Registry, Risk, Tool, ToolError, ToolOutput, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

pub mod http;
pub mod stdio;

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("tool error: {0}")]
    Tool(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub connected: bool,
    pub tool_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub enum Transport {
    Stdio(Box<stdio::StdioTransport>),
    Http(http::HttpTransport),
}

impl Transport {
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        match self {
            Transport::Stdio(inner) => inner.request(method, params).await,
            Transport::Http(inner) => inner.request(method, params).await,
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        match self {
            Transport::Stdio(inner) => inner.notify(method, params).await,
            Transport::Http(inner) => inner.notify(method, params).await,
        }
    }
}

pub struct McpClient {
    pub name: String,
    transport: AsyncMutex<Transport>,
    tools: Vec<McpToolInfo>,
}

impl McpClient {
    pub async fn connect(name: &str, config: &McpServerConfig) -> Result<Self, McpError> {
        let mut transport = match config {
            McpServerConfig::Local {
                command,
                environment,
                ..
            } => Transport::Stdio(Box::new(stdio::StdioTransport::spawn(
                command,
                environment,
            )?)),
            McpServerConfig::Remote { url, headers, .. } => {
                Transport::Http(http::HttpTransport::new(url, headers))
            }
        };
        transport
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "apatracode", "version": env!("CARGO_PKG_VERSION") }
                }),
            )
            .await?;
        transport
            .notify("notifications/initialized", json!({}))
            .await?;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor
                .as_ref()
                .map(|cursor| json!({ "cursor": cursor }))
                .unwrap_or_else(|| json!({}));
            let list = transport.request("tools/list", params).await?;
            if let Some(items) = list["tools"].as_array() {
                for item in items {
                    let Some(tool_name) = item["name"].as_str() else {
                        continue;
                    };
                    tools.push(McpToolInfo {
                        name: tool_name.to_string(),
                        description: item["description"].as_str().unwrap_or("").to_string(),
                        input_schema: item
                            .get("inputSchema")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object"})),
                        read_only: item["annotations"]["readOnlyHint"]
                            .as_bool()
                            .unwrap_or(false),
                    });
                }
            }
            cursor = list["nextCursor"]
                .as_str()
                .filter(|cursor| !cursor.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(Self {
            name: name.to_string(),
            transport: AsyncMutex::new(transport),
            tools,
        })
    }

    pub fn tools(&self) -> &[McpToolInfo] {
        &self.tools
    }

    pub async fn call(&self, name: &str, arguments: Value) -> Result<String, McpError> {
        let result = self
            .transport
            .lock()
            .await
            .request(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await?;
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let mut out = String::new();
        if let Some(content) = result["content"].as_array() {
            for item in content {
                if let Some(text) = item["text"].as_str() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(text);
                }
            }
        }
        if is_error {
            Err(McpError::Tool(out))
        } else {
            Ok(out)
        }
    }
}

struct ManagedServer {
    config: McpServerConfig,
    _client: Option<Arc<McpClient>>,
    tool_ids: Vec<&'static str>,
    status: ServerStatus,
}

pub struct McpManager {
    registry: Arc<Registry>,
    servers: Mutex<HashMap<String, ManagedServer>>,
}

impl McpManager {
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            servers: Mutex::new(HashMap::new()),
        }
    }

    fn servers(&self) -> std::sync::MutexGuard<'_, HashMap<String, ManagedServer>> {
        self.servers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub async fn connect_servers(&self, servers: &HashMap<String, McpServerConfig>) {
        for (name, config) in servers {
            self.set_server(name, config.clone()).await;
        }
    }

    pub fn list(&self) -> Vec<ServerStatus> {
        let mut statuses: Vec<ServerStatus> = self
            .servers()
            .values()
            .map(|server| server.status.clone())
            .collect();
        statuses.sort_by(|a, b| a.name.cmp(&b.name));
        statuses
    }

    pub async fn set_server(&self, name: &str, config: McpServerConfig) {
        self.remove_server(name);
        if config.is_disabled() {
            let status = ServerStatus {
                name: name.to_string(),
                connected: false,
                tool_count: 0,
                error: None,
            };
            self.servers().insert(
                name.to_string(),
                ManagedServer {
                    config,
                    _client: None,
                    tool_ids: Vec::new(),
                    status,
                },
            );
            return;
        }
        match McpClient::connect(name, &config).await {
            Ok(client) => {
                let client = Arc::new(client);
                let mut tool_ids = Vec::new();
                for info in client.tools() {
                    let id: &'static str = Box::leak(
                        format!("mcp_{}_{}", sanitize(name), sanitize(&info.name)).into_boxed_str(),
                    );
                    let description: &'static str = Box::leak(
                        (if info.description.is_empty() {
                            format!("MCP tool {}", info.name)
                        } else {
                            info.description.clone()
                        })
                        .into_boxed_str(),
                    );
                    let tool: Arc<dyn Tool> = Arc::new(McpTool {
                        client: client.clone(),
                        remote_name: info.name.clone(),
                        id,
                        description,
                        parameters: info.input_schema.clone(),
                        risk: if info.read_only {
                            Risk::Read
                        } else {
                            Risk::Execute
                        },
                    });
                    self.registry.register(tool);
                    tool_ids.push(id);
                }
                let status = ServerStatus {
                    name: name.to_string(),
                    connected: true,
                    tool_count: tool_ids.len(),
                    error: None,
                };
                self.servers().insert(
                    name.to_string(),
                    ManagedServer {
                        config,
                        _client: Some(client),
                        tool_ids,
                        status,
                    },
                );
            }
            Err(error) => {
                let status = ServerStatus {
                    name: name.to_string(),
                    connected: false,
                    tool_count: 0,
                    error: Some(error.to_string()),
                };
                self.servers().insert(
                    name.to_string(),
                    ManagedServer {
                        config,
                        _client: None,
                        tool_ids: Vec::new(),
                        status,
                    },
                );
            }
        }
    }

    pub fn remove_server(&self, name: &str) {
        if let Some(previous) = self.servers().remove(name) {
            for id in previous.tool_ids {
                self.registry.unregister(id);
            }
        }
    }

    pub async fn reconnect(&self, name: &str) -> Option<ServerStatus> {
        let config = self
            .servers()
            .get(name)
            .map(|server| server.config.clone())?;
        self.set_server(name, config).await;
        self.servers().get(name).map(|server| server.status.clone())
    }
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

struct McpTool {
    client: Arc<McpClient>,
    remote_name: String,
    id: &'static str,
    description: &'static str,
    parameters: Value,
    risk: Risk,
}

#[async_trait::async_trait]
impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: self.id,
            description: self.description,
            parameters: self.parameters.clone(),
            risk: self.risk,
        }
    }

    fn summary(&self, _args: &Value) -> String {
        format!("{}.{}", self.client.name, self.remote_name)
    }

    async fn execute(&self, args: Value, _cwd: &std::path::Path) -> Result<ToolOutput, ToolError> {
        self.client
            .call(&self.remote_name, args)
            .await
            .map(|content| ToolOutput { content })
            .map_err(|error| ToolError(error.to_string()))
    }
}
