use apatracode_config::{
    AgentConfig, Config, MemoryConfig, PermissionEffect, PermissionPreset, PermissionSettings,
    ReferenceConfig, SteeringMode, ToolFilter,
};
use apatracode_core::context::build_system_prompt;
use apatracode_core::{ConfigState, Engine, SessionStore};
use apatracode_protocol::{ApprovalDecision, TurnEnd, TurnEvent};

use super::engine_helpers::*;

#[test]
fn system_prompt_orders_instructions_agent_references_and_memory() {
    let cwd = temp_dir("context-cwd");
    std::fs::write(cwd.join("AGENTS.md"), "Base workspace rule").unwrap();
    std::fs::create_dir_all(cwd.join("docs")).unwrap();
    std::fs::write(cwd.join("docs/guide.md"), "Guide body").unwrap();
    std::fs::write(cwd.join("docs/secret.md"), "Secret body").unwrap();
    std::fs::create_dir_all(cwd.join(".apatracode")).unwrap();
    std::fs::write(cwd.join(".apatracode/memory.md"), "- Remembered fact").unwrap();

    let mut config = Config {
        instructions: vec!["docs/*.md".into(), "!docs/secret.md".into()],
        references: vec![ReferenceConfig {
            path: "docs/guide.md".into(),
            description: "Docs".into(),
        }],
        default_agent: Some("reviewer".into()),
        ..Config::default()
    };
    config.agents.insert(
        "reviewer".into(),
        AgentConfig {
            description: "Strict review".into(),
            instructions: "Review carefully".into(),
            tools: ToolFilter::default(),
            model: None,
            read_only: true,
        },
    );
    let prompt = build_system_prompt(&cwd, &config).expect("prompt");
    let base = prompt.find("Base workspace rule").unwrap();
    let guide = prompt.find("Guide body").unwrap();
    let agent = prompt.find("Review carefully").unwrap();
    let reference = prompt.find("1. docs/guide.md — Docs").unwrap();
    let memory = prompt.find("Remembered fact").unwrap();
    assert!(
        base < guide && guide < agent && agent < reference && reference < memory,
        "{prompt}"
    );
    assert!(!prompt.contains("Secret body"), "{prompt}");
    assert!(!prompt.contains("docs/secret.md"), "{prompt}");
    assert!(prompt.contains("Read-only profile"));

    config.memory.enabled = false;
    let prompt = build_system_prompt(&cwd, &config).unwrap();
    assert!(!prompt.contains("Remembered fact"));
    assert!(prompt.contains("Base workspace rule"));

    config.instructions = vec!["!AGENTS.md".into(), "docs/guide.md".into()];
    let prompt = build_system_prompt(&cwd, &config).unwrap();
    assert!(!prompt.contains("Base workspace rule"), "{prompt}");
    assert!(prompt.contains("Guide body"));
}

#[tokio::test]
async fn workspace_config_layer_reloads_for_new_run() {
    let data_dir = temp_dir("reload-data");
    std::fs::write(data_dir.join("config.jsonc"), r#"{"permission": "blaze"}"#).unwrap();
    let cwd = temp_dir("reload-cwd");
    std::fs::create_dir_all(cwd.join(".apatracode")).unwrap();
    std::fs::write(
        cwd.join(".apatracode/config.jsonc"),
        r#"{
            "defaultAgent": "helper",
            "agents": {"helper": {"description": "Helpful", "instructions": "Workspace agent note"}}
        }"#,
    )
    .unwrap();
    let provider = Scripted::new(vec![text_reply("hi")]);
    let state = ConfigState {
        config_path: data_dir.join("config.jsonc"),
        ..Default::default()
    };
    let store = SessionStore::new(data_dir.join("sessions"));
    let mut engine =
        Engine::new(provider.clone(), registry(), store, "test-model".into()).with_config(state);
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "hello").await;
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        }
    )));
    let call = &provider.calls()[0];
    assert!(
        call.system
            .as_deref()
            .unwrap_or_default()
            .contains("Workspace agent note"),
        "{:?}",
        call.system
    );

    // Invalid workspace config rejects the run.
    std::fs::write(
        cwd.join(".apatracode/config.jsonc"),
        r#"{"unknownField": true}"#,
    )
    .unwrap();
    let error = engine
        .run_turn(
            &session_id,
            "again".into(),
            tokio::sync::mpsc::unbounded_channel().0,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("unknownField") || error.to_string().contains("unknown field"),
        "{error}"
    );
}

#[tokio::test]
async fn agent_profile_filters_tools_and_overrides_model() {
    let cwd = temp_dir("agent-cwd");
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "x.txt", "content": "no"}),
        ),
        text_reply("done"),
    ]);
    let mut state = ConfigState::default();
    state.config.permission = PermissionPreset::Blaze;
    state.config.default_model = Some("openai:base-model".into());
    state.config.default_agent = Some("reviewer".into());
    state.config.agents.insert(
        "reviewer".into(),
        AgentConfig {
            description: "Reviewer".into(),
            instructions: "Review only".into(),
            tools: ToolFilter {
                allow: vec!["read".into()],
                deny: vec![],
            },
            model: Some("openai:custom-model".into()),
            read_only: true,
        },
    );
    let (mut engine, _store) = make_engine(provider.clone(), "agent");
    engine = engine.with_config(state);
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    let calls = provider.calls();
    assert_eq!(calls[0].model, "custom-model");
    assert!(
        calls[0]
            .system
            .as_deref()
            .unwrap_or_default()
            .contains("Review only")
    );
    assert!(!calls[0].tools.iter().any(|tool| tool.name == "write_file"));
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: false, content, .. } if content.contains("not allowed for this agent")
    )), "{events:?}");
    assert!(!cwd.join("x.txt").exists());

    // deny wins over allow for the same pattern
    let provider = Scripted::new(vec![
        tool_reply("c1", "read_file", serde_json::json!({"path": "a.txt"})),
        text_reply("done"),
    ]);
    let mut state = ConfigState::default();
    state.config.default_agent = Some("blocked".into());
    state.config.agents.insert(
        "blocked".into(),
        AgentConfig {
            instructions: String::new(),
            tools: ToolFilter {
                allow: vec!["read".into()],
                deny: vec!["read_file".into()],
            },
            ..Default::default()
        },
    );
    let (engine, _store) = make_engine(provider, "agent-deny");
    let mut engine = engine.with_config(state);
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: false, content, .. } if content.contains("not allowed for this agent")
    )), "{events:?}");
}

async fn write_with_settings(
    tag: &str,
    preset: PermissionPreset,
    permissions: PermissionSettings,
    tool: &str,
    args: serde_json::Value,
) -> (usize, Vec<TurnEvent>) {
    let provider = Scripted::new(vec![tool_reply("c1", tool, args), text_reply("done")]);
    let approver = RecordingApprover::new(vec![
        ApprovalDecision::AllowOnce,
        ApprovalDecision::AllowOnce,
    ]);
    let (mut engine, _store) = make_engine_approver(provider, tag, approver.clone());
    engine.config_state_mut().config.permission = preset;
    engine.config_state_mut().config.permissions = permissions;
    let cwd = temp_dir(&format!("{tag}-cwd"));
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    (approver.requests().len(), events)
}

#[tokio::test]
async fn permission_categories_refine_presets() {
    // Guard + edit allow still asks.
    let (asked, _) = write_with_settings(
        "guard-allow",
        PermissionPreset::Guard,
        PermissionSettings {
            edit: Some(PermissionEffect::Allow),
            ..Default::default()
        },
        "write_file",
        serde_json::json!({"path": "a.txt", "content": "x"}),
    )
    .await;
    assert_eq!(asked, 1);

    // Forge + edit deny blocks without asking.
    let (asked, events) = write_with_settings(
        "forge-deny",
        PermissionPreset::Forge,
        PermissionSettings {
            edit: Some(PermissionEffect::Deny),
            ..Default::default()
        },
        "write_file",
        serde_json::json!({"path": "x.txt", "content": "no"}),
    )
    .await;
    assert_eq!(asked, 0);
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: false, content, .. } if content.contains("Denied by permission settings")
    )), "{events:?}");

    // Blaze + shell ask still asks.
    let (asked, _) = write_with_settings(
        "blaze-ask",
        PermissionPreset::Blaze,
        PermissionSettings {
            shell: Some(PermissionEffect::Ask),
            ..Default::default()
        },
        "run_command",
        serde_json::json!({"command": "echo hi"}),
    )
    .await;
    assert_eq!(asked, 1);
}

#[tokio::test]
async fn session_pin_fork_and_queue_persistence_and_dispatch() {
    let provider = Scripted::new(vec![
        text_reply("first answer"),
        text_reply("after resume"),
        text_reply("queued answer"),
    ]);
    let dir = temp_dir("session-fork");
    let store = SessionStore::new(dir.join("sessions"));
    let mut engine = Engine::new(provider.clone(), registry(), store.clone(), "m".into());
    let cwd = temp_dir("session-fork-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    // one normal turn creates user+assistant messages
    run_turn_text(&mut engine, &session_id, "first").await;
    assert_eq!(engine.queued(&session_id).unwrap().len(), 0);

    engine.set_pinned(&session_id, true).unwrap();
    let fork = engine.fork_session(&session_id, Some(1)).unwrap();
    assert_ne!(fork.id, session_id);
    assert_eq!(fork.messages.len(), 1);

    let a = engine.enqueue(&session_id, "queued message").unwrap();
    let b = engine.enqueue(&session_id, "second queued").unwrap();
    assert_eq!(engine.queued(&session_id).unwrap().len(), 2);
    assert!(engine.remove_queued(&session_id, &b.id).unwrap());
    assert_eq!(engine.queued(&session_id).unwrap(), vec![a.clone()]);

    // Reload from disk: pin and queue survive resume.
    let mut resumed = Engine::new(provider.clone(), registry(), store, "m".into());
    let loaded = resumed.resume_session(&session_id).unwrap();
    assert!(loaded.pinned);
    assert_eq!(loaded.queue, vec![a]);

    // Queued message dispatches after the final answer and continues the turn.
    let events = run_turn_text(&mut resumed, &session_id, "start").await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::TextDelta { text } if text == "after resume")),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::TextDelta { text } if text == "queued answer")),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        }
    )));
    assert!(resumed.queued(&session_id).unwrap().is_empty());
    let calls = provider.calls();
    let queued_call = calls
        .iter()
        .find(|call| call.messages.iter().any(|m| m.content == "queued message"))
        .expect("queued message sent to provider");
    assert_eq!(
        queued_call.messages.last().unwrap().content,
        "queued message"
    );
}

#[tokio::test]
async fn after_task_steering_waits_until_final_answer() {
    let provider = Scripted::new(vec![
        tool_reply("c1", "read_file", serde_json::json!({"path": "a.txt"})),
        text_reply("answer1"),
        text_reply("answer2"),
    ]);
    let cwd = temp_dir("after-task-cwd");
    std::fs::write(cwd.join("a.txt"), "file").unwrap();
    let mut engine = Engine::new(
        provider.clone(),
        registry(),
        SessionStore::new(temp_dir("after-task-sessions")),
        "m".into(),
    );
    engine.config_state_mut().config.steering = SteeringMode::AfterTask;
    let session_id = engine.new_session(&cwd).unwrap();
    engine.enqueue(&session_id, "follow up").unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::TextDelta { text } if text == "answer2")),
        "{events:?}"
    );
    let calls = provider.calls();
    assert_eq!(calls.len(), 3);
    assert!(!calls[1].messages.iter().any(|m| m.content == "follow up"));
    assert_eq!(calls[2].messages.last().unwrap().content, "follow up");
}

#[tokio::test]
async fn engine_passes_system_prompt_to_provider() {
    let cwd = temp_dir("system-cwd");
    std::fs::write(cwd.join("AGENTS.md"), "Engine instruction").unwrap();
    let provider = Scripted::new(vec![text_reply("ok")]);
    let mut state = ConfigState::default();
    state.config.references = vec![ReferenceConfig {
        path: "AGENTS.md".into(),
        description: "Root".into(),
    }];
    state.config.memory = MemoryConfig {
        enabled: true,
        ..Default::default()
    };
    let store = SessionStore::new(temp_dir("system-sessions"));
    let mut engine =
        Engine::new(provider.clone(), registry(), store, "test-model".into()).with_config(state);
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "hi").await;
    let system = provider.calls()[0].system.clone().unwrap_or_default();
    assert!(system.contains("Engine instruction"), "{system}");
    assert!(system.contains("AGENTS.md — Root"), "{system}");
}

#[test]
fn absolute_instruction_patterns_from_global_config_are_loaded() {
    use apatracode_core::context::build_system_prompt;
    let cwd = temp_dir("abs-inst-cwd");
    let data = temp_dir("abs-inst-data");
    let file = data.join("global-rules.md");
    std::fs::write(&file, "Global instruction body").unwrap();
    let mut config = Config {
        instructions: vec![file.to_string_lossy().to_string()],
        ..Config::default()
    };
    let prompt = build_system_prompt(&cwd, &config).unwrap();
    assert!(prompt.contains("Global instruction body"), "{prompt}");
    config.instructions = vec![format!("!{}", file.to_string_lossy())];
    let prompt = build_system_prompt(&cwd, &config).unwrap_or_default();
    assert!(!prompt.contains("Global instruction body"));
}

#[tokio::test]
async fn session_agent_overrides_default_agent_and_persists() {
    let cwd = temp_dir("session-agent-cwd");
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "x.txt", "content": "no"}),
        ),
        text_reply("done"),
    ]);
    let mut state = ConfigState::default();
    state.config.permission = PermissionPreset::Blaze;
    state.config.default_model = Some("openai:base-model".into());
    state.config.agents.insert(
        "reviewer".into(),
        AgentConfig {
            description: "Reviewer".into(),
            instructions: "Review only".into(),
            tools: ToolFilter::default(),
            model: Some("openai:review-model".into()),
            read_only: true,
        },
    );
    let (engine, store) = make_engine(provider.clone(), "session-agent");
    let mut engine = engine.with_config(state);
    let session_id = engine.new_session(&cwd).unwrap();
    assert!(
        engine
            .set_agent(&session_id, Some("missing".into()))
            .is_err()
    );
    assert_eq!(
        engine
            .set_agent(&session_id, Some("reviewer".into()))
            .unwrap(),
        Some("reviewer".into())
    );
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    let calls = provider.calls();
    assert_eq!(calls[0].model, "review-model");
    assert!(
        calls[0]
            .system
            .as_deref()
            .unwrap_or_default()
            .contains("Review only")
    );
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolResult { ok: false, content, .. } if content.contains("not allowed for this agent")
    )), "{events:?}");
    assert!(!cwd.join("x.txt").exists());
    assert_eq!(
        store.load(&session_id).unwrap().agent,
        Some("reviewer".to_string())
    );

    // Clearing the agent falls back to the default model and all tools.
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "write_file",
            serde_json::json!({"path": "y.txt", "content": "ok"}),
        ),
        text_reply("done"),
    ]);
    let mut state = ConfigState::default();
    state.config.permission = PermissionPreset::Blaze;
    state.config.default_model = Some("openai:base-model".into());
    let (engine, _store) = make_engine(provider.clone(), "session-agent-clear");
    let mut engine = engine.with_config(state);
    let session_id = engine.new_session(&cwd).unwrap();
    assert!(engine.set_agent(&session_id, None).is_ok());
    run_turn_text(&mut engine, &session_id, "go").await;
    let calls = provider.calls();
    assert_eq!(calls[0].model, "test-model");
    assert!(calls[0].tools.iter().any(|tool| tool.name == "write_file"));
}

#[test]
fn queued_messages_update_reorder_and_take_survive_reload() {
    let cwd = temp_dir("queue-reload-cwd");
    let dir = temp_dir("queue-reload");
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(
        Scripted::new(vec![]),
        registry(),
        store.clone(),
        "test-model".into(),
    )
    .with_config(ConfigState::default());
    let mut engine = engine;
    let session_id = engine.new_session(&cwd).unwrap();
    let a = engine.enqueue(&session_id, "first").unwrap();
    let b = engine.enqueue(&session_id, "second").unwrap();
    let c = engine.enqueue(&session_id, "third").unwrap();
    let updated = engine
        .update_queued(&session_id, &b.id, "second edited")
        .unwrap();
    assert_eq!(updated.content, "second edited");
    assert!(engine.update_queued(&session_id, &b.id, "  ").is_err());
    assert!(engine.update_queued(&session_id, "missing", "x").is_err());
    let order = vec![c.id.clone(), a.id.clone(), b.id.clone()];
    let reordered = engine.reorder_queued(&session_id, &order).unwrap();
    assert_eq!(
        reordered
            .iter()
            .map(|item| item.id.clone())
            .collect::<Vec<_>>(),
        order
    );
    assert!(
        engine
            .reorder_queued(&session_id, std::slice::from_ref(&a.id))
            .is_err()
    );
    let taken = engine.take_queued(&session_id, &c.id).unwrap();
    assert_eq!(taken.content, "third");
    assert!(engine.take_queued(&session_id, &c.id).is_err());
    let loaded = store.load(&session_id).unwrap();
    assert_eq!(
        loaded
            .queue
            .iter()
            .map(|item| (item.id.clone(), item.content.clone()))
            .collect::<Vec<_>>(),
        vec![
            (a.id.clone(), "first".to_string()),
            (b.id.clone(), "second edited".to_string()),
        ]
    );
}
