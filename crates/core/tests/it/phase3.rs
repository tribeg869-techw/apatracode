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

#[tokio::test]
async fn apply_patch_records_history_for_every_touched_file() {
    use apatracode_config::PermissionPreset;
    use apatracode_core::{ConfigState, Engine, SessionStore};

    let cwd = temp_dir("patch-history-cwd");
    std::fs::write(cwd.join("a.txt"), "one\n").unwrap();
    std::fs::write(cwd.join("b.txt"), "alpha\n").unwrap();
    let data_dir = temp_dir("patch-history-data");
    let mut state = ConfigState {
        config_path: data_dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.permission = PermissionPreset::Blaze;
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "apply_patch",
            json!({"patch": "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+two\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-alpha\n+beta\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+fresh\n"}),
        ),
        text_reply("done"),
    ]);
    let store = SessionStore::new(data_dir.join("sessions"));
    let registry = registry();
    registry.register(Arc::new(apatracode_tools::ApplyPatch));
    let mut engine = Engine::new(provider, registry, store, "test-model".into()).with_config(state);
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "apply").await;

    let root = apatracode_tools::file_history::history_root(&data_dir);
    let entries = apatracode_tools::file_history::list(&root, None);
    let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert!(paths.contains(&"a.txt"), "{paths:?}");
    assert!(paths.contains(&"b.txt"), "{paths:?}");
    assert!(paths.contains(&"new.txt"), "{paths:?}");
    let entry = entries.iter().find(|entry| entry.path == "a.txt").unwrap();
    assert_eq!(
        entry.before_sha256,
        Some(apatracode_tools::file_util::sha256_hex(b"one\n"))
    );
    assert_eq!(
        entry.after_sha256,
        Some(apatracode_tools::file_util::sha256_hex(b"two\n"))
    );
    let created = entries
        .iter()
        .find(|entry| entry.path == "new.txt")
        .unwrap();
    assert!(created.before_blob.is_none());
    assert!(created.after_sha256.is_some());
}
