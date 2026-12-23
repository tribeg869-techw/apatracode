use apatracode_cli::app::{App, Block};
use apatracode_desktop_state::{Card, TimelineState};
use apatracode_protocol::{TurnEnd, TurnEvent};
use serde_json::json;

#[test]
fn tui_and_desktop_reduce_the_same_shared_turn_events() {
    let events = vec![
        TurnEvent::ThinkingDelta {
            text: "plan".into(),
        },
        TurnEvent::TextDelta { text: "Hi ".into() },
        TurnEvent::TextDelta {
            text: "there".into(),
        },
        TurnEvent::ToolCall {
            call_id: "c1".into(),
            tool: "read_file".into(),
            arguments: json!({"path": "a.rs"}),
        },
        TurnEvent::ToolResult {
            call_id: "c1".into(),
            ok: true,
            content: "ok\nmore".into(),
        },
        TurnEvent::ContextCompacted {
            summary: "short".into(),
            tokens_before: 100,
            tokens_after: 20,
        },
        TurnEvent::Usage {
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 2,
            cost: Some(0.01),
        },
        TurnEvent::TurnFinished {
            reason: TurnEnd::Completed,
        },
    ];
    let mut app = App::new();
    let mut timeline = TimelineState::default();
    let mut now = 1_000u64;
    for event in &events {
        app.apply(event);
        timeline.apply_event(event, now);
        now += 10;
    }

    // Shared text/thinking reduction.
    assert!(
        app.transcript
            .iter()
            .any(|block| matches!(block, Block::Thinking(text) if text == "plan"))
    );
    assert!(
        app.transcript
            .iter()
            .any(|block| matches!(block, Block::Assistant(text) if text == "Hi there"))
    );
    assert!(
        timeline
            .cards
            .iter()
            .any(|card| matches!(card, Card::Thinking { text, .. } if text == "plan"))
    );
    assert!(
        timeline
            .cards
            .iter()
            .any(|card| matches!(card, Card::Assistant { text, .. } if text == "Hi there"))
    );

    // Shared tool call/result reduction.
    assert!(
        app.transcript
            .iter()
            .any(|block| matches!(block, Block::ToolCall { tool } if tool == "read_file"))
    );
    assert!(app.transcript.iter().any(
        |block| matches!(block, Block::ToolResult { ok, content } if *ok && content == "ok\nmore")
    ));
    let tool = timeline.cards.iter().find_map(|card| match card {
        Card::Tool {
            call_id,
            tool,
            ok,
            full_output,
            duration_ms,
            ..
        } if call_id == "c1" => Some((tool.clone(), *ok, full_output.clone(), *duration_ms)),
        _ => None,
    });
    assert_eq!(
        tool,
        Some((
            "read_file".to_string(),
            Some(true),
            Some("ok\nmore".to_string()),
            Some(10)
        ))
    );
}
