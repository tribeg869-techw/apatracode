use apatracode_desktop_state::*;
use apatracode_protocol::{ApprovalDecision, ApprovalRequest, TurnEnd, TurnEvent};
use serde_json::json;

fn sample_request() -> ApprovalRequest {
    ApprovalRequest {
        approval_id: "a1".into(),
        session_id: "s1".into(),
        tool: "write_file".into(),
        risk: "write".into(),
        summary: "write a.txt".into(),
        diff: Some("+hi".into()),
    }
}

#[test]
fn text_deltas_accumulate_and_tools_pair_with_results() {
    let mut timeline = TimelineState::default();
    timeline.push_user("hello");
    timeline.start_running(1_000);
    timeline.apply_event(&TurnEvent::TextDelta { text: "Hel".into() }, 1_100);
    timeline.apply_event(&TurnEvent::TextDelta { text: "lo".into() }, 1_200);
    timeline.apply_event(
        &TurnEvent::ToolCall {
            call_id: "c1".into(),
            tool: "run_command".into(),
            arguments: json!({"command": "echo hi"}),
        },
        1_300,
    );
    timeline.apply_event(
        &TurnEvent::ToolResult {
            call_id: "c1".into(),
            ok: true,
            content: "exit code: 0\nhi".into(),
        },
        1_400,
    );
    timeline.apply_event(
        &TurnEvent::TurnFinished { reason: TurnEnd::Completed },
        2_500,
    );

    assert_eq!(timeline.running_since_ms, None);
    match &timeline.cards[0] {
        Card::User { text } => assert_eq!(text, "hello"),
        other => panic!("{other:?}"),
    }
    match &timeline.cards[1] {
        Card::Assistant { text, steps, elapsed_ms } => {
            assert_eq!(text, "Hello");
            assert_eq!(*steps, 1);
            assert_eq!(*elapsed_ms, Some(1_500));
        }
        other => panic!("{other:?}"),
    }
    match &timeline.cards[2] {
        Card::Tool { tool, preview, ok, output, .. } => {
            assert_eq!(tool, "run_command");
            assert_eq!(preview, "echo hi");
            assert_eq!(*ok, Some(true));
            assert_eq!(output.as_deref(), Some("exit code: 0"));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(timeline.cards.last(), Some(Card::Notice { text }) if text.contains("Completed")));
}

#[test]
fn changes_replace_the_same_path_and_track_totals() {
    let mut changes = ChangesState::default();
    changes.apply_event(&TurnEvent::FileChanged {
        path: "src/a.rs".into(),
        diff: "+one".into(),
        added: 1,
        removed: 0,
    });
    changes.apply_event(&TurnEvent::FileChanged {
        path: "src/b.rs".into(),
        diff: "+two\n-two".into(),
        added: 1,
        removed: 1,
    });
    assert_eq!(changes.totals(), (2, 1));
    changes.apply_event(&TurnEvent::FileChanged {
        path: "src/a.rs".into(),
        diff: "+one\n+more".into(),
        added: 2,
        removed: 0,
    });
    assert_eq!(changes.files.len(), 2);
    assert_eq!(changes.totals(), (3, 1));
    changes.toggle("src/b.rs");
    assert!(!changes.files[1].expanded);
    changes.focus("src/b.rs".into());
    assert!(changes.files[1].expanded);
    assert_eq!(changes.focused.as_deref(), Some("src/b.rs"));
}

#[test]
fn terminal_collects_commands_and_outputs() {
    let mut terminal = TerminalState::default();
    terminal.apply_event(&TurnEvent::ToolCall {
        call_id: "c1".into(),
        tool: "run_command".into(),
        arguments: json!({"command": "cargo test"}),
    });
    terminal.apply_event(&TurnEvent::ToolCall {
        call_id: "c2".into(),
        tool: "read_file".into(),
        arguments: json!({"path": "a.txt"}),
    });
    terminal.apply_event(&TurnEvent::ToolResult {
        call_id: "c1".into(),
        ok: false,
        content: "exit code: 1".into(),
    });
    assert_eq!(terminal.entries.len(), 1);
    assert_eq!(terminal.entries[0].command, "cargo test");
    assert_eq!(terminal.entries[0].ok, Some(false));
    assert_eq!(terminal.entries[0].output.as_deref(), Some("exit code: 1"));
}

#[test]
fn files_and_find_parse_tool_output() {
    let mut files = FilesState::default();
    files.set_listing("a.txt\nsub/b.txt\n… truncated (showing 500 of 900 files)");
    assert_eq!(files.entries, vec!["a.txt".to_string(), "sub/b.txt".to_string()]);
    files.set_preview("a.txt", "hello");
    assert_eq!(files.preview.as_ref().map(|p| p.path.as_str()), Some("a.txt"));

    let mut find = FindState::default();
    find.set_results("src/a.rs:12: let x = hello;\nnotes.md:3: Hello world\n… truncated");
    assert_eq!(find.hits.len(), 2);
    assert_eq!(find.hits[0].path, "src/a.rs");
    assert_eq!(find.hits[0].line, 12);
    assert_eq!(find.hits[0].text, "let x = hello;");
}

#[test]
fn sidebar_filters_and_tracks_active_session() {
    let mut sidebar = SidebarState::default();
    sidebar.apply_sessions(&json!({"sessions": [
        {"session_id": "s1", "cwd": "/work/app", "updated_at": 10, "preview": "Fix login"},
        {"session_id": "s2", "cwd": "/work/site", "updated_at": 5, "preview": "Add search"}
    ]}));
    assert_eq!(sidebar.visible().len(), 2);
    sidebar.filter = "search".into();
    let visible = sidebar.visible();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, "s2");
    sidebar.set_active(Some("s2".into()));
    assert_eq!(sidebar.active_id.as_deref(), Some("s2"));
}

#[test]
fn approval_answers_once_and_clears_pending() {
    let mut approval = ApprovalState::default();
    approval.request(sample_request());
    assert!(approval.answer_key('x').is_none());
    assert!(approval.pending.is_some());
    let (id, decision) = approval.answer_key('a').expect("decision");
    assert_eq!(id, "a1");
    assert_eq!(decision, ApprovalDecision::AllowSession);
    assert!(approval.pending.is_none());
    assert!(approval.answer_key('y').is_none());
}
