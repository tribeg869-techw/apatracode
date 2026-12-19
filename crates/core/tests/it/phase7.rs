use std::fs;

use apatracode_protocol::TurnEvent;

use apatracode_core::backup::{
    RestoreMode, decode_chat, decrypt_backup, encode_chat, encrypt_backup, export_chat,
    export_settings, restore_chat, restore_settings,
};

use super::engine_helpers::*;

#[test]
fn chat_backup_round_trip_preview_restore_modes_and_validation() {
    let source_sessions = temp_dir("backup-sessions");
    fs::write(source_sessions.join("s1.jsonl"), "{\"type\":\"session\"}\n").unwrap();
    fs::write(source_sessions.join("s2.jsonl"), "{}\n").unwrap();
    fs::write(source_sessions.join("notes.txt"), "ignored").unwrap();
    let cwd = temp_dir("backup-cwd");
    fs::create_dir_all(cwd.join(".apatracode/memory")).unwrap();
    fs::write(cwd.join(".apatracode/memory.md"), "- core\n").unwrap();
    fs::write(cwd.join(".apatracode/memory/style.md"), "- style\n").unwrap();

    let backup = export_chat(&source_sessions, Some(&cwd)).unwrap();
    assert_eq!(backup.sessions.len(), 2);
    assert_eq!(backup.memories.len(), 2);
    let encoded = encode_chat(&backup).unwrap();
    let decoded = decode_chat(&encoded).unwrap();
    assert_eq!(decoded, backup);

    let target_store = temp_dir("backup-target-sessions");
    let target_cwd = temp_dir("backup-target-cwd");
    let report = restore_chat(
        &decoded,
        &target_store,
        Some(&target_cwd),
        RestoreMode::Skip,
    )
    .unwrap();
    assert_eq!((report.added, report.renamed, report.skipped), (4, 0, 0));
    assert_eq!(
        fs::read_to_string(target_store.join("s1.jsonl")).unwrap(),
        "{\"type\":\"session\"}\n"
    );
    assert_eq!(
        fs::read_to_string(target_cwd.join(".apatracode/memory/style.md")).unwrap(),
        "- style\n"
    );

    fs::write(target_store.join("s1.jsonl"), "local edit\n").unwrap();
    let report = restore_chat(
        &decoded,
        &target_store,
        Some(&target_cwd),
        RestoreMode::Skip,
    )
    .unwrap();
    assert_eq!(report.skipped, 4);
    assert_eq!(report.added, 0);
    assert_eq!(
        fs::read_to_string(target_store.join("s1.jsonl")).unwrap(),
        "local edit\n"
    );

    let report = restore_chat(
        &decoded,
        &target_store,
        Some(&target_cwd),
        RestoreMode::KeepBoth,
    )
    .unwrap();
    assert_eq!(report.renamed, 4);
    assert!(target_store.join("s1-restored.jsonl").exists());
    assert!(target_store.join("s2-restored.jsonl").exists());
    assert_eq!(
        fs::read_to_string(target_store.join("s1.jsonl")).unwrap(),
        "local edit\n"
    );
    assert_eq!(
        fs::read_to_string(target_store.join("s1-restored.jsonl")).unwrap(),
        "{\"type\":\"session\"}\n"
    );
    assert!(target_cwd.join(".apatracode/memory-restored.md").exists());

    assert!(decode_chat("not json").is_err());
    let wrong_version = encoded.replace("\"version\": 1", "\"version\": 99");
    assert!(decode_chat(&wrong_version).unwrap_err().contains("version"));
    let unsafe_archive = serde_json::json!({
        "version": 1,
        "sessions": [{"name": "../escape.jsonl", "content": "x"}],
        "memories": []
    })
    .to_string();
    assert!(decode_chat(&unsafe_archive).unwrap_err().contains("unsafe"));
    assert_eq!(RestoreMode::parse("keep_both"), Some(RestoreMode::KeepBoth));
    assert!(RestoreMode::parse("other").is_none());
}

#[test]
fn encrypted_settings_backup_round_trip_and_password_checks() {
    let dir = temp_dir("backup-settings");
    fs::write(
        dir.join("config.jsonc"),
        "{ \"defaultModel\": \"openai:m\" }",
    )
    .unwrap();
    fs::write(
        dir.join("credentials.json"),
        "{\"keys\":{\"openai\":\"sk-backup-secret\"}}",
    )
    .unwrap();
    assert!(
        export_settings(&dir, false, "short")
            .unwrap_err()
            .contains("at least 6")
    );
    let archive = export_settings(&dir, false, "secret1").unwrap();
    assert!(!archive.contains("sk-backup-secret"));
    assert!(!archive.contains("defaultModel"));
    assert!(
        decrypt_backup(&archive, "wrongpw1")
            .unwrap_err()
            .contains("wrong password")
    );
    assert!(
        decrypt_backup("nope", "secret1")
            .unwrap_err()
            .contains("not a valid encrypted backup")
    );

    let target = temp_dir("backup-settings-in");
    let report = restore_settings(&archive, &target, "secret1", RestoreMode::Skip).unwrap();
    assert_eq!(report.added, 1);
    assert!(target.join("config.jsonc").exists());
    assert!(!target.join("credentials.json").exists());

    let archive = export_settings(&dir, true, "secret1").unwrap();
    let secrets_target = temp_dir("backup-settings-secrets");
    let report = restore_settings(&archive, &secrets_target, "secret1", RestoreMode::Skip).unwrap();
    assert_eq!(report.added, 2);
    assert!(
        fs::read_to_string(secrets_target.join("credentials.json"))
            .unwrap()
            .contains("sk-backup-secret")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(secrets_target.join("credentials.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    fs::write(secrets_target.join("config.jsonc"), "local").unwrap();
    let report = restore_settings(&archive, &secrets_target, "secret1", RestoreMode::Skip).unwrap();
    assert!(report.skipped >= 1);
    assert_eq!(
        fs::read_to_string(secrets_target.join("config.jsonc")).unwrap(),
        "local"
    );
    let report =
        restore_settings(&archive, &secrets_target, "secret1", RestoreMode::KeepBoth).unwrap();
    assert!(report.renamed >= 1);
    assert!(secrets_target.join("config-restored.jsonc").exists());

    let bogus = encrypt_backup(
        &serde_json::json!({"version": 1, "files": [{"name": "../x", "content": "x"}]}).to_string(),
        "secret1",
    )
    .unwrap();
    assert!(
        restore_settings(&bogus, &secrets_target, "secret1", RestoreMode::Skip)
            .unwrap_err()
            .contains("unexpected file")
    );
}

#[tokio::test]
async fn plugin_hooks_require_enable_flag_and_approval() {
    use apatracode_config::PermissionPreset;
    use apatracode_protocol::ApprovalDecision;

    let workspace = temp_dir("hooks-ws");
    let plugin = workspace.join(".apatracode/plugins/hooked");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.json"),
        r#"{"name":"hooked","hooks":[
            {"event":"before_turn","command":"echo before-ok"},
            {"event":"after_turn","command":"echo after > marker.txt"}
        ]}"#,
    )
    .unwrap();

    // Disabled by default: no hook runs and no marker file appears.
    let provider = Scripted::new(vec![text_reply("hi")]);
    let approver = RecordingApprover::new(vec![
        ApprovalDecision::AllowOnce,
        ApprovalDecision::AllowOnce,
    ]);
    let (engine, _store) = make_engine_approver(provider, "hooks-disabled", approver.clone());
    let mut engine = engine;
    let session_id = engine.new_session(&workspace).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, TurnEvent::Hook { .. }))
    );
    assert!(!workspace.join("marker.txt").exists());
    assert!(approver.requests().is_empty());

    // Enabled under Forge: both hooks ask for approval and then run in order.
    let provider = Scripted::new(vec![text_reply("hi")]);
    let approver = RecordingApprover::new(vec![
        ApprovalDecision::AllowOnce,
        ApprovalDecision::AllowOnce,
    ]);
    let (engine, _store) = make_engine_approver(provider, "hooks-enabled", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Forge;
    engine.config_state_mut().config.plugins.hooks_enabled = true;
    let session_id = engine.new_session(&workspace).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    let hooks: Vec<&TurnEvent> = events
        .iter()
        .filter(|event| matches!(event, TurnEvent::Hook { .. }))
        .collect();
    assert_eq!(hooks.len(), 2, "{events:?}");
    match hooks[0] {
        TurnEvent::Hook {
            plugin,
            event,
            ok,
            output,
        } => {
            assert_eq!(plugin, "hooked");
            assert_eq!(event, "before_turn");
            assert!(*ok, "{output}");
            assert!(output.contains("before-ok"), "{output}");
        }
        other => panic!("unexpected: {other:?}"),
    }
    match hooks[1] {
        TurnEvent::Hook { event, ok, .. } => {
            assert_eq!(event, "after_turn");
            assert!(*ok);
        }
        other => panic!("unexpected: {other:?}"),
    }
    assert!(workspace.join("marker.txt").exists());
    assert_eq!(approver.requests().len(), 2);
    assert!(
        approver.requests()[0].summary.contains("hooked")
            && approver.requests()[0].risk == "execute"
    );

    // Denied hooks do not execute the command.
    let denied_marker = workspace.join("denied.txt");
    let plugin = workspace.join(".apatracode/plugins/denied");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.json"),
        r#"{"name":"denied","hooks":[
            {"event":"before_turn","command":"echo nope > denied.txt"}
        ]}"#,
    )
    .unwrap();
    let provider = Scripted::new(vec![text_reply("hi")]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::Deny]);
    let (engine, _store) = make_engine_approver(provider, "hooks-denied", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.plugins.hooks_enabled = true;
    let session_id = engine.new_session(&workspace).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::Hook { plugin, ok: false, output, .. }
                if plugin == "denied" && output.contains("denied")
        )),
        "{events:?}"
    );
    assert!(!denied_marker.exists());

    // Blaze runs enabled hooks without prompting.
    let provider = Scripted::new(vec![text_reply("hi")]);
    let approver = RecordingApprover::new(vec![]);
    let (engine, _store) = make_engine_approver(provider, "hooks-blaze", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Blaze;
    engine.config_state_mut().config.plugins.hooks_enabled = true;
    let session_id = engine.new_session(&workspace).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::Hook { plugin, event, ok: true, .. } if plugin == "hooked" && event == "before_turn"
    )), "{events:?}");
    assert!(approver.requests().is_empty());
}

#[tokio::test]
async fn plugin_shell_commands_require_enable_flag_and_approval() {
    use apatracode_config::PermissionPreset;
    use apatracode_protocol::ApprovalDecision;

    let workspace = temp_dir("plugin-cmd-ws");
    let plugin = workspace.join(".apatracode/plugins/cmdkit");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.json"),
        r#"{"name":"cmdkit","commands":[
            {"name":"write","shell":"echo $ARGUMENTS > cmd.txt"},
            {"name":"say","prompt":"Say $ARGUMENTS"}
        ]}"#,
    )
    .unwrap();

    let provider = Scripted::new(vec![]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let (engine, _store) = make_engine_approver(provider, "cmd-disabled", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Forge;
    let error = engine
        .run_plugin_command("s1", &workspace, "write", "hello")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("disabled"), "{error}");

    engine.config_state_mut().config.plugins.hooks_enabled = true;
    let (ok, output) = engine
        .run_plugin_command("s1", &workspace, "write", "hello")
        .await
        .unwrap();
    assert!(ok, "{output}");
    assert!(workspace.join("cmd.txt").exists());
    assert_eq!(approver.requests().len(), 1);
    assert!(approver.requests()[0].summary.contains("cmdkit"));
    let error = engine
        .run_plugin_command("s1", &workspace, "say", "hi")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not an executable"), "{error}");
    assert!(
        engine
            .run_plugin_command("s1", &workspace, "missing", "")
            .await
            .is_err()
    );

    let provider = Scripted::new(vec![]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::Deny]);
    let (engine, _store) = make_engine_approver(provider, "cmd-denied", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.plugins.hooks_enabled = true;
    let (ok, output) = engine
        .run_plugin_command("s1", &workspace, "write", "nope")
        .await
        .unwrap();
    assert!(!ok);
    assert!(output.contains("denied"), "{output}");

    // Blaze runs executable commands without prompting.
    let provider = Scripted::new(vec![]);
    let approver = RecordingApprover::new(vec![]);
    let (engine, _store) = make_engine_approver(provider, "cmd-blaze", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Blaze;
    engine.config_state_mut().config.plugins.hooks_enabled = true;
    let (ok, _) = engine
        .run_plugin_command("s1", &workspace, "write", "auto")
        .await
        .unwrap();
    assert!(ok);
    assert!(approver.requests().is_empty());
    assert_eq!(
        std::fs::read_to_string(workspace.join("cmd.txt"))
            .unwrap()
            .trim(),
        "auto"
    );
}
