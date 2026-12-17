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

#[test]
fn rpc_line_parsing_distinguishes_requests_notifications_and_bad_ids() {
    use apatracode_protocol::rpc::{ClientMessage, parse_line};

    let request = parse_line(r#"{"id":7,"method":"session/new","params":{"cwd":"/tmp"}}"#).unwrap();
    assert!(matches!(request, ClientMessage::Request(request) if request.id == 7));

    let notification = parse_line(r#"{"method":"turn/event","params":{}}"#).unwrap();
    assert!(matches!(notification, ClientMessage::Notification(_)));

    let string_id = parse_line(r#"{"id":"abc","method":"session/new"}"#).unwrap_err();
    assert_eq!(string_id.code, -32600);

    let garbage = parse_line("not json").unwrap_err();
    assert_eq!(garbage.code, -32700);
}
