use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use apatracode_config::PermissionPreset;
use apatracode_core::{ConfigState, Engine, SessionStore, serve};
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
    let mut state = ConfigState::default();
    state.config.permission = PermissionPreset::Guard;
    let engine =
        Engine::new(provider, registry(), store.clone(), "test-model".into()).with_config(state);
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
    send(
        w,
        json!({"id": 1, "method": "session/new", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(r).await;
    response["result"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_string()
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

    send(
        &mut w,
        json!({"id": 9, "method": "no/such/method", "params": {}}),
    )
    .await;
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
    send(
        &mut w2,
        json!({"id": 5, "method": "session/resume", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r2).await;
    let messages = response["result"]["messages"]
        .as_array()
        .expect("messages array");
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
    send(
        &mut w,
        json!({"id": 4, "method": "session/new", "params": {"cwd": cwd}}),
    )
    .await;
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
    assert!(
        saw_cancel_response,
        "turn/cancel was not answered while another request waited"
    );
    assert!(saw_finished, "the cancelled turn never finished");
    assert!(saw_new_session, "the waiting session/new never completed");
}

#[tokio::test]
async fn rpcs_complete_while_turn_is_running() {
    let provider: Arc<dyn Provider> = Arc::new(InfiniteProvider);
    let (engine, _store, cwd) = setup(provider, "rpc-non-blocking-turn");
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

    // Without cancelling the running turn, session/new, queue/add, and session/cost
    // must all answer immediately because the engine mutex is no longer held across awaits.
    send(
        &mut w,
        json!({"id": 3, "method": "session/new", "params": {"cwd": cwd}}),
    )
    .await;
    send(
        &mut w,
        json!({"id": 4, "method": "queue/add", "params": {"session_id": session_id, "content": "follow up"}}),
    )
    .await;
    send(
        &mut w,
        json!({"id": 5, "method": "session/cost", "params": {"session_id": session_id}}),
    )
    .await;

    let mut saw_new = false;
    let mut saw_queue = false;
    let mut saw_cost = false;
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(3));
    tokio::pin!(deadline);
    while !(saw_new && saw_queue && saw_cost) {
        tokio::select! {
            _ = &mut deadline => panic!(
                "RPCs blocked while turn was running: new={saw_new} queue={saw_queue} cost={saw_cost}"
            ),
            value = read_value(&mut r) => {
                if value["id"] == 3 {
                    assert!(value["result"]["session_id"].as_str().is_some());
                    saw_new = true;
                } else if value["id"] == 4 {
                    assert_eq!(value["result"]["content"], "follow up");
                    saw_queue = true;
                } else if value["id"] == 5 {
                    assert!(value["result"]["messages"].as_u64().unwrap_or(0) >= 1);
                    saw_cost = true;
                }
            }
        }
    }

    send(
        &mut w,
        json!({"id": 6, "method": "turn/cancel", "params": {"session_id": session_id, "turn_id": turn_id}}),
    )
    .await;
    for _ in 0..8 {
        let value = read_value(&mut r).await;
        if value["method"] == "turn/event" && value["params"]["event"]["kind"] == "turn_finished" {
            assert_eq!(value["params"]["event"]["reason"], "cancelled");
            return;
        }
    }
    panic!("the running turn did not finish after cancel");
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
    let turn_id = response["result"]["turn_id"]
        .as_str()
        .expect("turn_id")
        .to_string();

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
        } else if value
            .get("id")
            .and_then(Value::as_u64)
            .is_some_and(|id| id >= 100)
        {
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
    assert!(
        requests[0]["summary"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(
        requests[0]["diff"]
            .as_str()
            .unwrap_or_default()
            .contains("+hello")
    );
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
    assert!(
        events
            .iter()
            .any(|event| event["kind"] == "tool_result" && event["ok"] == true)
    );
    assert_eq!(
        std::fs::read_to_string(cwd.join("made.txt")).unwrap(),
        "hello"
    );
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
        json!({"id": 5, "method": "session/set_mode", "params": {"session_id": session_id, "mode": "spark"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["id"], 5, "{response}");
    assert!(response["error"].is_null(), "{response}");

    let (events, requests) = drive_turn(&mut w, &mut r, &session_id, "deny").await;
    assert!(
        requests.is_empty(),
        "spark mode must not ask approval for writes"
    );
    assert!(events.iter().any(|event| {
        event["kind"] == "tool_result"
            && event["ok"] == false
            && event["content"]
                .as_str()
                .unwrap_or_default()
                .contains("spark mode")
    }));
    assert!(!cwd.join("x.txt").exists());

    let calls = provider.calls();
    let names: Vec<&str> = calls[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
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

    let second = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    );
    let (mut w2, mut r2) = start(second).await;
    send(
        &mut w2,
        json!({"id": 3, "method": "session/latest", "params": {"cwd": cwd}}),
    )
    .await;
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
    send(
        &mut w3,
        json!({"id": 4, "method": "session/latest", "params": {"cwd": empty_dir}}),
    )
    .await;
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
    assert!(
        read["result"]["content"]
            .as_str()
            .unwrap_or_default()
            .contains("file text")
    );

    send(
        &mut w,
        json!({"id": 21, "method": "tool/call", "params": {"session_id": session_id, "tool": "write_file", "arguments": {"path": "x.txt", "content": "no"}}}),
    )
    .await;
    let write = read_value(&mut r).await;
    assert_eq!(write["result"]["ok"], false, "{write}");
    assert!(
        write["result"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("not allowed")
    );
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

    send(
        &mut w,
        json!({"id": 30, "method": "session/list", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let sessions = response["result"]["sessions"].as_array().expect("sessions");
    assert!(!sessions.is_empty());
    assert_eq!(sessions[0]["session_id"], session_id);
    assert_eq!(sessions[0]["preview"], "hello");
    assert!(sessions[0]["updated_at"].as_u64().is_some());
}

#[tokio::test]
async fn permission_round_trip_and_unknown_preset() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, cwd) = setup(provider, "rpc-permission");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "session/set_permission", "params": {"session_id": session_id, "permission": "blaze"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["permission"], "blaze", "{response}");

    send(
        &mut w,
        json!({"id": 3, "method": "session/set_permission", "params": {"session_id": session_id, "permission": "nope"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["error"]["code"], -32602, "{response}");
}

#[tokio::test]
async fn config_get_hides_keys_and_config_set_persists() {
    let dir = temp_dir("rpc-config");
    let mut state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state
        .credentials
        .keys
        .insert("openai".into(), "sk-old".into());
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({"id": 2, "method": "config/get", "params": {}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let text = response.to_string();
    assert!(!text.contains("sk-old"), "key leaked: {text}");
    assert_eq!(response["result"]["hasKey"]["openai"], true, "{response}");

    send(
        &mut w,
        json!({
            "id": 3,
            "method": "config/set",
            "params": {
                "defaultModel": "local:m1",
                "permission": "guard",
                "theme": "light",
                "thinking": "medium",
                "retry": {"maxRetries": 1, "baseDelayMs": 2, "streamStallTimeoutMs": 1000},
                "requestLog": {"enabled": true, "includeBodies": true, "keepOnDevice": true, "paused": false, "maxEntries": 20},
                "fallback": [{"provider": "local", "model": "m2"}],
                "providers": {
                    "local": {
                        "name": "Local",
                        "service": "openai-compatible",
                        "baseUrl": "http://127.0.0.1:1/v1",
                        "models": [],
                        "apiKey": "sk-secret",
                        "apiKeys": [{"name": "backup", "key": "sk-pool", "enabled": true}]
                    }
                }
            }
        }),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["error"].is_null(), "{response}");
    assert_eq!(response["result"]["defaultModel"], "local:m1", "{response}");
    assert_eq!(response["result"]["hasKey"]["local"], true, "{response}");
    assert!(
        !response.to_string().contains("sk-secret"),
        "key leaked: {response}"
    );

    let loaded = apatracode_config::load(&dir).unwrap();
    assert_eq!(loaded.config.default_model.as_deref(), Some("local:m1"));
    assert_eq!(loaded.config.permission, PermissionPreset::Guard);
    assert_eq!(loaded.config.theme, apatracode_config::Theme::Light);
    assert_eq!(loaded.config.thinking.as_deref(), Some("medium"));
    assert_eq!(loaded.config.retry.max_retries, 1);
    assert_eq!(loaded.config.fallback[0].model, "m2");
    assert!(loaded.config.request_log.enabled);
    assert_eq!(loaded.credentials.keys["local"], "sk-secret");
    assert_eq!(loaded.credentials.pools["local"][0].key, "sk-pool");
}

#[tokio::test]
async fn provider_test_and_models_against_fake_endpoint() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let read = sock.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..read]);
            let response = if request.starts_with("GET") {
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"data\":[{\"id\":\"m1\"},{\"id\":\"m2\"}]}".to_string()
            } else {
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string()
            };
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.flush().await;
        }
    });

    let dir = temp_dir("rpc-provider-test");
    let mut state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.providers.insert(
        "local".into(),
        apatracode_config::ProviderConfig {
            name: "Local".into(),
            service: apatracode_config::ProviderService::OpenAiCompatible,
            base_url: format!("http://{addr}"),
            enabled: true,
            headers: std::collections::HashMap::new(),
            proxy: None,
            models: Vec::new(),
        },
    );
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({"id": 2, "method": "provider/models", "params": {"providerId": "local"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["models"][0], "m1", "{response}");

    send(
        &mut w,
        json!({"id": 3, "method": "provider/test", "params": {"providerId": "local", "model": "m1"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ok"], true, "{response}");
}

#[tokio::test]
async fn provider_test_reports_failure_message() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let body = "{\"error\":{\"message\":\"bad key\"}}";
        let response = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(response.as_bytes()).await;
        let _ = sock.flush().await;
    });
    let dir = temp_dir("rpc-provider-fail");
    let mut state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.providers.insert(
        "local".into(),
        apatracode_config::ProviderConfig {
            name: "Local".into(),
            service: apatracode_config::ProviderService::OpenAiCompatible,
            base_url: format!("http://{addr}"),
            enabled: true,
            headers: std::collections::HashMap::new(),
            proxy: None,
            models: Vec::new(),
        },
    );
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    send(
        &mut w,
        json!({"id": 2, "method": "provider/test", "params": {"providerId": "local", "model": "m1"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ok"], false, "{response}");
    assert!(
        response["result"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("401"),
        "{response}"
    );
}

#[tokio::test]
async fn mcp_server_rpcs_persist_list_reconnect_and_remove() {
    let dir = temp_dir("rpc-mcp");
    let mut state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.compaction.auto = false;
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({
            "id": 2,
            "method": "mcp/set_server",
            "params": {
                "name": "local-off",
                "config": {
                    "type": "local",
                    "command": ["definitely-not-a-real-binary-apatracode"],
                    "environment": {},
                    "disabled": true
                }
            }
        }),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["error"].is_null(), "{response}");
    assert_eq!(
        response["result"]["server"]["connected"], false,
        "{response}"
    );
    assert!(
        response["result"]["server"]["error"].is_null(),
        "{response}"
    );

    let loaded = apatracode_config::load(&dir).unwrap();
    assert!(loaded.config.mcp.servers.contains_key("local-off"));

    send(&mut w, json!({"id": 3, "method": "mcp/list", "params": {}})).await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["servers"][0]["name"], "local-off",
        "{response}"
    );

    send(
        &mut w,
        json!({
            "id": 4,
            "method": "mcp/set_server",
            "params": {
                "name": "broken",
                "config": {
                    "type": "local",
                    "command": ["definitely-not-a-real-binary-apatracode"],
                    "environment": {},
                    "disabled": false
                }
            }
        }),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["server"]["connected"], false,
        "{response}"
    );
    assert!(
        response["result"]["server"]["error"].is_string(),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 5, "method": "mcp/reconnect", "params": {"name": "broken"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["server"]["connected"], false,
        "{response}"
    );
    assert!(
        response["result"]["server"]["error"].is_string(),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 6, "method": "mcp/remove_server", "params": {"name": "broken"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["error"].is_null(), "{response}");

    let loaded = apatracode_config::load(&dir).unwrap();
    assert!(!loaded.config.mcp.servers.contains_key("broken"));
    assert!(loaded.config.mcp.servers.contains_key("local-off"));

    send(&mut w, json!({"id": 7, "method": "mcp/list", "params": {}})).await;
    let response = read_value(&mut r).await;
    let names: Vec<&str> = response["result"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|server| server["name"].as_str())
        .collect();
    assert_eq!(names, vec!["local-off"], "{response}");
}

#[tokio::test]
async fn tools_list_reports_registered_tools_and_risk() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, _cwd) = setup(provider, "rpc-tools-list");
    let (mut w, mut r) = start(engine).await;
    send(
        &mut w,
        json!({"id": 2, "method": "tools/list", "params": {}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let tools = response["result"]["tools"].as_array().expect("tools array");
    let read_file = tools
        .iter()
        .find(|tool| tool["id"] == "read_file")
        .expect("read_file listed");
    assert_eq!(read_file["risk"], "read");
    let run = tools
        .iter()
        .find(|tool| tool["id"] == "run_command")
        .expect("run_command listed");
    assert_eq!(run["risk"], "execute");
}

#[tokio::test]
async fn skills_list_get_save_toggle_and_delete_rpc() {
    let dir = temp_dir("rpc-skills");
    let skill_file = dir
        .join(".apatracode")
        .join("skills")
        .join("demo")
        .join("SKILL.md");
    std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
    std::fs::write(
        &skill_file,
        "---\nname: demo\ndescription: Demo skill\ntopic: Rust\n---\nUse demo rules.",
    )
    .unwrap();
    let state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({"id": 2, "method": "skills/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let skills = response["result"]["skills"].as_array().expect("skills");
    let demo = skills
        .iter()
        .find(|s| s["name"] == "demo")
        .expect("demo skill");
    assert_eq!(demo["topic"], "Rust", "{response}");
    assert_eq!(demo["source"], "workspace");
    assert_eq!(demo["enabled"], true);
    assert!(
        skills
            .iter()
            .any(|s| s["name"] == "plan" && s["source"] == "bundled")
    );

    send(
        &mut w,
        json!({"id": 3, "method": "skills/get", "params": {"cwd": dir, "name": "demo"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["content"], "Use demo rules.",
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 4, "method": "skills/get", "params": {"cwd": dir, "name": "nope"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["error"]["code"], -32000, "{response}");

    // Disable demo, verify config persisted and list shows disabled.
    send(
        &mut w,
        json!({"id": 5, "method": "skills/set_enabled", "params": {"name": "demo", "enabled": false}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["enabled"], false, "{response}");
    let loaded = apatracode_config::load(&dir).unwrap();
    assert!(loaded.config.skills.disable.contains(&"demo".to_string()));
    send(
        &mut w,
        json!({"id": 6, "method": "skills/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let demo = response["result"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "demo")
        .unwrap();
    assert_eq!(demo["enabled"], false);

    // Save edits the workspace skill in place.
    send(
        &mut w,
        json!({"id": 7, "method": "skills/save", "params": {"cwd": dir, "name": "demo", "content": "---\nname: demo\ndescription: Edited\ntopic: Rust\n---\nNew body"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["saved"], true, "{response}");
    assert!(
        std::fs::read_to_string(&skill_file)
            .unwrap()
            .contains("New body")
    );

    // Delete removes the workspace skill directory.
    send(
        &mut w,
        json!({"id": 8, "method": "skills/delete", "params": {"cwd": dir, "name": "demo"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["deleted"], true, "{response}");
    assert!(!skill_file.exists());

    // Deleting a bundled skill is refused.
    send(
        &mut w,
        json!({"id": 9, "method": "skills/delete", "params": {"cwd": dir, "name": "plan"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("only user and workspace"),
        "{response}"
    );
}

#[tokio::test]
async fn doctor_cost_autocompact_and_init_agents_rpc() {
    let dir = temp_dir("rpc-doctor");
    let mut state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:test".into());
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &dir).await;

    send(
        &mut w,
        json!({"id": 2, "method": "session/set_autocompact", "params": {"session_id": session_id, "tokens": 350000}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["tokens"], 350000, "{response}");

    send(
        &mut w,
        json!({"id": 3, "method": "session/set_autocompact", "params": {"session_id": session_id, "tokens": null}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["result"]["tokens"].is_null(), "{response}");

    send(
        &mut w,
        json!({"id": 4, "method": "session/cost", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["estimated"], true, "{response}");
    assert_eq!(response["result"]["messages"], 0, "{response}");

    send(
        &mut w,
        json!({"id": 5, "method": "doctor/run", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let checks = response["result"]["checks"].as_array().expect("checks");
    let names: Vec<&str> = checks.iter().filter_map(|c| c["name"].as_str()).collect();
    assert!(names.contains(&"config"), "{response}");
    assert!(names.contains(&"default model"), "{response}");
    assert!(names.contains(&"workspace"), "{response}");
    assert!(
        !response.to_string().contains("sk-"),
        "doctor must not leak keys"
    );

    send(
        &mut w,
        json!({"id": 6, "method": "workspace/init_agents", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["created"], true, "{response}");
    assert!(dir.join("AGENTS.md").exists());
    send(
        &mut w,
        json!({"id": 7, "method": "workspace/init_agents", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["created"], false, "{response}");
    assert_eq!(response["result"]["existed"], true, "{response}");
}

#[tokio::test]
async fn provider_models_details_and_key_name_redaction() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            let read = sock.read(&mut chunk).await.unwrap_or(0);
            buf.extend_from_slice(&chunk[..read]);
            let request = String::from_utf8_lossy(&buf);
            let response = if request.starts_with("GET") {
                let body = "{\"data\":[{\"id\":\"m1\",\"context_length\":64000,\"supported_parameters\":[\"reasoning\"],\"pricing\":{\"prompt\":\"0.000001\",\"completion\":\"0.000002\"}}]}";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            } else {
                let body = "{\"error\":\"rejected sk-key-one\"}";
                format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            };
            let _ = sock.write_all(response.as_bytes()).await;
        }
    });
    let dir = temp_dir("rpc-provider-keys");
    let mut state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.providers.insert(
        "local".into(),
        apatracode_config::ProviderConfig {
            name: "Local".into(),
            service: apatracode_config::ProviderService::OpenAiCompatible,
            base_url: format!("http://{addr}"),
            enabled: true,
            headers: std::collections::HashMap::new(),
            proxy: None,
            models: Vec::new(),
        },
    );
    state.credentials.pools.insert(
        "local".into(),
        vec![apatracode_config::NamedKey {
            name: "primary".into(),
            key: "sk-key-one".into(),
            enabled: true,
        }],
    );
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({"id": 2, "method": "provider/models", "params": {"providerId": "local"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["models"][0], "m1", "{response}");
    assert_eq!(
        response["result"]["details"][0]["context_window"], 64000,
        "{response}"
    );
    assert_eq!(
        response["result"]["details"][0]["reasoning"], true,
        "{response}"
    );
    assert_eq!(
        response["result"]["details"][0]["input_price"], 1.0,
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 3, "method": "provider/test", "params": {"providerId": "local", "model": "m1", "keyName": "primary"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ok"], false, "{response}");
    let error = response["result"]["error"].as_str().unwrap_or_default();
    assert!(error.contains("***"), "{error}");
    assert!(!error.contains("sk-key-one"), "{error}");

    send(
        &mut w,
        json!({"id": 4, "method": "provider/test", "params": {"providerId": "local", "model": "m1", "keyName": "missing"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["result"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("unknown key"),
        "{response}"
    );
}

#[tokio::test]
async fn log_rpc_get_export_and_clear() {
    let dir = temp_dir("rpc-log");
    let state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    let log_config = apatracode_config::RequestLogConfig {
        enabled: true,
        include_bodies: false,
        include_headers: false,
        keep_on_device: true,
        paused: false,
        max_entries: 10,
    };
    apatracode_providers::debug_log::append_entry(
        &dir,
        &log_config,
        json!({"provider_id": "openai", "model": "m", "action": "request", "attempt": 1}),
        &["secret".to_string()],
    );

    send(&mut w, json!({"id": 2, "method": "log/get", "params": {}})).await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["entries"][0]["action"], "request",
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 3, "method": "log/export", "params": {}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["result"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("\"action\": \"request\""),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 4, "method": "log/clear", "params": {}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["cleared"], true, "{response}");
    send(&mut w, json!({"id": 5, "method": "log/get", "params": {}})).await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["entries"].as_array().unwrap().len(),
        0,
        "{response}"
    );
}

#[tokio::test]
async fn todo_write_tool_and_session_todos_rpc() {
    let dir = temp_dir("rpc-todos");
    let state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    let registry = registry();
    registry.register(Arc::new(apatracode_tools::TodoWriteTool));
    let store = SessionStore::new(dir.join("sessions"));
    let engine =
        Engine::new(Scripted::new(vec![]), registry, store, "test-model".into()).with_config(state);
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &dir).await;
    send(
        &mut w,
        json!({
            "id": 2,
            "method": "tool/call",
            "params": {
                "session_id": session_id,
                "tool": "todo_write",
                "arguments": {"todos": [{"content": "write tests", "status": "in_progress"}]}
            }
        }),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ok"], true, "{response}");
    send(
        &mut w,
        json!({"id": 3, "method": "session/todos", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["todos"][0]["content"], "write tests",
        "{response}"
    );
}

#[tokio::test]
async fn pin_fork_and_queue_rpc_round_trip() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, cwd) = setup(provider, "rpc-pin-queue");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "session/pin", "params": {"session_id": session_id, "pinned": true}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["pinned"], true, "{response}");

    send(
        &mut w,
        json!({"id": 3, "method": "session/fork", "params": {"session_id": session_id, "up_to": 0}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let fork_id = response["result"]["session_id"]
        .as_str()
        .expect("fork id")
        .to_string();
    assert_ne!(fork_id, session_id, "{response}");

    send(
        &mut w,
        json!({"id": 4, "method": "queue/add", "params": {"session_id": session_id, "content": "follow up"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let item_id = response["result"]["id"]
        .as_str()
        .expect("queue id")
        .to_string();

    send(
        &mut w,
        json!({"id": 5, "method": "queue/list", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["queue"][0]["content"], "follow up",
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 6, "method": "queue/remove", "params": {"session_id": session_id, "id": item_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["removed"], true, "{response}");

    send(
        &mut w,
        json!({"id": 7, "method": "queue/list", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["queue"].as_array().unwrap().len(),
        0,
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 8, "method": "session/list", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let pinned = response["result"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == session_id)
        .unwrap()["pinned"]
        .as_bool();
    assert_eq!(pinned, Some(true), "{response}");
}

#[tokio::test]
async fn mcp_import_and_approve_rpc() {
    let dir = temp_dir("rpc-mcp-import");
    let state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({
            "id": 2,
            "method": "mcp/import",
            "params": {"text": "{\"mcpServers\":{\"imported\":{\"command\":\"never-run\",\"disabled\":true}}}"}
        }),
    )
    .await;
    let response = read_value(&mut r).await;
    let servers = response["result"]["servers"].as_array().expect("servers");
    let imported = servers
        .iter()
        .find(|s| s["name"] == "imported")
        .expect("imported");
    assert_eq!(imported["source"], "ui", "{response}");
    assert_eq!(imported["connected"], false, "{response}");
    let loaded = apatracode_config::load(&dir).unwrap();
    assert!(loaded.config.mcp.servers.contains_key("imported"));

    send(
        &mut w,
        json!({"id": 3, "method": "mcp/approve", "params": {"name": "imported"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["error"].is_null(), "{response}");
    assert_eq!(response["result"]["server"]["source"], "ui", "{response}");

    send(
        &mut w,
        json!({"id": 4, "method": "mcp/approve", "params": {"name": "missing"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["error"].is_object(), "{response}");
}

#[tokio::test]
async fn automation_and_goal_rpc_round_trip() {
    let dir = temp_dir("rpc-auto-goal");
    let state = apatracode_core::ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    let provider = Scripted::new(vec![text_reply("auto reply")]);
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(provider, registry(), store, "test-model".into()).with_config(state);
    let (mut w, mut r) = start(engine).await;
    let workspace = temp_dir("rpc-auto-cwd");
    let cwd_text = workspace.display().to_string();

    send(
        &mut w,
        json!({
            "id": 2,
            "method": "automation/add",
            "params": {
                "prompt": "do it",
                "schedule": {"kind": "once", "at_minute": 100},
                "workspace": cwd_text
            }
        }),
    )
    .await;
    let response = read_value(&mut r).await;
    let automation_id = response["result"]["automation"]["id"]
        .as_str()
        .expect("automation id")
        .to_string();
    assert_eq!(
        response["result"]["automation"]["prompt"], "do it",
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 3, "method": "automation/list", "params": {}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["automations"].as_array().unwrap().len(),
        1,
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 4, "method": "automation/run_due", "params": {"now_minute": 100}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ran"][0], automation_id, "{response}");
    send(
        &mut w,
        json!({"id": 5, "method": "automation/run_due", "params": {"now_minute": 100}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["ran"].as_array().unwrap().len(),
        0,
        "{response}"
    );
    send(
        &mut w,
        json!({"id": 6, "method": "automation/list", "params": {}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["automations"][0]["lastRunMinute"], 100,
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 7, "method": "automation/set_enabled", "params": {"id": automation_id, "enabled": false}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["automation"]["enabled"], false,
        "{response}"
    );
    send(
        &mut w,
        json!({"id": 8, "method": "automation/remove", "params": {"id": automation_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["removed"], true, "{response}");

    let session_id = new_session(&mut w, &mut r, &workspace).await;
    send(
        &mut w,
        json!({
            "id": 9,
            "method": "session/set_goal",
            "params": {"session_id": session_id, "goal": "ship it", "check_command": "true", "max_turns": 3}
        }),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["goal"]["goal"], "ship it", "{response}");
    assert_eq!(response["result"]["goal"]["max_turns"], 3, "{response}");
    send(
        &mut w,
        json!({"id": 10, "method": "session/set_goal", "params": {"session_id": session_id, "goal": null}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["result"]["goal"].is_null(), "{response}");
}

#[tokio::test]
async fn memory_rpcs_list_save_replace_and_remove() {
    let (engine, _store, _dir) = setup(Scripted::new(vec![]), "rpc-memory");
    let (mut w, mut r) = start(engine).await;
    let cwd = temp_dir("rpc-memory-cwd");
    let cwd_text = cwd.to_string_lossy().to_string();

    send(
        &mut w,
        json!({"id": 1, "method": "memory/save", "params": {
            "cwd": cwd, "content": "Prefer cargo test --locked", "folder": "core"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["entry"]["folder"], "core", "{response}");
    assert_eq!(
        response["result"]["entry"]["content"],
        "Prefer cargo test --locked"
    );

    send(
        &mut w,
        json!({"id": 2, "method": "memory/save", "params": {
            "cwd": cwd, "content": "Always strip ANSI codes", "folder": "build",
            "keywords": ["ansi", "logs"], "trigger_only": true
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["entry"]["folder"], "build", "{response}");
    assert_eq!(response["result"]["entry"]["trigger_only"], true);
    assert_eq!(response["result"]["entry"]["keywords"][0], "ansi");

    send(
        &mut w,
        json!({"id": 3, "method": "memory/list", "params": {"cwd": cwd, "folder": "build"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let entries = response["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{response}");
    assert_eq!(entries[0]["content"], "Always strip ANSI codes");

    send(
        &mut w,
        json!({"id": 4, "method": "memory/save", "params": {
            "cwd": cwd, "content": "Strip ANSI codes before diffing", "folder": "build",
            "keywords": ["ansi"],
            "replace": {"folder": "build", "content": "Always strip ANSI codes"}
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["entry"]["content"], "Strip ANSI codes before diffing",
        "{response}"
    );
    assert!(response["result"]["entry"].get("trigger_only") == Some(&json!(false)));

    send(
        &mut w,
        json!({"id": 5, "method": "memory/list", "params": {"cwd": cwd, "folder": "build"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let entries = response["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{response}");
    assert_eq!(entries[0]["content"], "Strip ANSI codes before diffing");
    assert_eq!(entries[0]["keywords"], json!(["ansi"]));

    send(
        &mut w,
        json!({"id": 6, "method": "memory/save", "params": {
            "cwd": cwd, "content": "x", "folder": "build",
            "replace": {"folder": "build", "content": "not there"}
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("not found"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 7, "method": "memory/remove", "params": {
            "cwd": cwd, "folder": "build", "content": "Strip ANSI codes before diffing"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["removed"], true, "{response}");

    send(
        &mut w,
        json!({"id": 8, "method": "memory/list", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let entries = response["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{response}");
    assert_eq!(entries[0]["folder"], "core");

    // Disabled memory refuses saves.
    let dir = temp_dir("rpc-memory-disabled");
    let mut state = ConfigState::default();
    state.config.memory.enabled = false;
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        SessionStore::new(dir.join("sessions")),
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    send(
        &mut w,
        json!({"id": 9, "method": "memory/save", "params": {"cwd": cwd_text, "content": "nope"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("memory is disabled"),
        "{response}"
    );
}

#[tokio::test]
async fn queue_and_agent_rpcs_round_trip() {
    use apatracode_config::{AgentConfig, ToolFilter};

    let dir = temp_dir("rpc-queue-agent");
    let mut state = ConfigState::default();
    state.config.agents.insert(
        "reviewer".into(),
        AgentConfig {
            description: "Reviewer".into(),
            instructions: "Review only".into(),
            tools: ToolFilter::default(),
            model: None,
            read_only: true,
        },
    );
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        SessionStore::new(dir.join("sessions")),
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let cwd = temp_dir("rpc-queue-agent-cwd");
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 2, "method": "queue/add", "params": {"session_id": session_id, "content": "first"}}),
    )
    .await;
    let first = read_value(&mut r).await["result"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    send(
        &mut w,
        json!({"id": 3, "method": "queue/add", "params": {"session_id": session_id, "content": "second"}}),
    )
    .await;
    let second = read_value(&mut r).await["result"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    send(
        &mut w,
        json!({"id": 4, "method": "queue/update", "params": {
            "session_id": session_id, "id": first, "content": "first edited"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["content"], "first edited", "{response}");

    send(
        &mut w,
        json!({"id": 5, "method": "queue/reorder", "params": {
            "session_id": session_id, "ids": [second, first]
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    let order: Vec<&str> = response["result"]["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, vec![second.as_str(), first.as_str()]);

    send(
        &mut w,
        json!({"id": 6, "method": "queue/reorder", "params": {"session_id": session_id, "ids": [first]}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(!response["error"].is_null(), "{response}");

    send(
        &mut w,
        json!({"id": 7, "method": "queue/send_now", "params": {"session_id": session_id, "id": second}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["content"], "second", "{response}");
    assert_eq!(response["result"]["id"], second.as_str());

    send(
        &mut w,
        json!({"id": 8, "method": "queue/list", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let items = response["result"]["queue"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{response}");
    assert_eq!(items[0]["content"], "first edited");

    send(
        &mut w,
        json!({"id": 9, "method": "session/set_agent", "params": {"session_id": session_id, "agent": "reviewer"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["agent"], "reviewer", "{response}");

    send(
        &mut w,
        json!({"id": 10, "method": "session/set_agent", "params": {"session_id": session_id, "agent": "missing"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("unknown agent"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 11, "method": "session/resume", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["agent"], "reviewer", "{response}");

    send(
        &mut w,
        json!({"id": 12, "method": "session/list", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["sessions"][0]["agent"], "reviewer");

    send(
        &mut w,
        json!({"id": 13, "method": "session/set_agent", "params": {"session_id": session_id, "agent": null}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["result"]["agent"].is_null(), "{response}");
}

#[test]
fn doctor_module_checks_storage_compactor_endpoints_and_redacts_report() {
    let dir = temp_dir("doctor-module");
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:test".into());
    state
        .credentials
        .keys
        .insert("openai".into(), "sk-doctor-secret".into());
    state.config.providers.get_mut("openai").unwrap().base_url = "ftp://bad".into();
    let cwd = temp_dir("doctor-workspace");
    let checks =
        apatracode_core::doctor::run(&state, 3, &[("docs".into(), false)], Some(&cwd), false);
    let names: Vec<&str> = checks.iter().map(|check| check.name.as_str()).collect();
    for expected in [
        "config",
        "credentials",
        "default model",
        "providers",
        "provider endpoints",
        "tools",
        "MCP",
        "workspace",
        "storage",
        "compactor",
    ] {
        assert!(names.contains(&expected), "{names:?}");
    }
    assert!(
        !checks
            .iter()
            .find(|check| check.name == "provider endpoints")
            .unwrap()
            .ok
    );
    assert!(
        checks
            .iter()
            .find(|check| check.name == "storage")
            .unwrap()
            .ok
    );
    assert!(
        checks
            .iter()
            .find(|check| check.name == "compactor")
            .unwrap()
            .ok
    );
    assert!(!checks.iter().find(|check| check.name == "MCP").unwrap().ok);
    let report = apatracode_core::doctor::report(&checks, &state.secrets());
    assert!(!report.contains("sk-doctor-secret"));
    assert!(
        !report.contains(&dir.to_string_lossy().to_string()),
        "{report}"
    );
    let secret_check = apatracode_core::doctor::DoctorCheck {
        name: "leak".into(),
        ok: true,
        detail: "value sk-doctor-secret here".into(),
    };
    let redacted = apatracode_core::doctor::report(&[secret_check], &state.secrets());
    assert!(redacted.contains("***"), "{redacted}");
    assert!(!redacted.contains("sk-doctor-secret"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let credentials = dir.join("credentials.json");
        std::fs::write(&credentials, "{}").unwrap();
        std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o644)).unwrap();
        let checks = apatracode_core::doctor::run(&state, 3, &[], Some(&cwd), false);
        assert!(
            !checks
                .iter()
                .find(|check| check.name == "credentials")
                .unwrap()
                .ok
        );
        std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let with_paths = apatracode_core::doctor::run(&state, 3, &[], Some(&cwd), true);
    assert!(
        with_paths
            .iter()
            .find(|check| check.name == "config")
            .unwrap()
            .detail
            .contains(&dir.to_string_lossy().to_string())
    );
    let mut bad = state.clone();
    bad.config.compaction.trigger_percent = 0;
    let checks = apatracode_core::doctor::run(&bad, 1, &[], Some(&cwd), false);
    assert!(
        !checks
            .iter()
            .find(|check| check.name == "compactor")
            .unwrap()
            .ok
    );
}

#[tokio::test]
async fn session_rename_archive_and_search_round_trip() {
    let (engine, _store, _dir) = setup(
        Scripted::new(vec![text_reply("alpha beta gamma"), text_reply("ok")]),
        "rpc-session-mgmt",
    );
    let cwd = temp_dir("rpc-session-mgmt-cwd");
    let mut engine = engine;
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "find the widget").await;
    let (mut w, mut r) = start(engine).await;

    send(
        &mut w,
        json!({"id": 2, "method": "session/list", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let session = &response["result"]["sessions"][0];
    assert_eq!(session["session_id"], session_id.as_str());
    assert!(session["title"].is_null(), "{response}");
    assert_eq!(session["archived"], false);

    send(
        &mut w,
        json!({"id": 3, "method": "session/rename", "params": {"session_id": session_id, "title": "  My task  "}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["title"], "My task", "{response}");

    send(
        &mut w,
        json!({"id": 4, "method": "session/search", "params": {"cwd": cwd, "query": "gamma"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(
        response["result"]["sessions"][0]["session_id"],
        session_id.as_str(),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 5, "method": "session/search", "params": {"cwd": cwd, "query": "My task"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["sessions"].as_array().unwrap().len(), 1);

    send(
        &mut w,
        json!({"id": 6, "method": "session/search", "params": {"cwd": cwd, "query": "missing"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["result"]["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let long_title = "x".repeat(121);
    send(
        &mut w,
        json!({"id": 7, "method": "session/rename", "params": {"session_id": session_id, "title": long_title}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("120"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 8, "method": "session/archive", "params": {"session_id": session_id, "archived": true}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["archived"], true, "{response}");

    send(
        &mut w,
        json!({"id": 9, "method": "session/list", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["result"]["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    send(
        &mut w,
        json!({"id": 10, "method": "session/list", "params": {"cwd": cwd, "include_archived": true}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let session = &response["result"]["sessions"][0];
    assert_eq!(session["archived"], true);
    assert_eq!(session["title"], "My task");

    send(
        &mut w,
        json!({"id": 11, "method": "session/search", "params": {"cwd": cwd, "query": "gamma"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["result"]["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    send(
        &mut w,
        json!({"id": 12, "method": "session/latest", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["result"]["session"].is_null(), "{response}");

    send(
        &mut w,
        json!({"id": 13, "method": "session/archive", "params": {"session_id": session_id, "archived": false}}),
    )
    .await;
    let _ = read_value(&mut r).await;
    send(
        &mut w,
        json!({"id": 14, "method": "session/rename", "params": {"session_id": session_id, "title": null}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["result"]["title"].is_null(), "{response}");
    send(
        &mut w,
        json!({"id": 15, "method": "session/resume", "params": {"session_id": session_id}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["result"]["title"].is_null(), "{response}");
    assert_eq!(response["result"]["archived"], false);
}

#[tokio::test]
async fn subagent_cancel_rpc_reports_unknown_and_validates_params() {
    let (engine, _store, _dir) = setup(Scripted::new(vec![]), "rpc-subagent-cancel");
    let (mut w, mut r) = start(engine).await;
    send(
        &mut w,
        json!({"id": 2, "method": "subagent/cancel", "params": {"call_id": "c1", "index": 0}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["cancelled"], false, "{response}");
    send(
        &mut w,
        json!({"id": 3, "method": "subagent/cancel", "params": {"call_id": "c1"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("missing"),
        "{response}"
    );
}

#[tokio::test]
async fn file_editor_rpcs_read_write_and_refuse_stale_saves() {
    let (engine, _store, _dir) = setup(Scripted::new(vec![]), "rpc-editor");
    let (mut w, mut r) = start(engine).await;
    let cwd = temp_dir("rpc-editor-cwd");
    std::fs::write(cwd.join("a.txt"), "hello\n").unwrap();

    send(
        &mut w,
        json!({"id": 2, "method": "file/read", "params": {"cwd": cwd, "path": "a.txt"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["exists"], true, "{response}");
    assert_eq!(response["result"]["content"], "hello\n");
    let first_sha = response["result"]["sha256"].as_str().unwrap().to_string();
    assert_eq!(first_sha.len(), 64);

    send(
        &mut w,
        json!({"id": 3, "method": "file/write", "params": {
            "cwd": cwd, "path": "a.txt", "content": "changed\n", "base_sha256": first_sha
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ok"], true, "{response}");
    let second_sha = response["result"]["sha256"].as_str().unwrap().to_string();
    assert_ne!(second_sha, first_sha);
    assert_eq!(
        std::fs::read_to_string(cwd.join("a.txt")).unwrap(),
        "changed\n"
    );

    send(
        &mut w,
        json!({"id": 4, "method": "file/write", "params": {
            "cwd": cwd, "path": "a.txt", "content": "stale\n", "base_sha256": first_sha
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("stale save"),
        "{response}"
    );
    assert_eq!(
        std::fs::read_to_string(cwd.join("a.txt")).unwrap(),
        "changed\n"
    );

    send(
        &mut w,
        json!({"id": 5, "method": "file/read", "params": {"cwd": cwd, "path": "new.txt"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["exists"], false, "{response}");
    assert!(response["result"]["sha256"].is_null());

    send(
        &mut w,
        json!({"id": 6, "method": "file/write", "params": {
            "cwd": cwd, "path": "new.txt", "content": "brand new\n"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ok"], true, "{response}");

    send(
        &mut w,
        json!({"id": 7, "method": "file/write", "params": {
            "cwd": cwd, "path": "new.txt", "content": "overwrite\n"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("already exists"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 8, "method": "file/read", "params": {"cwd": cwd, "path": "../escape.txt"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(!response["error"].is_null(), "{response}");

    std::fs::write(cwd.join("b.bin"), [0xffu8, 0xfe, 0x00]).unwrap();
    send(
        &mut w,
        json!({"id": 9, "method": "file/read", "params": {"cwd": cwd, "path": "b.bin"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("UTF-8"),
        "{response}"
    );
}

#[tokio::test]
async fn backup_rpcs_export_preview_restore_and_settings() {
    let dir = temp_dir("rpc-backup");
    std::fs::write(
        dir.join("config.jsonc"),
        "{ \"defaultModel\": \"openai:m\" }",
    )
    .unwrap();
    std::fs::write(dir.join("credentials.json"), "{\"keys\":{\"x\":\"sk-b\"}}").unwrap();
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let cwd = temp_dir("rpc-backup-cwd");
    std::fs::create_dir_all(cwd.join(".apatracode")).unwrap();
    std::fs::write(cwd.join(".apatracode/memory.md"), "- remember\n").unwrap();
    let session_id = new_session(&mut w, &mut r, &cwd).await;
    assert!(!session_id.is_empty());

    send(
        &mut w,
        json!({"id": 2, "method": "backup/export", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["sessions"], 1, "{response}");
    assert_eq!(response["result"]["memories"], 1);
    let archive = response["result"]["archive"].as_str().unwrap().to_string();
    assert!(!archive.contains("sk-b"));

    send(
        &mut w,
        json!({"id": 3, "method": "backup/preview", "params": {"archive": archive}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["sessions"], 1, "{response}");
    assert_eq!(response["result"]["memories"], 1);
    assert_eq!(response["result"]["memory_files"][0], "memory.md");

    send(
        &mut w,
        json!({"id": 4, "method": "backup/restore", "params": {"archive": archive, "cwd": cwd, "mode": "skip"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["skipped"], 2, "{response}");
    assert_eq!(response["result"]["added"], 0);

    send(
        &mut w,
        json!({"id": 5, "method": "backup/restore", "params": {"archive": archive, "cwd": cwd, "mode": "bogus"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(!response["error"].is_null(), "{response}");

    send(
        &mut w,
        json!({"id": 6, "method": "backup/preview", "params": {"archive": "not json"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("valid chat backup"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 7, "method": "backup/export_settings", "params": {"password": "abc"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("at least 6"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 8, "method": "backup/export_settings", "params": {"password": "secret1", "include_secrets": false}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let settings_archive = response["result"]["archive"].as_str().unwrap().to_string();
    assert!(!settings_archive.contains("sk-b"));
    assert!(!settings_archive.contains("defaultModel"));

    send(
        &mut w,
        json!({"id": 9, "method": "backup/restore_settings", "params": {
            "archive": settings_archive, "password": "wrongpw", "mode": "skip"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("wrong password"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 10, "method": "backup/restore_settings", "params": {
            "archive": settings_archive, "password": "secret1", "mode": "skip"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["skipped"], 1, "{response}");
    assert_eq!(response["result"]["reloaded"], true, "{response}");
}

#[tokio::test]
async fn plugin_rpcs_list_install_update_toggle_and_uninstall() {
    let dir = temp_dir("rpc-plugins");
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let source = temp_dir("rpc-plugins-src");
    std::fs::create_dir_all(source.join("skills")).unwrap();
    std::fs::write(
        source.join("plugin.json"),
        r#"{"name":"demo","version":"1","description":"first","skills":"skills"}"#,
    )
    .unwrap();
    let source_text = source.to_string_lossy().to_string();

    send(
        &mut w,
        json!({"id": 2, "method": "plugins/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["result"]["plugins"].as_array().unwrap().is_empty(),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 3, "method": "plugins/install", "params": {"source": source_text}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["name"], "demo", "{response}");
    assert!(dir.join("plugins/demo/plugin.json").exists());

    send(
        &mut w,
        json!({"id": 4, "method": "plugins/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let plugin = &response["result"]["plugins"][0];
    assert_eq!(plugin["name"], "demo", "{response}");
    assert_eq!(plugin["scope"], "global");
    assert_eq!(plugin["enabled"], true);
    assert_eq!(plugin["skills"], true);
    assert!(
        plugin["source"]
            .as_str()
            .unwrap_or_default()
            .contains("rpc-plugins-src")
    );

    std::fs::write(
        source.join("plugin.json"),
        r#"{"name":"demo","version":"2","description":"second","skills":"skills"}"#,
    )
    .unwrap();
    send(
        &mut w,
        json!({"id": 5, "method": "plugins/update", "params": {"name": "demo"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["version"], "2", "{response}");

    send(
        &mut w,
        json!({"id": 6, "method": "plugins/set_enabled", "params": {"name": "demo", "enabled": false}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["plugin"]["enabled"], false, "{response}");

    send(
        &mut w,
        json!({"id": 7, "method": "plugins/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["plugins"][0]["enabled"], false);

    send(
        &mut w,
        json!({"id": 8, "method": "plugins/uninstall", "params": {"name": "demo"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["removed"], true, "{response}");
    assert!(!dir.join("plugins/demo").exists());

    send(
        &mut w,
        json!({"id": 9, "method": "plugins/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(response["result"]["plugins"].as_array().unwrap().is_empty());

    send(
        &mut w,
        json!({"id": 10, "method": "plugins/install", "params": {"source": "missing-dir-xyz"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(!response["error"].is_null(), "{response}");
}

fn plugin_tar(name: &str, version: &str) -> Vec<u8> {
    let manifest = format!("{{\"name\":\"{name}\",\"version\":\"{version}\"}}");
    let mut out = vec![0u8; 512];
    out[..11].copy_from_slice(b"plugin.json");
    let size = format!("{:011o}", manifest.len());
    out[124..135].copy_from_slice(size.as_bytes());
    out[156] = b'0';
    out.extend_from_slice(manifest.as_bytes());
    let pad = (512 - (manifest.len() % 512)) % 512;
    out.extend(vec![0u8; pad]);
    out.extend(vec![0u8; 1024]);
    out
}

#[tokio::test]
async fn plugin_install_rpc_accepts_archives_and_urls() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = temp_dir("rpc-plugin-archive");
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;

    let files = temp_dir("rpc-plugin-archive-files");
    let tar_path = files.join("arch.tar");
    std::fs::write(&tar_path, plugin_tar("arch", "1")).unwrap();
    send(
        &mut w,
        json!({"id": 2, "method": "plugins/install", "params": {"source": tar_path}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["name"], "arch", "{response}");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tar_bytes = plugin_tar("remote", "2");
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                tar_bytes.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&tar_bytes).await;
            let _ = sock.flush().await;
        }
    });
    send(
        &mut w,
        json!({"id": 3, "method": "plugins/install", "params": {"url": format!("http://{addr}/plugin.tar")}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["name"], "remote", "{response}");
    assert!(dir.join("plugins/remote/plugin.json").exists());

    send(
        &mut w,
        json!({"id": 4, "method": "plugins/install", "params": {"url": "ftp://example.test/x.zip"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("http"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 5, "method": "plugins/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let names: Vec<&str> = response["result"]["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["name"].as_str())
        .collect();
    assert!(names.contains(&"arch"), "{response}");
    assert!(names.contains(&"remote"), "{response}");
}

#[tokio::test]
async fn plugin_commands_rpc_returns_workspace_commands() {
    let dir = temp_dir("rpc-plugin-commands");
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let workspace = temp_dir("rpc-plugin-commands-ws");
    let plugin = workspace.join(".apatracode/plugins/kit");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.json"),
        r#"{
            "name": "kit",
            "agents": {"plugin_reviewer": {"description": "Plugin reviewer", "instructions": "Careful"}},
            "commands": [{"name": "review", "description": "Review code", "prompt": "Review $ARGUMENTS"}]
        }"#,
    )
    .unwrap();
    send(
        &mut w,
        json!({"id": 2, "method": "plugins/commands", "params": {"cwd": workspace}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let command = &response["result"]["commands"][0];
    assert_eq!(command["name"], "review", "{response}");
    assert_eq!(command["prompt"], "Review $ARGUMENTS");
    assert_eq!(command["plugin"], "kit");
    assert_eq!(command["scope"], "workspace");

    send(
        &mut w,
        json!({"id": 3, "method": "plugins/list", "params": {"cwd": workspace}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let listed = &response["result"]["plugins"][0];
    assert_eq!(listed["agents"][0], "plugin_reviewer", "{response}");
    assert_eq!(listed["commands"][0], "review");
}

#[tokio::test]
async fn plugin_npm_install_rpc_installs_package_folders() {
    let dir = temp_dir("rpc-npm-plugin");
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let package = temp_dir("rpc-npm-package");
    std::fs::write(
        package.join("plugin.json"),
        r#"{"name":"npmrpc","version":"0.2.0"}"#,
    )
    .unwrap();
    send(
        &mut w,
        json!({"id": 2, "method": "plugins/npm_install", "params": {"package": package}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["name"], "npmrpc", "{response}");
    assert!(dir.join("plugins/npmrpc/plugin.json").exists());

    send(
        &mut w,
        json!({"id": 3, "method": "plugins/npm_install", "params": {"package": ""}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(!response["error"].is_null(), "{response}");

    send(
        &mut w,
        json!({"id": 4, "method": "plugins/npm_install", "params": {"package": "./missing-package-xyz"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("not found"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 5, "method": "plugins/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["plugins"][0]["name"], "npmrpc");
}

#[tokio::test]
async fn plugin_run_command_rpc_runs_enabled_shell_commands() {
    use apatracode_config::PermissionPreset;

    let dir = temp_dir("rpc-plugin-run");
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.permission = PermissionPreset::Blaze;
    state.config.plugins.hooks_enabled = true;
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let workspace = temp_dir("rpc-plugin-run-ws");
    let plugin = workspace.join(".apatracode/plugins/runner");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.json"),
        r#"{"name":"runner","commands":[
            {"name":"echo","shell":"echo $ARGUMENTS"},
            {"name":"say","prompt":"Say $ARGUMENTS"}
        ]}"#,
    )
    .unwrap();

    send(
        &mut w,
        json!({"id": 2, "method": "plugins/commands", "params": {"cwd": workspace}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let commands = response["result"]["commands"].as_array().unwrap();
    let echo = commands.iter().find(|item| item["name"] == "echo").unwrap();
    assert_eq!(echo["shell"], "echo $ARGUMENTS", "{response}");

    send(
        &mut w,
        json!({"id": 3, "method": "plugins/run_command", "params": {
            "name": "echo", "cwd": workspace, "arguments": "hello-rpc"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["ok"], true, "{response}");
    assert!(
        response["result"]["output"]
            .as_str()
            .unwrap_or_default()
            .contains("hello-rpc"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 4, "method": "plugins/run_command", "params": {
            "name": "say", "cwd": workspace, "arguments": "x"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("not an executable"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 5, "method": "plugins/run_command", "params": {
            "name": "missing", "cwd": workspace
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(!response["error"].is_null(), "{response}");
}

#[tokio::test]
async fn plugin_npm_install_rpc_fetches_from_a_registry_with_integrity() {
    use base64::Engine as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tar = plugin_tar("npmpkg", "1.0.0");
    let sha512 = ring::digest::digest(&ring::digest::SHA512, &tar);
    let integrity = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha512.as_ref())
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tar_for_server = tar.clone();
    tokio::spawn(async move {
        for _ in 0..6 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let read = sock.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..read]).to_string();
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("")
                .to_string();
            let (content_type, body) = if path.ends_with(".tgz") {
                ("application/octet-stream", tar_for_server.clone())
            } else {
                let metadata = json!({
                    "dist-tags": {"latest": "1.0.0"},
                    "versions": {"1.0.0": {"dist": {
                        "tarball": format!("http://{addr}/pkg.tgz"),
                        "integrity": integrity
                    }}}
                });
                ("application/json", metadata.to_string().into_bytes())
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
            let _ = sock.flush().await;
        }
    });
    let dir = temp_dir("rpc-npm-registry");
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    send(
        &mut w,
        json!({"id": 2, "method": "plugins/npm_install", "params": {
            "package": "mockpkg@1.0.0", "registry": format!("http://{addr}")
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["name"], "npmpkg", "{response}");
    assert!(dir.join("plugins/npmpkg/plugin.json").exists());
    send(
        &mut w,
        json!({"id": 3, "method": "plugins/list", "params": {"cwd": dir}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["plugins"][0]["name"], "npmpkg");
}

#[tokio::test]
async fn file_rewind_rpc_restores_the_previous_version() {
    let dir = temp_dir("rpc-rewind");
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    let cwd = temp_dir("rpc-rewind-cwd");
    std::fs::write(cwd.join("a.txt"), "new content\n").unwrap();
    let history = apatracode_tools::file_history::history_root(&dir);
    apatracode_tools::file_history::record(
        &history,
        "a.txt",
        Some(b"old content\n"),
        Some(b"new content\n"),
    )
    .unwrap();

    send(
        &mut w,
        json!({"id": 2, "method": "file/rewind", "params": {"cwd": cwd, "path": "a.txt"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["path"], "a.txt", "{response}");
    assert_eq!(
        std::fs::read_to_string(cwd.join("a.txt")).unwrap(),
        "old content\n"
    );

    send(
        &mut w,
        json!({"id": 3, "method": "file/rewind", "params": {"cwd": cwd, "path": "missing.txt"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no recorded history"),
        "{response}"
    );

    send(
        &mut w,
        json!({"id": 4, "method": "file/rewind", "params": {"cwd": cwd}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(!response["error"].is_null(), "{response}");
}

#[tokio::test]
async fn backup_preview_settings_rpc_lists_files_and_rejects_wrong_password() {
    let dir = temp_dir("rpc-preview-settings");
    std::fs::write(dir.join("config.jsonc"), "{ }").unwrap();
    let store = SessionStore::new(dir.join("sessions"));
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:m".into());
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store,
        "test-model".into(),
    )
    .with_config(state);
    let (mut w, mut r) = start(engine).await;
    send(
        &mut w,
        json!({"id": 2, "method": "backup/export_settings", "params": {"password": "secret1"}}),
    )
    .await;
    let response = read_value(&mut r).await;
    let archive = response["result"]["archive"].as_str().unwrap().to_string();
    send(
        &mut w,
        json!({"id": 3, "method": "backup/preview_settings", "params": {
            "archive": archive, "password": "secret1"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["result"]["files"][0], "config.jsonc", "{response}");
    send(
        &mut w,
        json!({"id": 4, "method": "backup/preview_settings", "params": {
            "archive": archive, "password": "wrongpw"
        }}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("wrong password"),
        "{response}"
    );
}

#[tokio::test]
async fn service_status_reports_version_uptime_model_and_sessions() {
    let provider = Scripted::new(vec![]);
    let (engine, _store, cwd) = setup(provider, "rpc-service-status");
    let (mut w, mut r) = start(engine).await;
    let session_id = new_session(&mut w, &mut r, &cwd).await;

    send(
        &mut w,
        json!({"id": 9, "method": "service/status", "params": {}}),
    )
    .await;
    let response = read_value(&mut r).await;
    assert_eq!(response["id"], 9);
    let result = &response["result"];
    assert_eq!(result["version"], env!("CARGO_PKG_VERSION"));
    assert!(result["uptime_ms"].is_u64(), "{result}");
    assert_eq!(result["pid"], std::process::id());
    assert_eq!(result["model"], "test-model");
    assert_eq!(result["sessions"], 1);
    assert!(result.get("session_id").is_none() && !session_id.is_empty());
}
