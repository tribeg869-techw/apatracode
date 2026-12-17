use apatracode_protocol::{TurnEnd, TurnEvent};

#[test]
fn turn_event_round_trips_with_kind_tag() {
    let events = vec![
        TurnEvent::TextDelta { text: "hi".into() },
        TurnEvent::ToolCall {
            call_id: "c1".into(),
            tool: "read_file".into(),
            arguments: serde_json::json!({"path": "a.rs"}),
        },
        TurnEvent::ToolResult {
            call_id: "c1".into(),
            ok: true,
            content: "fn main() {}".into(),
        },
        TurnEvent::TurnFinished { reason: TurnEnd::Cancelled },
    ];
    for event in events {
        let json = serde_json::to_value(&event).unwrap();
        assert!(json.get("kind").is_some(), "missing kind tag: {json}");
        let back: TurnEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
    }
}
