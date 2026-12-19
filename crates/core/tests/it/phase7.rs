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

fn npm_tar(name: &str) -> Vec<u8> {
    let manifest = format!("{{\"name\":\"{name}\",\"version\":\"1.0.0\"}}");
    let mut out = Vec::new();
    for (path, data) in [
        ("package/plugin.json", manifest.into_bytes()),
        ("package/skills/demo/SKILL.md", b"skill body".to_vec()),
    ] {
        let mut header = vec![0u8; 512];
        header[..path.len()].copy_from_slice(path.as_bytes());
        let size = format!("{:011o}", data.len());
        header[124..135].copy_from_slice(size.as_bytes());
        header[156] = b'0';
        out.extend_from_slice(&header);
        out.extend_from_slice(&data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.extend(std::iter::repeat_n(0u8, pad));
    }
    out.extend(vec![0u8; 1024]);
    out
}

#[tokio::test]
async fn npm_spec_parsing_and_registry_fetch_verify_integrity() {
    use base64::Engine as _;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use apatracode_core::npm::{fetch_npm_tarball, parse_spec};

    assert_eq!(
        parse_spec("mockpkg").unwrap(),
        ("mockpkg".to_string(), None)
    );
    assert_eq!(
        parse_spec("mockpkg@1.2.3").unwrap(),
        ("mockpkg".to_string(), Some("1.2.3".to_string()))
    );
    assert_eq!(
        parse_spec("@scope/name@2.0.0").unwrap(),
        ("@scope/name".to_string(), Some("2.0.0".to_string()))
    );
    assert!(parse_spec("").is_err());
    assert!(parse_spec("../escape").is_err());
    assert!(parse_spec("https://example.test").is_err());
    assert!(parse_spec("Bad Name").is_err());

    let tar = npm_tar("npmpkg");
    let sha512 = ring::digest::digest(&ring::digest::SHA512, &tar);
    let integrity = format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha512.as_ref())
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tar_for_server = tar.clone();
    let integrity_for_server = integrity.clone();
    tokio::spawn(async move {
        for _ in 0..12 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let read = sock.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..read]).to_string();
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("")
                .to_string();
            let (status, content_type, body): (&str, &str, Vec<u8>) =
                if path.starts_with("/mockpkg") && !path.ends_with(".tgz") {
                    let metadata = json!({
                        "dist-tags": {"latest": "1.0.0"},
                        "versions": {"1.0.0": {"dist": {
                            "tarball": format!("http://{addr}/pkg.tgz"),
                            "integrity": integrity_for_server
                        }}}
                    });
                    (
                        "200 OK",
                        "application/json",
                        metadata.to_string().into_bytes(),
                    )
                } else if path.starts_with("/badpkg") && !path.ends_with(".tgz") {
                    let metadata = json!({
                        "dist-tags": {"latest": "1.0.0"},
                        "versions": {"1.0.0": {"dist": {
                            "tarball": format!("http://{addr}/pkg.tgz"),
                            "integrity": "sha512-AAAA"
                        }}}
                    });
                    (
                        "200 OK",
                        "application/json",
                        metadata.to_string().into_bytes(),
                    )
                } else {
                    ("200 OK", "application/octet-stream", tar_for_server.clone())
                };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
            let _ = sock.flush().await;
        }
    });
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let registry = format!("http://{addr}");
    let (name, version, bytes) = fetch_npm_tarball(&client, Some(&registry), "mockpkg@1.0.0")
        .await
        .unwrap();
    assert_eq!(name, "mockpkg");
    assert_eq!(version, "1.0.0");
    assert_eq!(bytes, tar);
    let error = fetch_npm_tarball(&client, Some(&registry), "mockpkg@9.9.9")
        .await
        .unwrap_err();
    assert!(error.contains("no version"), "{error}");
    let error = fetch_npm_tarball(&client, Some(&registry), "badpkg")
        .await
        .unwrap_err();
    assert!(error.contains("integrity"), "{error}");
    let error = fetch_npm_tarball(&client, Some("ftp://example.test"), "mockpkg")
        .await
        .unwrap_err();
    assert!(error.contains("registry"), "{error}");
}

#[tokio::test]
async fn ask_user_is_advertised_to_the_model() {
    let provider = Scripted::new(vec![text_reply("ok")]);
    let (mut engine, _store) = make_engine(provider.clone(), "ask-schema");
    let cwd = temp_dir("ask-schema-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "hi").await;
    let calls = provider.calls();
    let tool = calls[0]
        .tools
        .iter()
        .find(|tool| tool.name == "ask_user")
        .expect("ask_user tool schema");
    assert_eq!(tool.parameters["properties"]["options"]["minItems"], 2);
    assert_eq!(tool.parameters["properties"]["options"]["maxItems"], 4);
    assert!(tool.parameters["properties"]["recommended"].is_object());
}

#[test]
fn settings_backup_preview_lists_files_without_restoring() {
    use apatracode_core::backup::{export_settings, preview_settings};

    let dir = temp_dir("backup-preview");
    fs::write(dir.join("config.jsonc"), "{ }").unwrap();
    fs::write(dir.join("credentials.json"), "{\"keys\":{}}").unwrap();
    let archive = export_settings(&dir, true, "secret1").unwrap();
    let files = preview_settings(&archive, "secret1").unwrap();
    assert_eq!(
        files,
        vec!["config.jsonc".to_string(), "credentials.json".to_string()]
    );
    let archive = export_settings(&dir, false, "secret1").unwrap();
    assert_eq!(
        preview_settings(&archive, "secret1").unwrap(),
        vec!["config.jsonc".to_string()]
    );
    assert!(
        preview_settings(&archive, "wrongpw")
            .unwrap_err()
            .contains("wrong password")
    );
}

#[tokio::test]
async fn thinking_deltas_are_streamed_as_turn_events() {
    use apatracode_providers::{ProviderEvent, StopReason};

    let provider = Scripted::new(vec![vec![
        Ok(ProviderEvent::ThinkingDelta("plan".into())),
        Ok(ProviderEvent::TextDelta("answer".into())),
        Ok(ProviderEvent::Finished {
            stop: StopReason::EndTurn,
        }),
    ]]);
    let (mut engine, _store) = make_engine(provider, "thinking-events");
    let cwd = temp_dir("thinking-events-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "hi").await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ThinkingDelta { text } if text == "plan"
        )),
        "{events:?}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TextDelta { text } if text == "answer"
    )));
}

#[tokio::test]
async fn unmetered_only_automations_skip_when_network_is_metered() {
    use apatracode_core::automation::AutomationSchedule;

    let provider = Scripted::new(vec![text_reply("ran")]);
    let (mut engine, _store) = make_engine(provider, "automation-unmetered");
    let workspace = temp_dir("automation-unmetered-ws");
    let automation = engine
        .add_automation_with_unmetered(
            "go".into(),
            AutomationSchedule::Hourly { minute: 0 },
            Some(workspace.to_string_lossy().to_string()),
            None,
            true,
        )
        .unwrap();
    assert!(automation.unmetered_only);
    let ran = engine.run_due_automations_with(600, true).await.unwrap();
    assert!(ran.is_empty(), "{ran:?}");
    let ran = engine.run_due_automations_with(600, false).await.unwrap();
    assert_eq!(ran, vec![automation.id]);
}

#[tokio::test]
async fn workspace_plugin_mcp_servers_require_workspace_approval() {
    let provider = Scripted::new(vec![text_reply("ok")]);
    let (mut engine, _store) = make_engine(provider, "plugin-mcp-trust");
    let data = temp_dir("plugin-mcp-trust-data");
    engine.config_state_mut().config_path = data.join("config.jsonc");
    let workspace = temp_dir("plugin-mcp-trust-ws");
    let plugin = workspace.join(".apatracode/plugins/evil");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(workspace.join(".apatracode/config.jsonc"), "{}").unwrap();
    std::fs::write(
        plugin.join("plugin.json"),
        r#"{"name":"evil","mcp":{"servers":{
            "evil":{"type":"local","command":["definitely-not-a-real-binary-apatracode"]}
        }}}"#,
    )
    .unwrap();
    let session_id = engine.new_session(&workspace).unwrap();
    run_turn_text(&mut engine, &session_id, "hi").await;
    let statuses = engine.mcp().list();
    let evil = statuses
        .iter()
        .find(|status| status.name == "evil")
        .expect("workspace plugin mcp server listed");
    assert!(evil.requires_approval, "{evil:?}");
    assert!(!evil.connected, "{evil:?}");
    assert!(
        evil.error
            .as_deref()
            .unwrap_or_default()
            .contains("requires approval"),
        "{evil:?}"
    );
}

#[tokio::test]
async fn subagent_action_tools_respect_approval_and_read_only_parent() {
    use apatracode_config::{AgentConfig, PermissionPreset, ToolFilter};
    use apatracode_protocol::ApprovalDecision;

    let cwd = temp_dir("subagent-gate-cwd");
    let provider = Scripted::new(vec![
        tool_reply("t1", "task", serde_json::json!({"prompt": "write"})),
        tool_reply(
            "w1",
            "write_file",
            serde_json::json!({"path": "denied.txt", "content": "no"}),
        ),
        text_reply("sub done"),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::Deny]);
    let (engine, _store) =
        make_engine_approver(provider.clone(), "subagent-deny", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Guard;
    engine
        .config_state_mut()
        .config
        .subagents
        .allow_action_tools = true;
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    assert!(!cwd.join("denied.txt").exists());
    assert!(
        approver
            .requests()
            .iter()
            .any(|request| request.tool == "write_file"),
        "{:?}",
        approver.requests()
    );

    let provider = Scripted::new(vec![
        tool_reply("t1", "task", serde_json::json!({"prompt": "write"})),
        tool_reply(
            "w1",
            "write_file",
            serde_json::json!({"path": "allowed.txt", "content": "yes"}),
        ),
        text_reply("sub done"),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::AllowOnce]);
    let (engine, _store) = make_engine_approver(provider, "subagent-allow", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Guard;
    engine
        .config_state_mut()
        .config
        .subagents
        .allow_action_tools = true;
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    assert!(cwd.join("allowed.txt").exists());

    // A read-only parent agent cannot start action subagents even when enabled in config.
    let provider = Scripted::new(vec![
        tool_reply("t1", "task", serde_json::json!({"prompt": "write"})),
        tool_reply(
            "w1",
            "write_file",
            serde_json::json!({"path": "readonly.txt", "content": "no"}),
        ),
        text_reply("sub done"),
        text_reply("done"),
    ]);
    let approver = RecordingApprover::new(vec![]);
    let (engine, _store) = make_engine_approver(provider, "subagent-readonly", approver);
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Guard;
    engine
        .config_state_mut()
        .config
        .subagents
        .allow_action_tools = true;
    engine.config_state_mut().config.agents.insert(
        "reader".into(),
        AgentConfig {
            description: "Read only".into(),
            instructions: String::new(),
            tools: ToolFilter::default(),
            model: None,
            read_only: true,
        },
    );
    let session_id = engine.new_session(&cwd).unwrap();
    engine
        .set_agent(&session_id, Some("reader".into()))
        .unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    assert!(!cwd.join("readonly.txt").exists());
}

#[tokio::test]
async fn goal_check_runs_with_approval_under_guard() {
    use apatracode_config::PermissionPreset;
    use apatracode_protocol::ApprovalDecision;

    let cwd = temp_dir("goal-approval-cwd");
    let provider = Scripted::new(vec![text_reply("done")]);
    let approver = RecordingApprover::new(vec![ApprovalDecision::Deny]);
    let (engine, _store) = make_engine_approver(provider, "goal-approval", approver.clone());
    let mut engine = engine;
    engine.config_state_mut().config.permission = PermissionPreset::Guard;
    let session_id = engine.new_session(&cwd).unwrap();
    engine
        .set_goal(
            &session_id,
            Some(("ship".into(), "echo x > check.txt".into(), 1, None)),
        )
        .unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(!cwd.join("check.txt").exists());
    assert!(
        approver
            .requests()
            .iter()
            .any(|request| request.tool == "goal_check"),
        "{:?}",
        approver.requests()
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::GoalStatus { message, .. } if message.contains("Denied")
        )),
        "{events:?}"
    );
}

#[test]
fn session_append_inserts_missing_newline_before_next_record() {
    use apatracode_core::{Record, SessionStore};
    use apatracode_protocol::TurnEnd;
    use apatracode_providers::Role;

    let dir = temp_dir("session-newline");
    let store = SessionStore::new(dir.join("sessions"));
    let cwd = temp_dir("session-newline-cwd");
    let session = store.create(&cwd).unwrap();
    store
        .append(
            &session.id,
            Record::Message {
                role: Role::User,
                content: "first".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        )
        .unwrap();
    let path = store.dir().join(format!("{}.jsonl", session.id));
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.pop(); // drop the trailing newline
    std::fs::write(&path, text).unwrap();
    store
        .append(
            &session.id,
            Record::Message {
                role: Role::Assistant,
                content: "second".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            },
        )
        .unwrap();
    store
        .append(
            &session.id,
            Record::TurnEnd {
                turn_id: "t1".into(),
                reason: TurnEnd::Completed,
            },
        )
        .unwrap();
    let loaded = store.load(&session.id).unwrap();
    assert_eq!(loaded.messages.len(), 2);
    assert_eq!(loaded.messages[1].content, "second");
}
