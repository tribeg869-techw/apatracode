use apatracode_cli::app::{App, Block};
use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEnd, TurnEvent};

#[test]
fn text_deltas_accumulate_into_one_assistant_block() {
    let mut app = App::new();
    app.apply(&TurnEvent::TextDelta { text: "Hi".into() });
    app.apply(&TurnEvent::TextDelta { text: "!".into() });
    assert_eq!(app.transcript, vec![Block::Assistant("Hi!".into())]);
}

#[test]
fn tool_blocks_append_in_order() {
    let mut app = App::new();
    app.apply(&TurnEvent::ToolCall {
        call_id: "c1".into(),
        tool: "read_file".into(),
        arguments: serde_json::json!({"path": "a.rs"}),
    });
    app.apply(&TurnEvent::ToolResult {
        call_id: "c1".into(),
        ok: false,
        content: "missing".into(),
    });
    assert_eq!(
        app.transcript,
        vec![
            Block::ToolCall {
                tool: "read_file".into()
            },
            Block::ToolResult {
                ok: false,
                content: "missing".into()
            },
        ]
    );
}

#[test]
fn cancelled_turn_marks_the_app_idle_with_a_notice() {
    let mut app = App::new();
    app.running = true;
    app.turn_id = Some("t1".into());
    app.apply(&TurnEvent::TurnFinished {
        reason: TurnEnd::Cancelled,
    });
    assert!(!app.running);
    assert_eq!(app.turn_id, None);
    match app.transcript.last() {
        Some(Block::Notice(text)) => assert!(text.contains("Cancelled"), "got: {text}"),
        other => panic!("expected a Notice block, got {other:?}"),
    }
}

#[test]
fn submit_takes_non_empty_input_and_clears_it() {
    let mut app = App::new();
    app.input = "  fix the tests  ".into();
    assert_eq!(app.submit(), Some("fix the tests".into()));
    assert!(app.input.is_empty());
    assert_eq!(app.submit(), None);
    app.input = "   ".into();
    assert_eq!(app.submit(), None);
}

fn sample_request() -> ApprovalRequest {
    ApprovalRequest {
        approval_id: "a1".into(),
        session_id: "s1".into(),
        tool: "write_file".into(),
        risk: "write".into(),
        summary: "write a.txt".into(),
        diff: Some("--- a/a.txt\n+++ b/a.txt\n+hi\n".into()),
    }
}

#[test]
fn approval_request_is_answered_with_each_key() {
    for (key, expected) in [
        ('y', ApprovalDecision::AllowOnce),
        ('a', ApprovalDecision::AllowSession),
        ('n', ApprovalDecision::Deny),
    ] {
        let mut app = App::new();
        app.set_pending_approval(sample_request());
        let (id, decision) = app.approval_key(key).expect("decision");
        assert_eq!(id, "a1");
        assert_eq!(decision, expected);
        assert!(app.pending_approval.is_none());
    }
}

#[test]
fn other_keys_leave_the_approval_pending() {
    let mut app = App::new();
    app.set_pending_approval(sample_request());
    assert!(app.approval_key('x').is_none());
    assert!(app.pending_approval.is_some());
}

#[test]
fn load_history_maps_messages_in_order() {
    let mut app = App::new();
    app.load_history(&[
        serde_json::json!({"role": "user", "content": "hello", "tool_calls": [], "tool_call_id": null}),
        serde_json::json!({"role": "assistant", "content": "hi", "tool_calls": [], "tool_call_id": null}),
        serde_json::json!({"role": "tool", "content": "file text", "tool_calls": [], "tool_call_id": "c1"}),
        serde_json::json!({"role": "assistant", "content": "", "tool_calls": [], "tool_call_id": null}),
    ]);
    assert_eq!(
        app.transcript,
        vec![
            Block::User("hello".into()),
            Block::Assistant("hi".into()),
            Block::ToolResult {
                ok: true,
                content: "file text".into()
            },
        ]
    );
}
