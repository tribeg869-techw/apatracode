use apatracode_config::CompactionConfig;
use apatracode_core::{Engine, SessionStore};
use apatracode_protocol::TurnEvent;
use apatracode_providers::ProviderError;
use std::sync::Arc;

use super::engine_helpers::*;

fn compacting_engine(provider: Arc<Scripted>, tag: &str) -> (Engine, SessionStore) {
    let store = SessionStore::new(temp_dir(tag).join("sessions"));
    let engine = Engine::new(provider, registry(), store.clone(), "test-model".into());
    let mut engine = engine;
    engine.config_state_mut().config.compaction = CompactionConfig {
        auto: true,
        trigger_percent: 1,
        keep_tokens: 5,
    };
    engine
        .config_state_mut()
        .config
        .context_windows
        .insert("test-model".into(), 10);
    (engine, store)
}

#[tokio::test]
async fn auto_compaction_summarizes_and_persists() {
    let provider = Scripted::new(vec![text_reply("SUMMARY"), text_reply("answer")]);
    let (mut engine, store) = compacting_engine(provider.clone(), "auto-compact");
    let cwd = temp_dir("auto-compact-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(
        &mut engine,
        &session_id,
        "a long prompt that exceeds ten tokens easily",
    )
    .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextCompacted { .. })),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "answer"))
    );
    let calls = provider.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].messages[0].content.contains("Summarize"));
    assert!(calls[1].messages[0].content.contains("SUMMARY"));
    assert!(calls[1].messages[0].content.contains("[Summary"));

    let reloaded = store.load(&session_id).unwrap();
    assert!(reloaded.messages[0].content.contains("SUMMARY"));
    assert!(
        reloaded
            .messages
            .iter()
            .any(|message| message.content == "answer")
    );
}

#[tokio::test]
async fn manual_compaction_works_and_keeps_recent_messages() {
    let provider = Scripted::new(vec![text_reply("done"), text_reply("MANUAL SUMMARY")]);
    let (mut engine, _store) = compacting_engine(provider, "manual-compact");
    engine.config_state_mut().config.compaction.auto = false;
    let cwd = temp_dir("manual-compact-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "hello there").await;
    let info = engine.compact(&session_id).await.expect("compact");
    assert_eq!(info.summary, "MANUAL SUMMARY");
    assert!(info.tokens_before > 0);
    let messages = engine.resume_session(&session_id).unwrap().messages;
    assert!(messages[0].content.contains("MANUAL SUMMARY"));
    assert!(
        messages
            .iter()
            .any(|message| message.content == "hello there")
    );
}

#[tokio::test]
async fn context_error_compacts_once_and_retries() {
    let provider = Scripted::new(vec![
        vec![Err(ProviderError::Http(
            "maximum context length exceeded".into(),
        ))],
        text_reply("RETRY SUMMARY"),
        text_reply("done"),
    ]);
    let (mut engine, _store) = compacting_engine(provider.clone(), "retry-compact");
    engine.config_state_mut().config.compaction.auto = false;
    let cwd = temp_dir("retry-compact-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextCompacted { .. })),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "done"))
    );
    assert_eq!(provider.calls().len(), 3);
}

#[tokio::test]
async fn resumed_session_request_starts_with_summary() {
    let provider = Scripted::new(vec![text_reply("S1"), text_reply("a1"), text_reply("a2")]);
    let (mut engine, store) = compacting_engine(provider.clone(), "resume-compact");
    let cwd = temp_dir("resume-compact-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "prompt one that is long enough").await;
    let mut second = Engine::new(provider.clone(), registry(), store, "test-model".into());
    second.resume_session(&session_id).unwrap();
    second.config_state_mut().config.compaction.auto = false;
    run_turn_text(&mut second, &session_id, "next").await;
    let calls = provider.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls[2].messages[0].content.contains("S1"));
}
