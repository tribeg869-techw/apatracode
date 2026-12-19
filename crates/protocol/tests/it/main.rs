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
        TurnEvent::TurnFinished {
            reason: TurnEnd::Cancelled,
        },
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

#[test]
fn markdown_parses_blocks_inline_links_lists_tables_and_code() {
    use apatracode_protocol::markdown::{MdBlock, inline, parse};

    assert_eq!(
        inline("see [docs](https://example.com) for **bold** and `code`"),
        "see docs (https://example.com) for bold and code"
    );
    let text = "\
# Title

Intro with [link](https://x.test) text.

- one
- two

1. first
2. second

```rust
let x = 1;
```

| Name | Value |
| --- | --- |
| alpha | 1 |
| beta | 2 |

> quoted line
";
    let blocks = parse(text);
    assert_eq!(
        blocks[0],
        MdBlock::Heading {
            level: 1,
            text: "Title".into()
        }
    );
    assert_eq!(
        blocks[1],
        MdBlock::Paragraph("Intro with link (https://x.test) text.".into())
    );
    assert_eq!(blocks[2], MdBlock::Bullet(vec!["one".into(), "two".into()]));
    assert_eq!(
        blocks[3],
        MdBlock::Numbered(vec!["first".into(), "second".into()])
    );
    assert_eq!(
        blocks[4],
        MdBlock::Code {
            lang: "rust".into(),
            code: "let x = 1;".into()
        }
    );
    assert_eq!(
        blocks[5],
        MdBlock::Table {
            headers: vec!["Name".into(), "Value".into()],
            rows: vec![
                vec!["alpha".into(), "1".into()],
                vec!["beta".into(), "2".into()],
            ],
        }
    );
    assert_eq!(blocks[6], MdBlock::Quote("quoted line".into()));
    assert!(parse("plain").eq(&[MdBlock::Paragraph("plain".into())]));
}
