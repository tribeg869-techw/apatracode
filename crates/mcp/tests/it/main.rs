use std::collections::HashMap;
use std::sync::Arc;

use apatracode_config::McpServerConfig;
use apatracode_mcp::{McpClient, McpManager};
use apatracode_tools::{Registry, Risk};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn helper_config() -> McpServerConfig {
    McpServerConfig::Local {
        command: vec![env!("CARGO_BIN_EXE_mcp_helper").to_string()],
        environment: HashMap::new(),
        disabled: false,
    }
}

#[tokio::test]
async fn stdio_connects_lists_tools_and_calls_one() {
    let client = McpClient::connect("fake", &helper_config())
        .await
        .expect("connect");
    let names: Vec<&str> = client
        .tools()
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(names, vec!["echo", "read_thing"]);
    assert!(client.tools()[1].read_only);
    let reply = client
        .call("echo", json!({"text": "hi"}))
        .await
        .expect("call");
    assert_eq!(reply, "echo: hi");
    assert_eq!(client.instructions(), Some("Use read-only tools first."));
    assert_eq!(client.resources().len(), 1);
    assert_eq!(client.resources()[0].uri, "file:///notes.md");
    assert_eq!(client.prompts().len(), 1);
    assert_eq!(client.prompts()[0].name, "review");
    assert_eq!(
        client.read_resource("file:///notes.md").await.unwrap(),
        "resource body"
    );
    let prompt = client.get_prompt("review", json!({})).await.unwrap();
    assert!(prompt["messages"].is_array());
}

#[tokio::test]
async fn manager_registers_tools_and_handles_disabled_and_failing_servers() {
    let registry = Arc::new(Registry::new());
    let manager = McpManager::new(registry.clone());
    let mut servers = HashMap::new();
    servers.insert("fake".into(), helper_config());
    servers.insert(
        "off".into(),
        McpServerConfig::Local {
            command: vec!["definitely-not-a-real-binary-apatracode".into()],
            environment: HashMap::new(),
            disabled: true,
        },
    );
    servers.insert(
        "broken".into(),
        McpServerConfig::Local {
            command: vec!["definitely-not-a-real-binary-apatracode".into()],
            environment: HashMap::new(),
            disabled: false,
        },
    );
    manager.connect_servers(&servers).await;
    let statuses = manager.list();
    let fake = statuses.iter().find(|s| s.name == "fake").unwrap();
    assert!(fake.connected);
    assert_eq!(fake.tool_count, 2);
    let off = statuses.iter().find(|s| s.name == "off").unwrap();
    assert!(!off.connected);
    assert!(off.error.is_none());
    let broken = statuses.iter().find(|s| s.name == "broken").unwrap();
    assert!(!broken.connected);
    assert!(broken.error.is_some());

    let echo = registry.get("mcp_fake_echo").expect("mcp tool registered");
    assert_eq!(echo.spec().risk, Risk::Execute);
    // Server-provided readOnlyHint never downgrades the risk.
    assert_eq!(
        registry.get("mcp_fake_read_thing").unwrap().spec().risk,
        Risk::Execute
    );
    let output = echo
        .execute(json!({"text": "yo"}), std::path::Path::new("."))
        .await
        .expect("execute");
    assert_eq!(output.content, "echo: yo");

    manager.remove_server("fake");
    assert!(registry.get("mcp_fake_echo").is_none());
}

async fn read_http(sock: &mut tokio::net::TcpStream) -> (String, String) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = sock.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    let lower = line.to_ascii_lowercase();
                    lower
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            let body_start = pos + 4;
            if buf.len() >= body_start + length {
                let body =
                    String::from_utf8_lossy(&buf[body_start..body_start + length]).to_string();
                return (head, body);
            }
        }
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    (head, String::new())
}

#[tokio::test]
async fn http_streamable_uses_session_header_and_parses_sse() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let (head, body) = read_http(&mut sock).await;
            let lower_head = head.to_ascii_lowercase();
            let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let id = value.get("id").cloned();
            let method = value["method"].as_str().unwrap_or("");
            let (status, content_type, extra_headers, payload) = match method {
                "initialize" => (
                    "200 OK",
                    "application/json",
                    "Mcp-Session-Id: sess-1\r\n",
                    json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"http-fake","version":"0.1"}}}).to_string(),
                ),
                "notifications/initialized" => ("202 Accepted", "application/json", "", String::new()),
                "tools/list" => {
                    if lower_head.contains("mcp-session-id: sess-1") {
                        (
                            "200 OK",
                            "text/event-stream",
                            "",
                            format!("data: {}\n\n", json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"echo","description":"Echo","inputSchema":{"type":"object"}}]}})),
                        )
                    } else {
                        ("400 Bad Request", "text/plain", "", "missing session".to_string())
                    }
                }
                "tools/call" => {
                    let text = value["params"]["arguments"]["text"].as_str().unwrap_or("");
                    (
                        "200 OK",
                        "application/json",
                        "",
                        json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":format!("http: {text}")}]}}).to_string(),
                    )
                }
                _ => ("200 OK", "application/json", "", "{}".to_string()),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nConnection: close\r\n{extra_headers}Content-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.flush().await;
            let _ = &head;
        }
    });

    let config = McpServerConfig::Remote {
        url: format!("http://{addr}/mcp"),
        headers: HashMap::new(),
        disabled: false,
        transport: None,
        oauth: None,
    };
    let client = McpClient::connect("remote", &config)
        .await
        .expect("http connect");
    assert_eq!(client.tools().len(), 1);
    let reply = client
        .call("echo", json!({"text": "x"}))
        .await
        .expect("call");
    assert_eq!(reply, "http: x");
}

#[test]
fn secret_expansion_missing_and_redaction() {
    use apatracode_config::Credentials;
    use apatracode_mcp::secrets::{SecretContext, redact};
    let workspace = std::env::temp_dir().join(format!("mcp-secrets-{}", std::process::id()));
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("token.txt"), "file-secret\n").unwrap();
    let credentials = Credentials {
        keys: HashMap::from([("api".to_string(), "s3cret".to_string())]),
        ..Default::default()
    };
    let context = SecretContext::new(credentials, Some(workspace.clone()), None);
    let config = McpServerConfig::Local {
        command: vec![
            "tool".into(),
            "{secret:api}".into(),
            "{file:token.txt}".into(),
        ],
        environment: HashMap::from([("LOG".to_string(), "{env:PATH}".to_string())]),
        disabled: false,
    };
    let (resolved, secrets) = context.expand_config(&config).unwrap();
    match resolved {
        McpServerConfig::Local {
            command,
            environment,
            ..
        } => {
            assert_eq!(command[1], "s3cret");
            assert_eq!(command[2], "file-secret");
            assert!(environment["LOG"].len() > 2);
        }
        _ => panic!("expected local"),
    }
    assert!(secrets.contains(&"s3cret".to_string()));
    assert!(secrets.contains(&"file-secret".to_string()));
    assert_eq!(
        redact("value s3cret and file-secret", &secrets),
        "value *** and ***"
    );

    let missing_secret = McpServerConfig::Remote {
        url: "http://example.com".into(),
        headers: HashMap::from([(
            "Authorization".to_string(),
            "Bearer {secret:nope}".to_string(),
        )]),
        disabled: false,
        transport: Some("sse".into()),
        oauth: None,
    };
    assert!(context.expand_config(&missing_secret).is_err());
    let traverse = McpServerConfig::Local {
        command: vec!["x".into(), "{file:../outside}".into()],
        environment: HashMap::new(),
        disabled: false,
    };
    assert!(context.expand_config(&traverse).is_err());
}

#[tokio::test]
async fn manager_skips_disabled_secrets_and_redacts_errors() {
    use apatracode_config::Credentials;
    use apatracode_mcp::McpManager;
    use apatracode_mcp::secrets::SecretContext;
    let registry = Arc::new(Registry::new());
    let manager = McpManager::new(registry);
    manager.set_context(SecretContext::new(Credentials::default(), None, None));
    let disabled = McpServerConfig::Local {
        command: vec!["{secret:missing}".into()],
        environment: HashMap::new(),
        disabled: true,
    };
    manager.set_server("off", disabled).await;
    let status = manager
        .list()
        .into_iter()
        .find(|s| s.name == "off")
        .unwrap();
    assert!(!status.connected);
    assert!(
        status.error.is_none(),
        "disabled servers skip secret resolution"
    );

    let enabled = McpServerConfig::Local {
        command: vec!["{secret:missing}".into()],
        environment: HashMap::new(),
        disabled: false,
    };
    manager.set_server("on", enabled).await;
    let status = manager.list().into_iter().find(|s| s.name == "on").unwrap();
    assert!(!status.connected);
    assert!(status.error.unwrap_or_default().contains("missing secret"));
}

fn fake_stdio_config() -> McpServerConfig {
    helper_config()
}

#[tokio::test]
async fn workspace_trust_approval_invalidation_and_ui_precedence() {
    use apatracode_mcp::McpManager;
    let registry = Arc::new(Registry::new());
    let manager = McpManager::new(registry.clone());
    let config = fake_stdio_config();
    let mut servers = HashMap::new();
    servers.insert("fake".to_string(), config.clone());
    manager
        .sync_config(&servers, Some("/workspace-a"), &["fake".to_string()])
        .await;
    let status = manager.list().into_iter().next().unwrap();
    assert_eq!(status.source, "workspace");
    assert!(status.requires_approval);
    assert!(!status.trusted);
    assert!(!status.connected);

    let status = manager.approve("fake").await.unwrap();
    assert!(status.connected);
    assert!(status.trusted);
    assert!(!status.requires_approval);
    assert!(registry.get("mcp_fake_echo").is_some());

    // Changing the definition invalidates the approval hash.
    let mut changed = config.clone();
    if let McpServerConfig::Local { environment, .. } = &mut changed {
        environment.insert("CHANGED".into(), "1".into());
    }
    let mut changed_servers = HashMap::new();
    changed_servers.insert("fake".to_string(), changed);
    manager
        .sync_config(
            &changed_servers,
            Some("/workspace-a"),
            &["fake".to_string()],
        )
        .await;
    let status = manager.list().into_iter().next().unwrap();
    assert!(
        status.requires_approval,
        "definition change must invalidate approval"
    );
    assert!(!status.connected);

    // Disabled servers stay visible without error.
    let disabled = McpServerConfig::Local {
        command: vec!["never".into()],
        environment: HashMap::new(),
        disabled: true,
    };
    let mut disabled_servers = HashMap::new();
    disabled_servers.insert("fake".to_string(), disabled);
    manager
        .sync_config(
            &disabled_servers,
            Some("/workspace-a"),
            &["fake".to_string()],
        )
        .await;
    let status = manager.list().into_iter().next().unwrap();
    assert!(!status.connected);
    assert!(status.error.is_none());

    // UI-owned server wins over config sync on name conflicts.
    manager.set_server("fake", fake_stdio_config()).await;
    let status = manager.list().into_iter().next().unwrap();
    assert_eq!(status.source, "ui");
    assert!(status.connected);
    manager
        .sync_config(
            &disabled_servers,
            Some("/workspace-a"),
            &["fake".to_string()],
        )
        .await;
    let status = manager.list().into_iter().next().unwrap();
    assert_eq!(status.source, "ui");
    assert!(status.connected);

    // Reconnect on a broken server reports an error status after retries.
    manager
        .set_server(
            "broken",
            McpServerConfig::Local {
                command: vec!["definitely-not-a-real-binary-apatracode".into()],
                environment: HashMap::new(),
                disabled: false,
            },
        )
        .await;
    let status = manager.reconnect("broken").await.unwrap();
    assert!(!status.connected);
    assert!(status.error.is_some());
}

#[test]
fn import_parses_claude_json_and_cli_forms() {
    use apatracode_mcp::import::parse_import;
    let json = r#"{
        "mcpServers": {
            "docs": {"command": "npx", "args": ["-y", "docs-mcp"], "env": {"LOG": "info"}},
            "remote": {"type": "sse", "url": "https://example.com/sse", "headers": {"X-Key": "v"}}
        }
    }"#;
    let parsed = parse_import(json).unwrap();
    assert_eq!(parsed.len(), 2);
    let docs = parsed.iter().find(|(name, _)| name == "docs").unwrap();
    match &docs.1 {
        McpServerConfig::Local {
            command,
            environment,
            ..
        } => {
            assert_eq!(
                command,
                &vec!["npx".to_string(), "-y".to_string(), "docs-mcp".to_string()]
            );
            assert_eq!(environment["LOG"], "info");
        }
        _ => panic!("expected local"),
    }
    let remote = parsed.iter().find(|(name, _)| name == "remote").unwrap();
    match &remote.1 {
        McpServerConfig::Remote {
            url,
            headers,
            transport,
            ..
        } => {
            assert_eq!(url, "https://example.com/sse");
            assert_eq!(transport.as_deref(), Some("sse"));
            assert_eq!(headers["X-Key"], "v");
        }
        _ => panic!("expected remote"),
    }

    let cli_local = parse_import("claude mcp add -e LOG=debug docs -- npx -y docs-mcp").unwrap();
    assert_eq!(cli_local[0].0, "docs");
    match &cli_local[0].1 {
        McpServerConfig::Local {
            command,
            environment,
            ..
        } => {
            assert_eq!(command[0], "npx");
            assert_eq!(environment["LOG"], "debug");
        }
        _ => panic!("expected local"),
    }
    let cli_remote = parse_import(
        "claude mcp add --transport sse remote https://example.com/sse --header \"Authorization: Bearer x\"",
    )
    .unwrap();
    match &cli_remote[0].1 {
        McpServerConfig::Remote {
            url,
            headers,
            transport,
            ..
        } => {
            assert_eq!(url, "https://example.com/sse");
            assert_eq!(transport.as_deref(), Some("sse"));
            assert_eq!(headers["Authorization"], "Bearer x");
        }
        _ => panic!("expected remote"),
    }
}

#[tokio::test]
async fn legacy_sse_transport_connects_and_lists_tools() {
    use apatracode_config::{McpOAuthConfig, McpServerConfig};
    use apatracode_mcp::McpClient;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn read_request(sock: &mut TcpStream) -> (String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = sock.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + length {
                    return (
                        head,
                        String::from_utf8_lossy(&buf[pos + 4..pos + 4 + length]).to_string(),
                    );
                }
            }
        }
        (String::from_utf8_lossy(&buf).to_string(), String::new())
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..3 {
            let (mut get_sock, _) = listener.accept().await.unwrap();
            let (head, _) = read_request(&mut get_sock).await;
            assert!(head.starts_with("GET /sse"), "{head}");
            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: keep-alive\r\n\r\n";
            let _ = get_sock.write_all(headers.as_bytes()).await;
            let _ = get_sock
                .write_all("event: endpoint\ndata: /messages?sessionId=s1\n\n".as_bytes())
                .await;
            let (mut post_sock, _) = listener.accept().await.unwrap();
            let (_phead, body) = read_request(&mut post_sock).await;
            let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let id = value.get("id").cloned();
            let method = value["method"].as_str().unwrap_or("");
            if let Some(id) = id {
                let result = match method {
                    "initialize" => {
                        json!({"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"sse-fake","version":"0.1"}})
                    }
                    "tools/list" => {
                        json!({"tools":[{"name":"echo","description":"Echo","inputSchema":{"type":"object"}}]})
                    }
                    _ => json!({}),
                };
                let event = format!(
                    "event: message\ndata: {}\n\n",
                    json!({"jsonrpc":"2.0","id":id,"result":result})
                );
                let _ = get_sock.write_all(event.as_bytes()).await;
                let _ = get_sock.flush().await;
            }
            let _ = post_sock
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        }
    });
    let config = McpServerConfig::Remote {
        url: format!("http://{addr}/sse"),
        headers: HashMap::new(),
        disabled: false,
        transport: Some("sse".into()),
        oauth: None::<McpOAuthConfig>,
    };
    let client = McpClient::connect("sse-fake", &config)
        .await
        .expect("sse connect");
    assert_eq!(client.tools().len(), 1);
    assert_eq!(client.tools()[0].name, "echo");
}

#[tokio::test]
async fn oauth_discovery_registration_exchange_and_refresh() {
    use apatracode_mcp::oauth::{
        authorization_url, discover, exchange_code, pkce_pair, refresh_token, register_client,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_request(sock: &mut tokio::net::TcpStream) -> (String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = sock.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + length {
                    return (
                        head,
                        String::from_utf8_lossy(&buf[pos + 4..pos + 4 + length]).to_string(),
                    );
                }
            }
        }
        (String::from_utf8_lossy(&buf).to_string(), String::new())
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..5 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (head, body) = read_request(&mut sock).await;
            let first = head.lines().next().unwrap_or("");
            let path = first.split_whitespace().nth(1).unwrap_or("");
            let (body_text, content_type) =
                match (first.split_whitespace().next().unwrap_or(""), path) {
                    ("GET", "/.well-known/oauth-protected-resource") => (
                        json!({"authorization_servers": [format!("http://{addr}")]}).to_string(),
                        "application/json",
                    ),
                    ("GET", "/.well-known/oauth-authorization-server") => (
                        json!({
                            "authorization_endpoint": format!("http://{addr}/authorize"),
                            "token_endpoint": format!("http://{addr}/token"),
                            "registration_endpoint": format!("http://{addr}/register"),
                            "scopes_supported": ["mcp"]
                        })
                        .to_string(),
                        "application/json",
                    ),
                    ("POST", "/register") => {
                        (json!({"client_id": "cid"}).to_string(), "application/json")
                    }
                    ("POST", "/token") => {
                        if body.contains("grant_type=refresh_token") {
                            (
                                json!({"access_token":"at2","expires_in":3600}).to_string(),
                                "application/json",
                            )
                        } else {
                            assert!(body.contains("grant_type=authorization_code"));
                            assert!(body.contains("code=good"));
                            assert!(body.contains("code_verifier="));
                            (
                            json!({"access_token":"at1","refresh_token":"rt1","expires_in":3600})
                                .to_string(),
                            "application/json",
                        )
                        }
                    }
                    _ => ("{}".to_string(), "application/json"),
                };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body_text}",
                body_text.len()
            );
            let _ = sock.write_all(response.as_bytes()).await;
        }
    });
    let client = reqwest::Client::new();
    let resource = format!("http://{addr}/mcp");
    let metadata = discover(
        &client,
        &resource,
        Some(&format!(
            "Bearer resource_metadata=\"http://{addr}/.well-known/oauth-protected-resource\""
        )),
    )
    .await
    .unwrap();
    assert_eq!(metadata.token_endpoint, format!("http://{addr}/token"));
    let client_id = register_client(
        &client,
        &metadata,
        "http://127.0.0.1:9999/callback",
        &["mcp".into()],
    )
    .await
    .unwrap();
    assert_eq!(client_id, "cid");
    let (verifier, challenge) = pkce_pair();
    assert!(!challenge.is_empty());
    let url = authorization_url(
        &metadata,
        &client_id,
        "http://127.0.0.1:9999/callback",
        &["mcp".into()],
        "state1",
        &challenge,
    )
    .unwrap();
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("client_id=cid"));
    let token = exchange_code(
        &client,
        &metadata,
        &client_id,
        "good",
        &verifier,
        "http://127.0.0.1:9999/callback",
    )
    .await
    .unwrap();
    assert_eq!(token.access_token, "at1");
    assert_eq!(token.refresh_token.as_deref(), Some("rt1"));
    let refreshed = refresh_token(&client, &token).await.unwrap();
    assert_eq!(refreshed.access_token, "at2");
    assert_eq!(refreshed.refresh_token.as_deref(), Some("rt1"));
}

#[tokio::test]
async fn interactive_oauth_sign_in_callback_stores_token_and_connects() {
    use apatracode_config::{Credentials, McpServerConfig};
    use apatracode_mcp::McpManager;
    use apatracode_mcp::secrets::SecretContext;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn read_request(sock: &mut TcpStream) -> (String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = sock.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + length {
                    return (
                        head,
                        String::from_utf8_lossy(&buf[pos + 4..pos + 4 + length]).to_string(),
                    );
                }
            }
        }
        (String::from_utf8_lossy(&buf).to_string(), String::new())
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..10 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (head, body) = read_request(&mut sock).await;
            let first = head.lines().next().unwrap_or("");
            let method = first.split_whitespace().next().unwrap_or("");
            let path = first.split_whitespace().nth(1).unwrap_or("");
            let lower = head.to_ascii_lowercase();
            let (status, content_type, extra, payload) = if path
                .starts_with("/.well-known/oauth-protected-resource")
            {
                (
                    "200 OK",
                    "application/json",
                    String::new(),
                    json!({"authorization_servers": [format!("http://{addr}")]}).to_string(),
                )
            } else if path.starts_with("/.well-known/oauth-authorization-server") {
                (
                    "200 OK",
                    "application/json",
                    String::new(),
                    json!({
                        "authorization_endpoint": format!("http://{addr}/authorize"),
                        "token_endpoint": format!("http://{addr}/token"),
                        "registration_endpoint": format!("http://{addr}/register")
                    })
                    .to_string(),
                )
            } else if path == "/register" {
                (
                    "200 OK",
                    "application/json",
                    String::new(),
                    json!({"client_id":"cid"}).to_string(),
                )
            } else if path == "/token" {
                (
                    "200 OK",
                    "application/json",
                    String::new(),
                    json!({"access_token":"at1","refresh_token":"rt1","expires_in":3600})
                        .to_string(),
                )
            } else if path == "/mcp" {
                if !lower.contains("authorization: bearer at1") {
                    (
                        "401 Unauthorized",
                        "application/json",
                        format!(
                            "WWW-Authenticate: Bearer resource_metadata=\"http://{addr}/.well-known/oauth-protected-resource\"\r\n"
                        ),
                        "{\"error\":\"unauthorized\"}".to_string(),
                    )
                } else if method == "POST" {
                    let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    if value.get("id").is_none() {
                        (
                            "202 Accepted",
                            "application/json",
                            String::new(),
                            String::new(),
                        )
                    } else {
                        let method = value["method"].as_str().unwrap_or("");
                        let result = match method {
                            "initialize" => {
                                json!({"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"oauth-fake","version":"0.1"}})
                            }
                            "tools/list" => {
                                json!({"tools":[{"name":"echo","description":"Echo","inputSchema":{"type":"object"}}]})
                            }
                            _ => json!({}),
                        };
                        (
                            "200 OK",
                            "application/json",
                            String::new(),
                            json!({"jsonrpc":"2.0","id":value["id"],"result":result}).to_string(),
                        )
                    }
                } else {
                    (
                        "401 Unauthorized",
                        "application/json",
                        String::new(),
                        "{}".to_string(),
                    )
                }
            } else {
                (
                    "404 Not Found",
                    "application/json",
                    String::new(),
                    "{}".to_string(),
                )
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            let _ = sock.write_all(response.as_bytes()).await;
        }
    });

    let data_dir = std::env::temp_dir().join(format!("mcp-oauth-data-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&data_dir).unwrap();
    let registry = Arc::new(Registry::new());
    let manager = Arc::new(McpManager::new(registry.clone()));
    manager.set_context(SecretContext::new(
        Credentials::default(),
        None,
        Some(data_dir.clone()),
    ));
    let config = McpServerConfig::Remote {
        url: format!("http://{addr}/mcp"),
        headers: HashMap::new(),
        disabled: false,
        transport: None,
        oauth: None,
    };
    manager.set_server("remote", config).await;
    let auth_url = manager
        .begin_sign_in("remote")
        .await
        .expect("begin sign-in");
    let parsed = reqwest::Url::parse(&auth_url).unwrap();
    let mut redirect_uri = None;
    let mut state = None;
    for (key, value) in parsed.query_pairs() {
        if key == "redirect_uri" {
            redirect_uri = Some(value.to_string());
        } else if key == "state" {
            state = Some(value.to_string());
        }
    }
    let redirect_uri = reqwest::Url::parse(&redirect_uri.unwrap()).unwrap();
    let port = redirect_uri.port().unwrap();
    let state = state.unwrap();
    let mut callback = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "GET /callback?code=good&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    );
    callback.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    callback.read_to_string(&mut response).await.unwrap();
    assert!(response.contains("Signed in"), "{response}");

    let mut connected = false;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if manager
            .list()
            .into_iter()
            .any(|status| status.name == "remote" && status.connected)
        {
            connected = true;
            break;
        }
    }
    assert!(
        connected,
        "server should reconnect after sign-in: {:?}",
        manager.list()
    );
    assert!(registry.get("mcp_remote_echo").is_some());
    let saved = apatracode_config::load(&data_dir).unwrap();
    assert_eq!(saved.credentials.mcp_tokens["remote"].access_token, "at1");
}

#[tokio::test]
async fn legacy_sse_refreshes_expired_token_once() {
    use apatracode_config::McpToken;
    use apatracode_mcp::http::TokenCallback;
    use apatracode_mcp::sse::SseTransport;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn read_request(sock: &mut TcpStream) -> (String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = sock.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + length {
                    return (
                        head,
                        String::from_utf8_lossy(&buf[pos + 4..pos + 4 + length]).to_string(),
                    );
                }
            }
        }
        (String::from_utf8_lossy(&buf).to_string(), String::new())
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        // 1. expired token on SSE GET
        let (mut sock, _) = listener.accept().await.unwrap();
        let (head, _) = read_request(&mut sock).await;
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer old")
        );
        let _ = sock
            .write_all(
                b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
        drop(sock);
        // 2. token refresh
        let (mut sock, _) = listener.accept().await.unwrap();
        let (head, body) = read_request(&mut sock).await;
        assert!(head.starts_with("POST /token"), "{head}");
        assert!(body.contains("grant_type=refresh_token"));
        let payload =
            json!({"access_token":"new","refresh_token":"rt1","expires_in":3600}).to_string();
        let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}", payload.len()).as_bytes()).await;
        drop(sock);
        // 3. SSE GET with refreshed token
        let (mut get_sock, _) = listener.accept().await.unwrap();
        let (head, _) = read_request(&mut get_sock).await;
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer new")
        );
        let _ = get_sock
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
            .await;
        let _ = get_sock
            .write_all(b"event: endpoint\ndata: /messages?sessionId=s1\n\n")
            .await;
        // 4. POST message
        let (mut post_sock, _) = listener.accept().await.unwrap();
        let (head, body) = read_request(&mut post_sock).await;
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer new")
        );
        let value: Value = serde_json::from_str(&body).unwrap();
        let event = format!(
            "event: message\ndata: {}\n\n",
            json!({"jsonrpc":"2.0","id":value["id"],"result":{"ok":true}})
        );
        let _ = get_sock.write_all(event.as_bytes()).await;
        let _ = post_sock
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
    });
    let refreshed = Arc::new(std::sync::Mutex::new(None::<String>));
    let flag = refreshed.clone();
    let callback: TokenCallback = Arc::new(move |token| {
        *flag.lock().unwrap() = Some(token.access_token);
    });
    let token = McpToken {
        access_token: "old".into(),
        refresh_token: Some("rt1".into()),
        token_endpoint: Some(format!("http://{addr}/token")),
        client_id: Some("cid".into()),
        expires_at: None,
    };
    let mut transport = SseTransport::with_token(
        &format!("http://{addr}/sse"),
        &HashMap::new(),
        Some(token),
        Some(callback),
    );
    let result = transport.request("initialize", json!({})).await.unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(*refreshed.lock().unwrap(), Some("new".to_string()));
}
