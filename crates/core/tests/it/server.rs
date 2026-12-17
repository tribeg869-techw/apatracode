use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use apatracode_core::{Engine, SessionStore, serve};
use apatracode_providers::{
    Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream,
};
use futures_util::stream::{self, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

use super::engine_helpers::*;

type ClientWrite = WriteHalf<DuplexStream>;
type ClientReader = BufReader<ReadHalf<DuplexStream>>;

fn setup(provider: Arc<dyn Provider>, tag: &str) -> (Engine, SessionStore, PathBuf) {
    let dir = temp_dir(tag);
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(provider, registry(), store.clone(), "test-model".into());
    (engine, store, dir)
}

async fn start(engine: Engine) -> (ClientWrite, ClientReader) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(server);
    tokio::spawn(async move {
        let _ = serve(engine, BufReader::new(server_read), server_write).await;
    });
    let (client_read, client_write) = tokio::io::split(client);
    (client_write, BufReader::new(client_read))
}

async fn send(w: &mut ClientWrite, value: Value) {
    let mut line = serde_json::to_string(&value).unwrap();
    line.push('\n');
    w.write_all(line.as_bytes()).await.unwrap();
    w.flush().await.unwrap();
}

async fn send_raw(w: &mut ClientWrite, text: &str) {
    w.write_all(text.as_bytes()).await.unwrap();
    w.flush().await.unwrap();
}

async fn read_value(r: &mut ClientReader) -> Value {
    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(2), r.read_line(&mut line))
        .await
        .expect("server reply timed out");
    assert!(read.unwrap() > 0, "server closed the connection");
    serde_json::from_str(&line).expect("valid JSON line")
}

async fn new_session(w: &mut ClientWrite, r: &mut ClientReader, cwd: &PathBuf) -> String {
    send(w, json!({"id": 1, "method": "session/new", "params": {"cwd": cwd}})).await;
    let response = read_value(r).await;
    response["result"]["session_id"].as_str().expect("session_id").to_string()
}

struct InfiniteProvider;

impl Provider for InfiniteProvider {
    fn stream(&self, _request: ProviderRequest) -> ProviderStream {
        let first = stream::once(async { Ok(ProviderEvent::TextDelta("part".into())) });
        let rest = stream::pending::<Result<ProviderEvent, ProviderError>>();
        Box::pin(first.chain(rest))
    }
}

#[tokio::test]
async fn session_new_creates_a_session_file() {
    let provider = Scripted::new(vec![]);
    let (engine, store, cwd) = setup(provider, "rpc-new");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;
    assert!(store.dir().join(format!("{session_id}.jsonl")).exists());
}

#[tokio::test]
async fn turn_start_streams_notifications_and_finishes() {
    let provider = Scripted::new(vec![text_reply("hi")]);
    let (engine, _store, cwd) = setup(provider, "rpc-turn");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "turn/start", "params": {"session_id": session_id, "prompt": "hello"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["id"], 2);
    let turn_id = response["result"]["turn_id"].as_str().unwrap().to_string();

    let mut events = Vec::new();
    loop {
        let note = read_value(&mut r).await;
        assert_eq!(note["method"], "turn/event");
        assert_eq!(note["params"]["turn_id"], turn_id);
        assert_eq!(note["params"]["session_id"], session_id);
        let event = note["params"]["event"].clone();
        let finished = event["kind"] == "turn_finished";
        events.push(event);
        if finished {
            break;
        }
    }
    assert_eq!(events.first().unwrap()["kind"], "text_delta");
    assert_eq!(events.last().unwrap()["reason"], "completed");
}

#[tokio::test]
async fn turn_cancel_stops_a_hanging_turn() {
    let provider: Arc<dyn Provider> = Arc::new(InfiniteProvider);
    let (engine, _store, cwd) = setup(provider, "rpc-cancel");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "turn/start", "params": {"session_id": session_id, "prompt": "go"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let turn_id = response["result"]["turn_id"].as_str().unwrap().to_string();

    let first_note = read_value(&mut r).await;
    assert_eq!(first_note["params"]["event"]["kind"], "text_delta");

    send(
        &mut w,
        json!({"id": 3, "method": "turn/cancel", "params": {"session_id": session_id, "turn_id": turn_id}}),
    )
    .await;

    let mut saw_cancel_response = false;
    let mut saw_finished = false;
    for _ in 0..4 {
        let value = read_value(&mut r).await;
        if value["id"] == 3 {
            assert!(value.get("error").is_none() || value["error"].is_null());
            assert_eq!(value["result"], json!({}));
            saw_cancel_response = true;
        } else if value["method"] == "turn/event"
            && value["params"]["event"]["kind"] == "turn_finished"
        {
            assert_eq!(value["params"]["event"]["reason"], "cancelled");
            saw_finished = true;
        }
        if saw_cancel_response && saw_finished {
            break;
        }
    }
    assert!(saw_cancel_response, "no turn/cancel response");
    assert!(saw_finished, "no cancelled turn_finished notification");
}

#[tokio::test]
async fn unknown_method_answers_with_an_error_and_keeps_the_connection() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, cwd) = setup(provider, "rpc-unknown");
    let (mut w, mut r) = start(engine).await;

    send(&mut w, json!({"id": 9, "method": "no/such/method", "params": {}})).await;
    let response = read_value(&mut r).await;
    assert_eq!(response["id"], 9);
    assert!(response["error"]["message"].as_str().is_some());

    let session_id = new_session(&mut w, &mut r, &cwd).await;
    assert!(!session_id.is_empty());
}

#[tokio::test]
async fn malformed_line_reports_a_parse_error_and_survives() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, cwd) = setup(provider, "rpc-parse");
    let (mut w, mut r) = start(engine).await;

    send_raw(&mut w, "not json at all\n").await;
    let response = read_value(&mut r).await;
    let message = response["error"]["message"].as_str().unwrap_or_default();
    assert!(message.to_lowercase().contains("parse"), "got: {message}");

    let session_id = new_session(&mut w, &mut r, &cwd).await;
    assert!(!session_id.is_empty());
}

#[tokio::test]
async fn session_resume_returns_earlier_messages() {
    let provider = Scripted::new(vec![text_reply("hi")]);
    let (engine, store, cwd) = setup(provider, "rpc-resume");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "turn/start", "params": {"session_id": session_id, "prompt": "hello"}}),
    )
    .await;
    let _ = read_value(&mut r).await;
    loop {
        let note = read_value(&mut r).await;
        if note["params"]["event"]["kind"] == "turn_finished" {
            break;
        }
    }

    let empty = Scripted::new(vec![]);
    let second = Engine::new(empty, registry(), store, "test-model".into());
    let (mut w2, mut r2) = start(second).await;
    send(&mut w2, json!({"id": 5, "method": "session/resume", "params": {"session_id": session_id}})).await;
    let response = read_value(&mut r2).await;
    let messages = response["result"]["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"], "hello");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"], "hi");
}

#[tokio::test]
async fn cancel_works_while_another_request_waits_for_the_engine() {
    let provider: Arc<dyn Provider> = Arc::new(InfiniteProvider);
    let (engine, _store, cwd) = setup(provider, "rpc-cancel-blocked");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "turn/start", "params": {"session_id": session_id, "prompt": "go"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let turn_id = response["result"]["turn_id"].as_str().unwrap().to_string();
    let first_note = read_value(&mut r).await;
    assert_eq!(first_note["params"]["event"]["kind"], "text_delta");

    // This request needs the engine lock held by the running turn.
    send(&mut w, json!({"id": 4, "method": "session/new", "params": {"cwd": cwd}})).await;
    send(
        &mut w,
        json!({"id": 3, "method": "turn/cancel", "params": {"session_id": session_id, "turn_id": turn_id}}),
    )
    .await;

    let mut saw_cancel_response = false;
    let mut saw_finished = false;
    let mut saw_new_session = false;
    for _ in 0..8 {
        let value = read_value(&mut r).await;
        if value["id"] == 3 {
            saw_cancel_response = true;
        } else if value["id"] == 4 {
            saw_new_session = value["result"]["session_id"].as_str().is_some();
        } else if value["method"] == "turn/event"
            && value["params"]["event"]["kind"] == "turn_finished"
        {
            assert_eq!(value["params"]["event"]["reason"], "cancelled");
            saw_finished = true;
        }
        if saw_cancel_response && saw_finished && saw_new_session {
            break;
        }
    }
    assert!(saw_cancel_response, "turn/cancel was not answered while another request waited");
    assert!(saw_finished, "the cancelled turn never finished");
    assert!(saw_new_session, "the waiting session/new never completed");
}


async fn drive_turn(
    w: &mut ClientWrite,
    r: &mut ClientReader,
    session_id: &str,
    decision: &str,
) -> (Vec<Value>, Vec<Value>) {
    send(
        w,
        json!({"id": 2, "method": "turn/start", "params": {"session_id": session_id, "prompt": "go"}}),
    )
    .await;
    let response = read_value(r).await;
    assert_eq!(response["id"], 2, "{response}");
    let turn_id = response["result"]["turn_id"].as_str().expect("turn_id").to_string();

    let mut events = Vec::new();
    let mut requests = Vec::new();
    let mut next_respond_id: u64 = 100;
    for _ in 0..24 {
        let value = read_value(r).await;
        if value["method"] == "approval/request" {
            requests.push(value["params"].clone());
            let approval_id = value["params"]["approval_id"].as_str().unwrap().to_string();
            next_respond_id += 1;
            send(
                w,
                json!({
                    "id": next_respond_id,
                    "method": "approval/respond",
                    "params": {"approval_id": approval_id, "decision": decision}
                }),
            )
            .await;
        } else if value.get("id").and_then(Value::as_u64).is_some_and(|id| id >= 100) {
            assert!(value["error"].is_null(), "approval/respond failed: {value}");
        } else if value["method"] == "turn/event" {
            assert_eq!(value["params"]["turn_id"], turn_id);
            let event = value["params"]["event"].clone();
            let finished = event["kind"] == "turn_finished";
            if finished {
                assert_eq!(event["reason"], "completed");
            }
            events.push(event);
            if finished {
                return (events, requests);
            }
        }
    }
    panic!("turn did not finish; events: {events:?}");
}

#[tokio::test]
async fn approval_deny_reports_tool_failure_and_leaves_the_file_absent() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            json!({"path": "new.txt", "content": "hello"}),
        ),
        text_reply("done"),
    ]);
    let (engine, _store, cwd) = setup(provider, "rpc-approval-deny");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    let (events, requests) = drive_turn(&mut w, &mut r, &session_id, "deny").await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["tool"], "write_file");
    assert!(requests[0]["summary"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(requests[0]["diff"].as_str().unwrap_or_default().contains("+hello"));
    assert!(events.iter().any(|event| {
        event["kind"] == "tool_result"
            && event["ok"] == false
            && event["content"] == "Denied by the user."
    }));
    assert!(!cwd.join("new.txt").exists());
}

#[tokio::test]
async fn approval_allow_once_runs_the_tool() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            json!({"path": "made.txt", "content": "hello"}),
        ),
        text_reply("done"),
    ]);
    let (engine, _store, cwd) = setup(provider, "rpc-approval-allow");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    let (events, requests) = drive_turn(&mut w, &mut r, &session_id, "allow_once").await;
    assert_eq!(requests.len(), 1);
    assert!(events.iter().any(|event| event["kind"] == "tool_result" && event["ok"] == true));
    assert_eq!(std::fs::read_to_string(cwd.join("made.txt")).unwrap(), "hello");
}

#[tokio::test]
async fn unknown_approval_id_answers_with_an_error_and_keeps_the_connection() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, cwd) = setup(provider, "rpc-approval-unknown");
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({"id": 9, "method": "approval/respond", "params": {"approval_id": "nope", "decision": "deny"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["id"], 9);
    assert!(response["error"]["message"].as_str().is_some());

    let session_id = new_session(&mut w, &mut r, &cwd).await;
    assert!(!session_id.is_empty());
}

#[tokio::test]
async fn plan_mode_blocks_writes_without_asking_for_approval() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            json!({"path": "x.txt", "content": "no"}),
        ),
        text_reply("done"),
    ]);
    let (engine, _store, cwd) = setup(provider.clone(), "rpc-plan-mode");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 5, "method": "session/set_mode", "params": {"session_id": session_id, "mode": "plan"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["id"], 5, "{response}");
    assert!(response["error"].is_null(), "{response}");

    let (events, requests) = drive_turn(&mut w, &mut r, &session_id, "deny").await;
    assert!(requests.is_empty(), "plan mode must not ask approval for writes");
    assert!(events.iter().any(|event| {
        event["kind"] == "tool_result"
            && event["ok"] == false
            && event["content"].as_str().unwrap_or_default().contains("plan mode")
    }));
    assert!(!cwd.join("x.txt").exists());

    let calls = provider.calls();
    let names: Vec<&str> = calls[0].tools.iter().map(|tool| tool.name.as_str()).collect();
    assert!(!names.contains(&"write_file"), "{names:?}");
    assert!(names.contains(&"read_file"), "{names:?}");
}

#[tokio::test]
async fn session_latest_returns_the_newest_session_for_the_directory() {
    let provider = Scripted::new(vec![text_reply("hi")]);
    let (engine, store, cwd) = setup(provider, "rpc-latest");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "turn/start", "params": {"session_id": session_id, "prompt": "hello"}}),
    )
    .await;
    let _ = read_value(&mut r).await;
    loop {
        let note = read_value(&mut r).await;
        if note["method"] == "turn/event" && note["params"]["event"]["kind"] == "turn_finished" {
            break;
        }
    }

    let second = Engine::new(Scripted::new(vec![]), registry(), store, "test-model".into());
    let (mut w2, mut r2) = start(second).await;
    send(&mut w2, json!({"id": 3, "method": "session/latest", "params": {"cwd": cwd}})).await;
    let response = read_value(&mut r2).await;
    let session = &response["result"]["session"];
    assert_eq!(session["session_id"], session_id);
    let messages = session["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["content"], "hello");
    assert_eq!(messages[1]["content"], "hi");

    let empty_dir = temp_dir("rpc-latest-empty");
    let third = Engine::new(
        Scripted::new(vec![]),
        registry(),
        apatracode_core::SessionStore::new(temp_dir("rpc-latest-empty-store")),
        "test-model".into(),
    );
    let (mut w3, mut r3) = start(third).await;
    send(&mut w3, json!({"id": 4, "method": "session/latest", "params": {"cwd": empty_dir}})).await;
    let empty = read_value(&mut r3).await;
    assert!(empty["result"]["session"].is_null(), "{empty}");
}

#[tokio::test]
async fn tool_call_allows_read_only_tools_and_refuses_writes() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, cwd) = setup(provider, "rpc-tool-call");
    std::fs::write(cwd.join("a.txt"), "file text").unwrap();
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 20, "method": "tool/call", "params": {"session_id": session_id, "tool": "read_file", "arguments": {"path": "a.txt"}}}),
    )
    .await;
    let read = read_value(&mut r).await;
    assert_eq!(read["result"]["ok"], true, "{read}");
    assert!(read["result"]["content"].as_str().unwrap_or_default().contains("file text"));

    send(
        &mut w,
        json!({"id": 21, "method": "tool/call", "params": {"session_id": session_id, "tool": "write_file", "arguments": {"path": "x.txt", "content": "no"}}}),
    )
    .await;
    let write = read_value(&mut r).await;
    assert_eq!(write["result"]["ok"], false, "{write}");
    assert!(write["result"]["error"].as_str().unwrap_or_default().contains("not allowed"));
    assert!(!cwd.join("x.txt").exists());
}

#[tokio::test]
async fn session_list_returns_entries_with_preview() {
    let provider = Scripted::new(vec![text_reply("hi")]);
    let (engine, _store, cwd) = setup(provider, "rpc-session-list");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "turn/start", "params": {"session_id": session_id, "prompt": "hello"}}),
    )
    .await;
    let _ = read_value(&mut r).await;
    loop {
        let note = read_value(&mut r).await;
        if note["method"] == "turn/event" && note["params"]["event"]["kind"] == "turn_finished" {
            break;
        }
    }

    send(&mut w, json!({"id": 30, "method": "session/list", "params": {"cwd": cwd}})).await;
    let response = read_value(&mut r).await;
    let sessions = response["result"]["sessions"].as_array().expect("sessions");
    assert!(!sessions.is_empty());
    assert_eq!(sessions[0]["session_id"], session_id);
    assert_eq!(sessions[0]["preview"], "hello");
    assert!(sessions[0]["updated_at"].as_u64().is_some());
}
