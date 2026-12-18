use std::sync::Arc;

use apatracode_config::{PermissionEffect, PermissionPreset, PermissionRule};
use apatracode_protocol::{ApprovalDecision, TurnEvent};
use serde_json::json;

use super::engine_helpers::*;

async fn write_asks(preset: PermissionPreset, tag: &str) -> bool {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            json!({"path": "x.txt", "content": "hi"}),
        ),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let (mut engine, _store) = make_engine_approver(provider, tag, approver.clone());
    engine.config_state_mut().config.permission = preset;
    let cwd = temp_dir(&format!("{tag}-cwd"));
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    !approver.requests().is_empty()
}

async fn shell_asks(preset: PermissionPreset, tag: &str) -> bool {
    let provider = Scripted::new(vec![
        tool_reply("c1", "run_command", json!({"command": "echo hi"})),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let (mut engine, _store) = make_engine_approver(provider, tag, approver.clone());
    engine.config_state_mut().config.permission = preset;
    let cwd = temp_dir(&format!("{tag}-cwd"));
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    !approver.requests().is_empty()
}

#[tokio::test]
async fn preset_matrix_for_write_and_shell() {
    assert!(write_asks(PermissionPreset::Guard, "guard-w").await);
    assert!(!write_asks(PermissionPreset::Forge, "forge-w").await);
    assert!(!write_asks(PermissionPreset::Blaze, "blaze-w").await);
    assert!(shell_asks(PermissionPreset::Guard, "guard-s").await);
    assert!(shell_asks(PermissionPreset::Forge, "forge-s").await);
    assert!(!shell_asks(PermissionPreset::Blaze, "blaze-s").await);
}

#[tokio::test]
async fn read_never_asks() {
    let cwd = temp_dir("read-never");
    std::fs::write(cwd.join("a.txt"), "hello").unwrap();
    let provider = Scripted::new(vec![
        tool_reply("c1", "read_file", json!({"path": "a.txt"})),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![]);
    let (mut engine, _store) = make_engine_approver(provider, "read-never", approver.clone());
    engine.config_state_mut().config.permission = PermissionPreset::Guard;
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    assert!(approver.requests().is_empty());
}

#[tokio::test]
async fn deny_rule_beats_preset_and_allow_rule_overrides_guard() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            json!({"path": "x.txt", "content": "no"}),
        ),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let (mut engine, _store) = make_engine_approver(provider, "rule-deny", approver.clone());
    engine.config_state_mut().config.permission = PermissionPreset::Forge;
    engine.config_state_mut().config.permission_rules = vec![
        PermissionRule {
            action: "edit".into(),
            resource: "x.txt".into(),
            effect: PermissionEffect::Allow,
        },
        PermissionRule {
            action: "edit".into(),
            resource: "x.txt".into(),
            effect: PermissionEffect::Deny,
        },
    ];
    let cwd = temp_dir("rule-deny-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(approver.requests().is_empty());
    assert!(!cwd.join("x.txt").exists());
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: false, content, .. } if content.contains("Denied by permission rules")
    )));

    let provider = Scripted::new(vec![
        tool_reply("c1", "run_command", json!({"command": "echo hi"})),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![]);
    let (mut engine, _store) = make_engine_approver(provider, "rule-allow", approver.clone());
    engine.config_state_mut().config.permission = PermissionPreset::Guard;
    engine.config_state_mut().config.permission_rules = vec![PermissionRule {
        action: "shell".into(),
        resource: "echo *".into(),
        effect: PermissionEffect::Allow,
    }];
    let cwd = temp_dir("rule-allow-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    assert!(approver.requests().is_empty());
}

struct FakeMcpTool;

#[async_trait::async_trait]
impl apatracode_tools::Tool for FakeMcpTool {
    fn spec(&self) -> apatracode_tools::ToolSpec {
        apatracode_tools::ToolSpec {
            id: "mcp_local_echo",
            description: "fake mcp tool",
            parameters: json!({"type": "object"}),
            risk: apatracode_tools::Risk::Execute,
        }
    }

    async fn execute(
        &self,
        args: serde_json::Value,
        _cwd: &std::path::Path,
    ) -> Result<apatracode_tools::ToolOutput, apatracode_tools::ToolError> {
        Ok(apatracode_tools::ToolOutput {
            content: args["text"].as_str().unwrap_or("").to_string(),
        })
    }
}

#[tokio::test]
async fn mcp_tool_is_exposed_and_guard_asks_before_calling_it() {
    use apatracode_protocol::ApprovalDecision;
    let registry = registry();
    registry.register(Arc::new(FakeMcpTool));
    let provider = Scripted::new(vec![
        tool_reply("c1", "mcp_local_echo", json!({"text": "hi"})),
        text_reply("done"),
    ]);
    let store = apatracode_core::SessionStore::new(temp_dir("mcp-guard").join("sessions"));
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let mut engine = apatracode_core::Engine::new(provider, registry, store, "m".into())
        .with_approver(approver.clone());
    engine.config_state_mut().config.permission = PermissionPreset::Guard;
    let cwd = temp_dir("mcp-guard-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert_eq!(approver.requests().len(), 1);
    assert_eq!(approver.requests()[0].tool, "mcp_local_echo");
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: true, content, .. } if content == "hi"
    )));
}
