use apatracode_cli::app::{App, Block};
use apatracode_protocol::{TurnEnd, TurnEvent};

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
            Block::ToolCall { tool: "read_file".into() },
            Block::ToolResult { ok: false, content: "missing".into() },
        ]
    );
}

#[test]
fn cancelled_turn_marks_the_app_idle_with_a_notice() {
    let mut app = App::new();
    app.running = true;
    app.turn_id = Some("t1".into());
    app.apply(&TurnEvent::TurnFinished { reason: TurnEnd::Cancelled });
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
