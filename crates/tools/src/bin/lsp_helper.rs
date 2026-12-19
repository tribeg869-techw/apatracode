//! Small fake LSP server over stdio used by the `lsp` tool tests.

use std::io::{BufRead, BufReader, Read, Write};

use serde_json::{Value, json};

fn send(stdout: &mut impl Write, message: &Value) {
    let body = serde_json::to_vec(message).unwrap_or_default();
    let _ = write!(stdout, "Content-Length: {}\r\n\r\n", body.len());
    let _ = stdout.write_all(&body);
    let _ = stdout.flush();
}

fn read_message(reader: &mut BufReader<impl Read>) -> Option<Value> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).ok()?;
        if read == 0 {
            return None;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            length = rest.trim().parse().ok();
        }
    }
    let length = length?;
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn main() {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut opened_uri = String::new();
    while let Some(message) = read_message(&mut reader) {
        let method = message["method"].as_str().unwrap_or("").to_string();
        let id = message.get("id").cloned();
        match method.as_str() {
            "initialize" => {
                if let Some(id) = id {
                    send(
                        &mut out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"capabilities": {}}
                        }),
                    );
                }
            }
            "initialized" => {}
            "textDocument/didOpen" => {
                opened_uri = message["params"]["textDocument"]["uri"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                send(
                    &mut out,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "textDocument/publishDiagnostics",
                        "params": {
                            "uri": opened_uri,
                            "diagnostics": [{
                                "range": {
                                    "start": {"line": 0, "character": 0},
                                    "end": {"line": 0, "character": 5}
                                },
                                "severity": 1,
                                "code": "E1",
                                "message": "fake diagnostic"
                            }]
                        }
                    }),
                );
            }
            "textDocument/hover" => {
                if let Some(id) = id {
                    send(
                        &mut out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"contents": {"kind": "markdown", "value": "hover text"}}
                        }),
                    );
                }
            }
            "textDocument/definition" => {
                if let Some(id) = id {
                    send(
                        &mut out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": [{
                                "uri": opened_uri,
                                "range": {
                                    "start": {"line": 1, "character": 2},
                                    "end": {"line": 1, "character": 4}
                                }
                            }]
                        }),
                    );
                }
            }
            "textDocument/references" => {
                if let Some(id) = id {
                    send(
                        &mut out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": [
                                {"uri": opened_uri, "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 4}}},
                                {"uri": opened_uri, "range": {"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 1}}}
                            ]
                        }),
                    );
                }
            }
            "shutdown" => {
                if let Some(id) = id {
                    send(
                        &mut out,
                        &json!({"jsonrpc": "2.0", "id": id, "result": null}),
                    );
                }
            }
            "exit" => break,
            _ => {
                if let Some(id) = id {
                    send(
                        &mut out,
                        &json!({"jsonrpc": "2.0", "id": id, "result": null}),
                    );
                }
            }
        }
    }
}
