use std::sync::{Arc, Mutex};
use std::time::Duration;

use apatracode_core::{Engine, MAX_STEPS};
use apatracode_protocol::{TurnEnd, TurnEvent};
use apatracode_providers::{Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream};
use futures_util::stream::{self, StreamExt};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::engine_helpers::*;

struct HangingProvider {
    calls: Mutex<usize>,
    started: Arc<Notify>,
}

impl Provider for HangingProvider {
    fn stream(&self, _request: ProviderRequest) -> ProviderStream {
        *self.calls.lock().unwrap() += 1;
        let started = self.started.clone();
        let first = stream::once(async move {
            started.notify_one();
            Ok(ProviderEvent::TextDelta("part".into()))
        });
        let rest = stream::pending::<Result<ProviderEvent, ProviderError>>();
        Box::pin(first.chain(rest))
    }
}

#[tokio::test]
async fn text_reply_streams_and_persists_messages() {
    let provider = Scripted::new(vec![text_reply("hi")]);
    let (mut engine, store) = make_engine(provider, "text");
    let cwd = cwd_with_file("text-cwd", "a.txt", "file text");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "hello").await;
    assert_eq!(
        events,
        vec![
            TurnEvent::TextDelta { text: "hi".into() },
            TurnEvent::TurnFinished { reason: TurnEnd::Completed },
        ]
    );

    let loaded = store.load(&session_id).unwrap();
    assert_eq!(loaded.messages.len(), 2);
    assert_eq!(loaded.messages[0].role, apatracode_providers::Role::User);
    assert_eq!(loaded.messages[0].content, "hello");
    assert_eq!(loaded.messages[1].role, apatracode_providers::Role::Assistant);
    assert_eq!(loaded.messages[1].content, "hi");
}

#[tokio::test]
async fn tool_call_runs_read_file_and_feeds_the_result_back() {
    let provider = Scripted::new(vec![
        tool_reply("c1", "read_file", serde_json::json!({"path": "a.txt"})),
        text_reply("done"),
    ]);
    let (mut engine, store) = make_engine(provider.clone(), "tool");
    let cwd = cwd_with_file("tool-cwd", "a.txt", "file text");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "read it").await;
    assert!(events.iter().any(|e| matches!(e,
        TurnEvent::ToolCall { call_id, tool, .. } if call_id == "c1" && tool == "read_file")));
    assert!(events.iter().any(|e| matches!(e,
        TurnEvent::ToolResult { call_id, ok: true, content } if call_id == "c1" && content.contains("file text"))));
    assert_eq!(events.last(), Some(&TurnEvent::TurnFinished { reason: TurnEnd::Completed }));

    let calls = provider.calls();
    assert_eq!(calls.len(), 2);
    let second = &calls[1].messages;
    assert_eq!(second.len(), 3);
    assert_eq!(second[1].tool_calls.len(), 1);
    assert_eq!(second[2].role, apatracode_providers::Role::Tool);
    assert_eq!(second[2].tool_call_id.as_deref(), Some("c1"));

    let loaded = store.load(&session_id).unwrap();
    assert_eq!(loaded.messages.len(), 4);
}

#[tokio::test]
async fn unknown_tool_reports_failure_and_continues() {
    let provider = Scripted::new(vec![
        tool_reply("c1", "nope", serde_json::json!({})),
        text_reply("recovered"),
    ]);
    let (mut engine, _store) = make_engine(provider, "unknown");
    let cwd = cwd_with_file("unknown-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "use nope").await;
    assert!(events.iter().any(|e| matches!(e,
        TurnEvent::ToolResult { ok: false, .. })));
    assert_eq!(events.last(), Some(&TurnEvent::TurnFinished { reason: TurnEnd::Completed }));
}

#[tokio::test]
async fn step_cap_stops_an_endless_tool_loop() {
    let replies: Vec<_> = (0..MAX_STEPS + 1)
        .map(|_| tool_reply("c1", "read_file", serde_json::json!({"path": "a.txt"})))
        .collect();
    let provider = Scripted::new(replies);
    let (mut engine, _store) = make_engine(provider.clone(), "cap");
    let cwd = cwd_with_file("cap-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "loop").await;
    assert_eq!(events.last(), Some(&TurnEvent::TurnFinished { reason: TurnEnd::Error }));
    assert_eq!(provider.calls().len(), MAX_STEPS);
}

#[tokio::test]
async fn provider_error_ends_the_turn_and_the_session_still_loads() {
    let provider = Scripted::new(vec![vec![Err(ProviderError::Http("boom".into()))]]);
    let (mut engine, store) = make_engine(provider, "provider-error");
    let cwd = cwd_with_file("provider-error-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "hello").await;
    assert_eq!(events.last(), Some(&TurnEvent::TurnFinished { reason: TurnEnd::Error }));
    let loaded = store.load(&session_id).unwrap();
    assert_eq!(loaded.messages.len(), 1);
    assert_eq!(loaded.messages[0].content, "hello");
}

#[tokio::test]
async fn cancel_stops_a_running_turn_and_keeps_partial_text() {
    let provider = Arc::new(HangingProvider {
        calls: Mutex::new(0),
        started: Arc::new(Notify::new()),
    });
    let store = apatracode_core::SessionStore::new(temp_dir("cancel").join("sessions"));
    let mut engine = Engine::new(provider.clone(), registry(), store.clone(), "m".into());
    let cwd = cwd_with_file("cancel-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let token = CancellationToken::new();
    let token_clone = token.clone();
    let started = provider.started.clone();
    tokio::spawn(async move {
        started.notified().await;
        token_clone.cancel();
    });

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        engine.run_turn(&session_id, "hello".into(), tx, token),
    )
    .await;
    assert!(result.is_ok(), "turn did not finish after cancel");
    result.unwrap().unwrap();

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert_eq!(events.last(), Some(&TurnEvent::TurnFinished { reason: TurnEnd::Cancelled }));

    let loaded = store.load(&session_id).unwrap();
    let last = loaded.messages.last().expect("assistant partial");
    assert!(last.content.contains("part"), "partial text lost: {:?}", last.content);
}

#[tokio::test]
async fn cancel_before_start_skips_the_provider() {
    let provider = Arc::new(HangingProvider {
        calls: Mutex::new(0),
        started: Arc::new(Notify::new()),
    });
    let store = apatracode_core::SessionStore::new(temp_dir("cancel-early").join("sessions"));
    let mut engine = Engine::new(provider.clone(), registry(), store, "m".into());
    let cwd = cwd_with_file("cancel-early-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let token = CancellationToken::new();
    token.cancel();
    let events = run_turn_with(&mut engine, &session_id, "hello", token).await;
    assert_eq!(events, vec![TurnEvent::TurnFinished { reason: TurnEnd::Cancelled }]);
    assert_eq!(*provider.calls.lock().unwrap(), 0);
}
