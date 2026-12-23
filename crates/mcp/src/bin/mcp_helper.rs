//! Small stdio MCP server used by the integration tests.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = value.get("id").cloned() else {
            continue;
        };
        let method = value["method"].as_str().unwrap_or("");
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "instructions": "Use read-only tools first.",
                "serverInfo": { "name": "fake", "version": "0.1" }
            }),
            "tools/list" => {
                if value["params"]["cursor"].as_str() == Some("next") {
                    json!({
                        "tools": [{
                            "name": "read_thing",
                            "description": "Read",
                            "inputSchema": { "type": "object" },
                            "annotations": { "readOnlyHint": true }
                        }]
                    })
                } else {
                    json!({
                        "tools": [{
                            "name": "echo",
                            "description": "Echo text",
                            "inputSchema": { "type": "object" },
                            "annotations": { "readOnlyHint": false }
                        }],
                        "nextCursor": "next"
                    })
                }
            }
            "tools/call" => {
                let name = value["params"]["name"].as_str().unwrap_or("");
                let text = value["params"]["arguments"]["text"].as_str().unwrap_or("");
                json!({ "content": [{ "type": "text", "text": format!("{name}: {text}") }] })
            }
            "resources/list" => json!({
                "resources": [{
                    "uri": "file:///notes.md",
                    "name": "notes",
                    "description": "Project notes",
                    "mimeType": "text/markdown"
                }]
            }),
            "resources/read" => json!({
                "contents": [{ "uri": "file:///notes.md", "text": "resource body", "mimeType": "text/markdown" }]
            }),
            "prompts/list" => json!({
                "prompts": [{ "name": "review", "description": "Review a diff" }]
            }),
            "prompts/get" => json!({
                "description": "Review a diff",
                "messages": [{ "role": "user", "content": { "type": "text", "text": "review this" } }]
            }),
            _ => json!({}),
        };
        let _ = writeln!(
            stdout,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "result": result})
        );
        let _ = stdout.flush();
    }
}
