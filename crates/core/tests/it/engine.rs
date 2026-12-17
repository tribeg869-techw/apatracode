use apatracode_core::MAX_STEPS;
use apatracode_protocol::{TurnEnd, TurnEvent};
use apatracode_providers::ProviderError;

use super::engine_helpers::*;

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
