//! MCP client with stdio and Streamable HTTP transports.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use apatracode_config::McpServerConfig;
use apatracode_tools::{Registry, Risk, Tool, ToolError, ToolOutput, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

pub mod http;
pub mod import;
pub mod oauth;
pub mod secrets;
pub mod sse;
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
    #[error("config error: {0}")]
    Config(String),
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
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub trusted: bool,
    #[serde(default)]
    pub requires_approval: bool,
}

pub enum Transport {
    Stdio(Box<stdio::StdioTransport>),
    Http(http::HttpTransport),
    Sse(sse::SseTransport),
}

impl Transport {
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        match self {
            Transport::Stdio(inner) => inner.request(method, params).await,
            Transport::Http(inner) => inner.request(method, params).await,
            Transport::Sse(inner) => inner.request(method, params).await,
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        match self {
            Transport::Stdio(inner) => inner.notify(method, params).await,
            Transport::Http(inner) => inner.notify(method, params).await,
            Transport::Sse(inner) => inner.notify(method, params).await,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpResourceInfo {
    pub uri: String,
    pub name: String,
    pub description: String,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptInfo {
    pub name: String,
    pub description: String,
}

pub struct McpClient {
    pub name: String,
    transport: AsyncMutex<Transport>,
    tools: Vec<McpToolInfo>,
    resources: Vec<McpResourceInfo>,
    prompts: Vec<McpPromptInfo>,
    instructions: Option<String>,
}

impl McpClient {
    pub async fn connect(name: &str, config: &McpServerConfig) -> Result<Self, McpError> {
        Self::connect_with_options(name, config, None, None).await
    }

    pub async fn connect_with_options(
        name: &str,
        config: &McpServerConfig,
        token: Option<apatracode_config::McpToken>,
        on_token: Option<http::TokenCallback>,
    ) -> Result<Self, McpError> {
        let mut transport = match config {
            McpServerConfig::Local {
                command,
                environment,
                ..
            } => Transport::Stdio(Box::new(stdio::StdioTransport::spawn(
                command,
                environment,
            )?)),
            McpServerConfig::Remote {
                url,
                headers,
                transport,
                ..
            } => {
                if transport.as_deref() == Some("sse") {
                    Transport::Sse(sse::SseTransport::with_token(
                        url,
                        headers,
                        token.clone(),
                        on_token.clone(),
                    ))
                } else {
                    Transport::Http(http::HttpTransport::with_token(
                        url, headers, token, on_token,
                    ))
                }
            }
        };
        let initialize = transport
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "apatracode", "version": env!("CARGO_PKG_VERSION") }
                }),
            )
            .await?;
        let instructions = initialize["instructions"].as_str().map(str::to_string);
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
        let mut resources = Vec::new();
        if let Ok(list) = transport.request("resources/list", json!({})).await
            && let Some(items) = list["resources"].as_array()
        {
            for item in items {
                let Some(uri) = item["uri"].as_str() else {
                    continue;
                };
                resources.push(McpResourceInfo {
                    uri: uri.to_string(),
                    name: item["name"].as_str().unwrap_or(uri).to_string(),
                    description: item["description"].as_str().unwrap_or("").to_string(),
                    mime_type: item["mimeType"].as_str().map(str::to_string),
                });
            }
        }
        let mut prompts = Vec::new();
        if let Ok(list) = transport.request("prompts/list", json!({})).await
            && let Some(items) = list["prompts"].as_array()
        {
            for item in items {
                let Some(prompt_name) = item["name"].as_str() else {
                    continue;
                };
                prompts.push(McpPromptInfo {
                    name: prompt_name.to_string(),
                    description: item["description"].as_str().unwrap_or("").to_string(),
                });
            }
        }
        Ok(Self {
            name: name.to_string(),
            transport: AsyncMutex::new(transport),
            tools,
            resources,
            prompts,
            instructions,
        })
    }

    pub fn tools(&self) -> &[McpToolInfo] {
        &self.tools
    }

    pub fn resources(&self) -> &[McpResourceInfo] {
        &self.resources
    }

    pub fn prompts(&self) -> &[McpPromptInfo] {
        &self.prompts
    }

    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    pub async fn read_resource(&self, uri: &str) -> Result<String, McpError> {
        let result = self
            .transport
            .lock()
            .await
            .request("resources/read", json!({ "uri": uri }))
            .await?;
        let mut out = String::new();
        if let Some(contents) = result["contents"].as_array() {
            for item in contents {
                if let Some(text) = item["text"].as_str() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(text);
                }
            }
        }
        if out.is_empty() {
            return Err(McpError::Tool(format!(
                "no text content for resource `{uri}`"
            )));
        }
        Ok(out)
    }

    pub async fn get_prompt(&self, name: &str, arguments: Value) -> Result<Value, McpError> {
        self.transport
            .lock()
            .await
            .request(
                "prompts/get",
                json!({ "name": name, "arguments": arguments }),
            )
            .await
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

#[derive(Clone)]
struct ManagedServer {
    config: McpServerConfig,
    _client: Option<Arc<McpClient>>,
    tool_ids: Vec<&'static str>,
    status: ServerStatus,
    definition_hash: String,
    workspace: Option<String>,
    approved: bool,
    source: String,
}

pub struct McpManager {
    registry: Arc<Registry>,
    servers: Mutex<HashMap<String, ManagedServer>>,
    context: Arc<Mutex<secrets::SecretContext>>,
    trust: Mutex<HashMap<String, String>>,
}

fn definition_hash(config: &McpServerConfig, workspace: Option<&str>) -> String {
    let json = serde_json::to_string(config).unwrap_or_default();
    let input = format!("{}\0{json}", workspace.unwrap_or(""));
    apatracode_tools::file_util::sha256_hex(input.as_bytes())
}

impl McpManager {
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            servers: Mutex::new(HashMap::new()),
            context: Arc::new(Mutex::new(secrets::SecretContext::default())),
            trust: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_context(&self, context: secrets::SecretContext) {
        *self
            .context
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = context;
    }

    fn servers(&self) -> std::sync::MutexGuard<'_, HashMap<String, ManagedServer>> {
        self.servers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn context_snapshot(&self) -> secrets::SecretContext {
        self.context
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn is_trusted(&self, name: &str, hash: &str) -> bool {
        self.trust
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(name)
            .is_some_and(|trusted| trusted == hash)
    }

    fn status_for(
        name: &str,
        source: &str,
        connected: bool,
        tool_count: usize,
        error: Option<String>,
        trusted: bool,
        requires_approval: bool,
    ) -> ServerStatus {
        ServerStatus {
            name: name.to_string(),
            connected,
            tool_count,
            error,
            source: source.to_string(),
            trusted,
            requires_approval,
        }
    }

    pub async fn connect_servers(&self, servers: &HashMap<String, McpServerConfig>) {
        for (name, config) in servers {
            self.set_server_internal(name, config.clone(), "config", None, true)
                .await;
        }
    }

    /// Starts the OAuth authorization-code + PKCE loopback flow for a remote server.
    /// Returns the authorization URL to open in a browser; a background task waits for
    /// the localhost callback, exchanges the code, stores the token and reconnects.
    pub async fn begin_sign_in(self: &Arc<Self>, name: &str) -> Result<String, McpError> {
        self.begin_sign_in_on(name, None).await
    }

    /// Like `begin_sign_in`, optionally binding the callback to a fixed loopback port.
    pub async fn begin_sign_in_on(
        self: &Arc<Self>,
        name: &str,
        redirect_port: Option<u16>,
    ) -> Result<String, McpError> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = self
            .servers()
            .get(name)
            .cloned()
            .ok_or_else(|| McpError::Config(format!("unknown server `{name}`")))?;
        let context = self.context_snapshot();
        let (resolved, _secrets) = context.expand_config(&server.config)?;
        let McpServerConfig::Remote {
            url,
            headers,
            oauth,
            ..
        } = &resolved
        else {
            return Err(McpError::Config(
                "sign-in is only available for remote servers".into(),
            ));
        };
        let oauth = oauth.clone().unwrap_or_default();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let mut probe = client.get(url).header("Accept", "application/json");
        for (key, value) in headers {
            probe = probe.header(key, value);
        }
        let www_authenticate = match probe.send().await {
            Ok(response) => response
                .headers()
                .get("www-authenticate")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string),
            Err(_) => None,
        };
        let metadata = crate::oauth::discover(&client, url, www_authenticate.as_deref()).await?;
        let scopes = if oauth.scopes.is_empty() {
            metadata.scopes_supported.clone()
        } else {
            oauth.scopes.clone()
        };
        let listener =
            tokio::net::TcpListener::bind(format!("127.0.0.1:{}", redirect_port.unwrap_or(0)))
                .await
                .map_err(|error| McpError::Transport(error.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|error| McpError::Transport(error.to_string()))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let client_id = if let Some(client_id) = oauth.client_id.clone() {
            client_id
        } else {
            crate::oauth::register_client(&client, &metadata, &redirect_uri, &scopes).await?
        };
        let (verifier, challenge) = crate::oauth::pkce_pair();
        let state = crate::oauth::new_state();
        let authorization_url = crate::oauth::authorization_url(
            &metadata,
            &client_id,
            &redirect_uri,
            &scopes,
            &state,
            &challenge,
        )?;
        if let Some(entry) = self.servers().get_mut(name) {
            entry.status.connected = false;
            entry.status.error = Some("OAuth sign-in pending in browser".into());
        }
        let manager = self.clone();
        let server_name = name.to_string();
        let config = server.config.clone();
        let source = server.source.clone();
        let workspace = server.workspace.clone();
        tokio::spawn(async move {
            let result = async {
                let (mut stream, _) = tokio::time::timeout(
                    std::time::Duration::from_secs(300),
                    listener.accept(),
                )
                .await
                .map_err(|_| McpError::Config("OAuth callback timed out".into()))?
                .map_err(|error| McpError::Transport(error.to_string()))?;
                let mut buf = vec![0u8; 8192];
                let read = stream
                    .read(&mut buf)
                    .await
                    .unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                let target = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let callback = reqwest::Url::parse(&format!("http://127.0.0.1:{port}{target}"))
                    .or_else(|_| reqwest::Url::parse(target))
                    .map_err(|error| McpError::Config(error.to_string()))?;
                let mut code = None;
                let mut returned_state = None;
                for (key, value) in callback.query_pairs() {
                    match key.as_ref() {
                        "code" => code = Some(value.to_string()),
                        "state" => returned_state = Some(value.to_string()),
                        _ => {}
                    }
                }
                let respond = |status: &str, body: &str| {
                    format!(
                        "HTTP/1.1 {status}
Content-Type: text/html; charset=utf-8
Connection: close
Content-Length: {}

{}",
                        body.len(),
                        body
                    )
                };
                if returned_state.as_deref() != Some(state.as_str()) {
                    let _ = stream
                        .write_all(respond("400 Bad Request", "<html><body>Invalid OAuth state. Close this tab and try again.</body></html>").as_bytes())
                        .await;
                    return Err(McpError::Config("OAuth state mismatch".into()));
                }
                let Some(code) = code else {
                    let _ = stream
                        .write_all(respond("400 Bad Request", "<html><body>Missing OAuth code.</body></html>").as_bytes())
                        .await;
                    return Err(McpError::Config("OAuth callback has no code".into()));
                };
                let token = crate::oauth::exchange_code(
                    &client,
                    &metadata,
                    &client_id,
                    &code,
                    &verifier,
                    &redirect_uri,
                )
                .await?;
                {
                    let mut guard = manager
                        .context
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    guard
                        .credentials
                        .mcp_tokens
                        .insert(server_name.clone(), token);
                    if let Some(data_dir) = &guard.data_dir {
                        let _ = apatracode_config::save_credentials(data_dir, &guard.credentials);
                    }
                }
                let _ = stream
                    .write_all(respond("200 OK", "<html><body>Signed in. You can close this tab.</body></html>").as_bytes())
                    .await;
                manager
                    .set_server_internal(
                        &server_name,
                        config,
                        &source,
                        workspace.as_deref(),
                        true,
                    )
                    .await;
                Ok::<(), McpError>(())
            }
            .await;
            if let Err(error) = result
                && let Some(entry) = manager.servers().get_mut(&server_name)
            {
                entry.status.connected = false;
                entry.status.error = Some(error.to_string());
            }
        });
        Ok(authorization_url)
    }

    /// Syncs config/workspace servers; UI-owned servers win on name conflicts.
    pub async fn sync_config(
        &self,
        servers: &HashMap<String, McpServerConfig>,
        workspace: Option<&str>,
        workspace_names: &[String],
    ) {
        let stale: Vec<String> = self
            .servers()
            .iter()
            .filter(|(name, server)| {
                (server.source == "config" || server.source == "workspace")
                    && !servers.contains_key(*name)
                    && !(server.source == "workspace" && workspace.is_none())
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in stale {
            self.remove_server(&name);
        }
        for (name, config) in servers {
            let existing = self.servers().get(name).cloned();
            if let Some(existing) = &existing
                && existing.source == "ui"
            {
                continue;
            }
            let is_workspace = workspace_names.iter().any(|item| item == name);
            let source = if is_workspace { "workspace" } else { "config" };
            let workspace_value = if is_workspace { workspace } else { None };
            let hash = definition_hash(config, workspace_value);
            let approved = if is_workspace {
                self.is_trusted(name, &hash)
            } else {
                true
            };
            let unchanged = existing.as_ref().is_some_and(|server| {
                server.source == source
                    && server.definition_hash == hash
                    && server.config == *config
                    && server.workspace.as_deref() == workspace_value
                    && (server.approved == approved || config.is_disabled())
            });
            if unchanged {
                continue;
            }
            self.set_server_internal(name, config.clone(), source, workspace_value, approved)
                .await;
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

    /// Server-provided instructions from connected clients, sorted by server name.
    pub fn instructions(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .servers()
            .iter()
            .filter_map(|(name, server)| {
                let instructions = server._client.as_ref()?.instructions()?.trim();
                if instructions.is_empty() {
                    return None;
                }
                Some((name.clone(), instructions.to_string()))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// UI-owned server; user action implies approval.
    pub async fn set_server(&self, name: &str, config: McpServerConfig) {
        self.set_server_internal(name, config, "ui", None, true)
            .await;
    }

    async fn set_server_internal(
        &self,
        name: &str,
        config: McpServerConfig,
        source: &str,
        workspace: Option<&str>,
        approved: bool,
    ) {
        self.remove_server(name);
        let hash = definition_hash(&config, workspace);
        if config.is_disabled() {
            let status = Self::status_for(name, source, false, 0, None, approved, false);
            self.servers().insert(
                name.to_string(),
                ManagedServer {
                    config,
                    _client: None,
                    tool_ids: Vec::new(),
                    status,
                    definition_hash: hash,
                    workspace: workspace.map(str::to_string),
                    approved,
                    source: source.to_string(),
                },
            );
            return;
        }
        if !approved {
            let status = Self::status_for(
                name,
                source,
                false,
                0,
                Some("workspace MCP server requires approval".to_string()),
                false,
                true,
            );
            self.servers().insert(
                name.to_string(),
                ManagedServer {
                    config,
                    _client: None,
                    tool_ids: Vec::new(),
                    status,
                    definition_hash: hash,
                    workspace: workspace.map(str::to_string),
                    approved: false,
                    source: source.to_string(),
                },
            );
            return;
        }
        let context = self.context_snapshot();
        let (resolved, secrets) = match context.expand_config(&config) {
            Ok(result) => result,
            Err(error) => {
                let message = secrets::redact(&error.to_string(), &[]);
                let status = Self::status_for(name, source, false, 0, Some(message), true, false);
                self.servers().insert(
                    name.to_string(),
                    ManagedServer {
                        config,
                        _client: None,
                        tool_ids: Vec::new(),
                        status,
                        definition_hash: hash,
                        workspace: workspace.map(str::to_string),
                        approved: true,
                        source: source.to_string(),
                    },
                );
                return;
            }
        };
        let token = context.credentials.mcp_tokens.get(name).cloned();
        let server_name = name.to_string();
        let context_arc = self.context.clone();
        let callback: http::TokenCallback = Arc::new(move |token| {
            let mut guard = context_arc
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            guard
                .credentials
                .mcp_tokens
                .insert(server_name.clone(), token);
            if let Some(data_dir) = &guard.data_dir {
                let _ = apatracode_config::save_credentials(data_dir, &guard.credentials);
            }
        });
        match McpClient::connect_with_options(name, &resolved, token, Some(callback)).await {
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
                        // MCP tool annotations are server-provided hints; never let a
                        // remote/local server downgrade the approval risk.
                        risk: Risk::Execute,
                        secrets: secrets.clone(),
                    });
                    self.registry.register(tool);
                    tool_ids.push(id);
                }
                let status =
                    Self::status_for(name, source, true, tool_ids.len(), None, true, false);
                self.servers().insert(
                    name.to_string(),
                    ManagedServer {
                        config,
                        _client: Some(client),
                        tool_ids,
                        status,
                        definition_hash: hash,
                        workspace: workspace.map(str::to_string),
                        approved: true,
                        source: source.to_string(),
                    },
                );
            }
            Err(error) => {
                let message = secrets::redact(&error.to_string(), &secrets);
                let status = Self::status_for(name, source, false, 0, Some(message), true, false);
                self.servers().insert(
                    name.to_string(),
                    ManagedServer {
                        config,
                        _client: None,
                        tool_ids: Vec::new(),
                        status,
                        definition_hash: hash,
                        workspace: workspace.map(str::to_string),
                        approved: true,
                        source: source.to_string(),
                    },
                );
            }
        }
    }

    /// Approves the current definition of a workspace server and connects it.
    pub async fn approve(&self, name: &str) -> Option<ServerStatus> {
        let server = self.servers().get(name).cloned()?;
        self.trust
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(name.to_string(), server.definition_hash.clone());
        self.set_server_internal(
            name,
            server.config,
            &server.source,
            server.workspace.as_deref(),
            true,
        )
        .await;
        self.servers().get(name).map(|server| server.status.clone())
    }

    pub fn remove_server(&self, name: &str) {
        if let Some(previous) = self.servers().remove(name) {
            for id in previous.tool_ids {
                self.registry.unregister(id);
            }
        }
    }

    pub async fn reconnect(&self, name: &str) -> Option<ServerStatus> {
        let server = self.servers().get(name).cloned()?;
        let approved = if server.source == "workspace" {
            self.is_trusted(name, &server.definition_hash)
        } else {
            true
        };
        for attempt in 0..3u64 {
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(50 * attempt)).await;
            }
            self.set_server_internal(
                name,
                server.config.clone(),
                &server.source,
                server.workspace.as_deref(),
                approved,
            )
            .await;
            if let Some(status) = self.servers().get(name).map(|server| server.status.clone())
                && (status.connected || status.requires_approval || status.error.is_none())
            {
                return Some(status);
            }
        }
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
    secrets: Vec<String>,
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
            .map(|content| ToolOutput {
                content: secrets::redact(&content, &self.secrets),
            })
            .map_err(|error| ToolError(secrets::redact(&error.to_string(), &self.secrets)))
    }
}
