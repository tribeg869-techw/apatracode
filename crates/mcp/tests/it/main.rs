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
    assert_eq!(
        registry.get("mcp_fake_read_thing").unwrap().spec().risk,
        Risk::Read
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
