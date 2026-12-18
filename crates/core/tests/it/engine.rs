use std::sync::{Arc, Mutex};
use std::time::Duration;

use apatracode_core::{Approver, Engine, MAX_STEPS, Mode};
use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEnd, TurnEvent};
use apatracode_providers::{
    Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream,
};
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

    let events: Vec<TurnEvent> = run_turn_text(&mut engine, &session_id, "hello")
        .await
        .into_iter()
        .filter(|event| !matches!(event, TurnEvent::Usage { .. }))
        .collect();
    assert_eq!(
        events,
        vec![
            TurnEvent::TextDelta { text: "hi".into() },
            TurnEvent::TurnFinished {
                reason: TurnEnd::Completed
            },
        ]
    );

    let loaded = store.load(&session_id).unwrap();
    assert_eq!(loaded.messages.len(), 2);
    assert_eq!(loaded.messages[0].role, apatracode_providers::Role::User);
    assert_eq!(loaded.messages[0].content, "hello");
    assert_eq!(
        loaded.messages[1].role,
        apatracode_providers::Role::Assistant
    );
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
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        })
    );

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
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::ToolResult { ok: false, .. }))
    );
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        })
    );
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
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Error
        })
    );
    assert_eq!(provider.calls().len(), MAX_STEPS);
}

#[tokio::test]
async fn provider_error_ends_the_turn_and_the_session_still_loads() {
    let provider = Scripted::new(vec![vec![Err(ProviderError::Http("boom".into()))]]);
    let (mut engine, store) = make_engine(provider, "provider-error");
    let cwd = cwd_with_file("provider-error-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "hello").await;
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Error
        })
    );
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
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Cancelled
        })
    );

    let loaded = store.load(&session_id).unwrap();
    let last = loaded.messages.last().expect("assistant partial");
    assert!(
        last.content.contains("part"),
        "partial text lost: {:?}",
        last.content
    );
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
    assert_eq!(
        events,
        vec![TurnEvent::TurnFinished {
            reason: TurnEnd::Cancelled
        }]
    );
    assert_eq!(*provider.calls.lock().unwrap(), 0);
}

struct HangingApprover {
    started: Arc<Notify>,
}

#[async_trait::async_trait]
impl Approver for HangingApprover {
    async fn approve(&self, _request: ApprovalRequest) -> ApprovalDecision {
        self.started.notify_one();
        std::future::pending().await
    }
}

#[tokio::test]
async fn denied_write_reports_failure_and_leaves_the_file_untouched() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "new.txt", "content": "hello"}),
        ),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::Deny]);
    let (mut engine, _store) = make_engine_approver(provider, "approval-deny", approver.clone());
    let cwd = cwd_with_file("approval-deny-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "write a file").await;
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: false, content, .. } if content == "Denied by the user."
    )));
    assert!(!cwd.join("new.txt").exists());
    let requests = approver.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].tool, "write_file");
    assert!(!requests[0].summary.is_empty());
    assert!(
        requests[0]
            .diff
            .as_deref()
            .unwrap_or_default()
            .contains("+hello")
    );
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        })
    );
}

#[tokio::test]
async fn allow_once_asks_for_every_call() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "a.txt", "content": "one"}),
        ),
        tool_reply(
            "c2",
            "write_file",
            serde_json::json!({"path": "b.txt", "content": "two"}),
        ),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![
        ApprovalDecision::AllowOnce,
        ApprovalDecision::AllowOnce,
    ]);
    let (mut engine, _store) = make_engine_approver(provider, "approval-once", approver.clone());
    let cwd = cwd_with_file("approval-once-cwd", "placeholder.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "write twice").await;
    assert_eq!(approver.requests().len(), 2);
    assert_eq!(std::fs::read_to_string(cwd.join("a.txt")).unwrap(), "one");
    assert_eq!(std::fs::read_to_string(cwd.join("b.txt")).unwrap(), "two");
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        })
    );
}

#[tokio::test]
async fn allow_session_stops_asking_for_the_same_tool() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "a.txt", "content": "one"}),
        ),
        tool_reply(
            "c2",
            "write_file",
            serde_json::json!({"path": "b.txt", "content": "two"}),
        ),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowSession]);
    let (mut engine, _store) = make_engine_approver(provider, "approval-session", approver.clone());
    let cwd = cwd_with_file("approval-session-cwd", "placeholder.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    run_turn_text(&mut engine, &session_id, "write twice").await;
    assert_eq!(approver.requests().len(), 1);
    assert!(cwd.join("a.txt").exists());
    assert!(cwd.join("b.txt").exists());
}

#[tokio::test]
async fn plan_mode_hides_write_tools_and_keeps_shell_approval_gated() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "x.txt", "content": "no"}),
        ),
        tool_reply(
            "c2",
            "run_command",
            serde_json::json!({"command": "echo hi"}),
        ),
        text_reply("planned"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let (mut engine, _store) =
        make_engine_approver(provider.clone(), "plan-mode", approver.clone());
    let cwd = cwd_with_file("plan-mode-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();
    engine.set_mode(&session_id, Mode::Spark).unwrap();

    let events = run_turn_text(&mut engine, &session_id, "plan").await;
    let calls = provider.calls();
    let names: Vec<&str> = calls[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(names.contains(&"read_file"), "{names:?}");
    assert!(names.contains(&"run_command"), "{names:?}");
    assert!(!names.contains(&"write_file"), "{names:?}");
    assert!(!names.contains(&"edit_file"), "{names:?}");
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: false, content, .. } if content.contains("spark mode")
    )));
    assert!(!cwd.join("x.txt").exists());
    let requests = approver.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].tool, "run_command");
}

#[tokio::test]
async fn cancel_while_waiting_for_approval_ends_the_turn() {
    let provider = Scripted::new(vec![tool_reply(
        "c1",
        "write_file",
        serde_json::json!({"path": "never.txt", "content": "x"}),
    )]);
    let approver = Arc::new(HangingApprover {
        started: Arc::new(Notify::new()),
    });
    let (mut engine, _store) = make_engine_approver(provider, "approval-cancel", approver.clone());
    let cwd = cwd_with_file("approval-cancel-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();

    let token = CancellationToken::new();
    let token_clone = token.clone();
    let started = approver.started.clone();
    tokio::spawn(async move {
        started.notified().await;
        token_clone.cancel();
    });

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        engine.run_turn(&session_id, "write".into(), tx, token),
    )
    .await;
    assert!(result.is_ok(), "turn did not finish after cancel");
    result.unwrap().unwrap();
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert_eq!(
        events.last(),
        Some(&TurnEvent::TurnFinished {
            reason: TurnEnd::Cancelled
        })
    );
    assert!(!cwd.join("never.txt").exists());
}

#[tokio::test]
async fn file_changed_event_follows_an_allowed_write_and_not_a_denied_one() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "new.txt", "content": "hello\n"}),
        ),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let (mut engine, _store) = make_engine_approver(provider, "file-changed", approver);
    let cwd = cwd_with_file("file-changed-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "write").await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::FileChanged { path, diff, added: 1, removed: 0 }
                if path == "new.txt" && diff.contains("+hello")
        )),
        "{events:?}"
    );

    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "denied.txt", "content": "no"}),
        ),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::Deny]);
    let (mut engine, _store) = make_engine_approver(provider, "file-changed-deny", approver);
    let cwd = cwd_with_file("file-changed-deny-cwd", "a.txt", "x");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "write").await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::FileChanged { .. }))
    );
}
