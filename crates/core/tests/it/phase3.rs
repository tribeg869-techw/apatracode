use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use apatracode_core::Asker;
use apatracode_protocol::{QuestionRequest, TurnEnd, TurnEvent};
use serde_json::json;

use super::engine_helpers::*;

struct TestAsker {
    answer: Option<String>,
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl Asker for TestAsker {
    async fn ask(&self, _request: QuestionRequest) -> Option<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.answer.clone()
    }
}

#[tokio::test]
async fn ask_user_uses_asker_answer_and_records_tool_result() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "ask_user",
            json!({"question": "Proceed?", "options": ["Yes", "No"], "recommended": "Yes"}),
        ),
        text_reply("done"),
    ]);
    let asker = Arc::new(TestAsker {
        answer: Some("No".into()),
        calls: AtomicUsize::new(0),
    });
    let (engine, _store) = make_engine(provider, "ask-user");
    let mut engine = engine.with_asker(asker.clone());
    let cwd = temp_dir("ask-user-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert_eq!(asker.calls.load(Ordering::SeqCst), 1);
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolResult { ok: true, content, .. } if content.contains("User answered: No")
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn verification_tracks_commands_and_is_cleared_by_writes() {
    let provider = Scripted::new(vec![
        tool_reply("c1", "run_command", json!({"command": "echo hi"})),
        text_reply("done"),
    ]);
    let (mut engine, _store) = make_engine(provider, "verify");
    engine.config_state_mut().config.permission = apatracode_config::PermissionPreset::Blaze;
    let cwd = temp_dir("verify-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    let verification = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::Verification { commands } => Some(commands.clone()),
            _ => None,
        })
        .expect("verification event");
    assert_eq!(verification.len(), 1);
    assert_eq!(verification[0].command, "echo hi");
    assert!(verification[0].ok);

    let provider = Scripted::new(vec![
        tool_reply("c1", "run_command", json!({"command": "echo hi"})),
        tool_reply("c2", "write_file", json!({"path": "a.txt", "content": "x"})),
        text_reply("done"),
    ]);
    let (mut engine, _store) = make_engine(provider, "verify-invalidated");
    engine.config_state_mut().config.permission = apatracode_config::PermissionPreset::Blaze;
    let cwd = temp_dir("verify-invalidated-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::Verification { .. })),
        "{events:?}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        }
    )));
}
