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
        &TurnEvent::TurnFinished {
            reason: TurnEnd::Completed,
        },
        2_500,
    );

    assert_eq!(timeline.running_since_ms, None);
    match &timeline.cards[0] {
        Card::User { text } => assert_eq!(text, "hello"),
        other => panic!("{other:?}"),
    }
    match &timeline.cards[1] {
        Card::Assistant {
            text,
            steps,
            elapsed_ms,
        } => {
            assert_eq!(text, "Hello");
            assert_eq!(*steps, 1);
            assert_eq!(*elapsed_ms, Some(1_500));
        }
        other => panic!("{other:?}"),
    }
    match &timeline.cards[2] {
        Card::Tool {
            tool,
            preview,
            ok,
            output,
            ..
        } => {
            assert_eq!(tool, "run_command");
            assert_eq!(preview, "echo hi");
            assert_eq!(*ok, Some(true));
            assert_eq!(output.as_deref(), Some("exit code: 0"));
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(timeline.cards.last(), Some(Card::Notice { text }) if text.contains("Completed"))
    );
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
    assert_eq!(
        files.entries,
        vec!["a.txt".to_string(), "sub/b.txt".to_string()]
    );
    files.set_preview("a.txt", "hello");
    assert_eq!(
        files.preview.as_ref().map(|p| p.path.as_str()),
        Some("a.txt")
    );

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

#[test]
fn settings_apply_config_lists_providers_and_servers() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "defaultModel": "local:m1",
        "permission": "guard",
        "language": "id",
        "compaction": {"auto": true, "triggerPercent": 70, "keepTokens": 9000},
        "providers": {
            "local": {"name": "Local", "service": "openai-compatible", "baseUrl": "http://x", "models": [{"id": "m1"}]}
        },
        "hasKey": {"local": true},
        "mcp": {"servers": {"docs": {"type": "local", "command": ["npx", "docs"], "disabled": false}}}
    }));
    assert_eq!(settings.default_model, "local:m1");
    assert_eq!(settings.permission, "guard");
    assert_eq!(settings.language, "id");
    assert_eq!(settings.trigger_percent, 70);
    assert_eq!(settings.providers.len(), 1);
    assert!(settings.providers[0].has_key);
    assert_eq!(settings.providers[0].models, vec!["m1"]);
    assert_eq!(settings.servers[0].target, "npx docs");
}

#[test]
fn settings_provider_form_add_edit_and_patch() {
    let mut settings = SettingsState::default();
    settings.open_provider_form();
    let form = settings.provider_form.as_mut().unwrap();
    form.id = "local".into();
    form.name = "Local".into();
    form.base_url = "http://127.0.0.1:8080/v1".into();
    form.api_key = "sk-test".into();
    let patch = settings.save_provider_form().expect("patch");
    assert_eq!(patch["providers"]["local"]["service"], "openai-compatible");
    assert_eq!(patch["providers"]["local"]["apiKey"], "sk-test");
    assert!(settings.provider_form.is_none());

    settings.apply_config(&json!({
        "providers": {"local": {"name": "Local", "service": "openai-compatible", "baseUrl": "http://x", "models": []}},
        "hasKey": {"local": true}
    }));
    settings.edit_provider("local");
    let form = settings.provider_form.as_mut().unwrap();
    assert_eq!(form.original_id.as_deref(), Some("local"));
    form.api_key.clear();
    let patch = settings.save_provider_form().unwrap();
    assert!(patch["providers"]["local"].get("apiKey").is_none());
}

#[test]
fn settings_server_form_and_test_result() {
    let mut settings = SettingsState::default();
    settings.open_server_form();
    let form = settings.server_form.as_mut().unwrap();
    form.name = "docs".into();
    form.local = true;
    form.command = "npx -y docs".into();
    let (name, config) = settings.save_server_form().expect("server");
    assert_eq!(name, "docs");
    assert_eq!(config["type"], "local");
    assert_eq!(config["command"][0], "npx");

    settings.set_test_result(true, "ok");
    assert!(settings.test_result.as_ref().unwrap().ok);

    settings.open_server_form();
    let form = settings.server_form.as_mut().unwrap();
    form.name = "remote".into();
    form.local = false;
    form.url = "https://example.com/mcp".into();
    form.headers = "Authorization: Bearer x".into();
    let (_, config) = settings.save_server_form().unwrap();
    assert_eq!(config["type"], "remote");
    assert_eq!(config["headers"]["Authorization"], "Bearer x");
}

#[test]
fn settings_mcp_status_merges_into_rows() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "mcp": {"servers": {"docs": {"type": "remote", "url": "https://example.com/mcp"}}}
    }));
    settings.apply_mcp_status(&json!([{"name": "docs", "connected": true, "tool_count": 3}]));
    assert!(settings.servers[0].connected);
    assert_eq!(settings.servers[0].tool_count, 3);
}

#[test]
fn settings_edit_server_preserves_headers_environment_and_disabled() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "mcp": {"servers": {
            "remote": {
                "type": "remote",
                "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer x"},
                "disabled": true
            },
            "local": {
                "type": "local",
                "command": ["npx", "docs"],
                "environment": {"LOG": "info"},
                "disabled": false
            }
        }}
    }));
    settings.edit_server("remote");
    let form = settings.server_form.as_ref().unwrap();
    assert!(form.disabled);
    assert_eq!(form.headers, "Authorization: Bearer x");
    let (_, config) = settings.save_server_form().unwrap();
    assert_eq!(config["headers"]["Authorization"], "Bearer x");
    assert_eq!(config["disabled"], true);

    settings.edit_server("local");
    let form = settings.server_form.as_ref().unwrap();
    assert_eq!(form.environment, "LOG=info");
    let (_, config) = settings.save_server_form().unwrap();
    assert_eq!(config["environment"]["LOG"], "info");
    assert_eq!(config["disabled"], false);
}

#[test]
fn settings_provider_models_default_remove_test_and_compaction() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "defaultModel": "local:a",
        "compaction": {"auto": true, "triggerPercent": 80, "keepTokens": 15000},
        "providers": {
            "local": {
                "name": "Local",
                "service": "openai-compatible",
                "baseUrl": "http://x",
                "models": [{"id": "a"}, {"id": "b"}]
            },
            "other": {
                "name": "Other",
                "service": "anthropic",
                "baseUrl": "https://api.anthropic.com",
                "models": [{"id": "c", "contextWindow": 200000}]
            }
        },
        "hasKey": {"other": true}
    }));

    settings.edit_provider("local");
    let form = settings.provider_form.as_ref().unwrap();
    assert_eq!(form.models, "a, b");
    let patch = settings.save_provider_form().unwrap();
    assert_eq!(patch["providers"]["local"]["models"][1]["id"], "b");

    assert_eq!(
        settings.test_target("local"),
        Some(("local".into(), "a".into()))
    );
    let patch = settings.set_default_patch("other").unwrap();
    assert_eq!(patch["defaultModel"], "other:c");
    assert_eq!(settings.default_model, "other:c");
    assert_eq!(
        settings.test_target("other"),
        Some(("other".into(), "c".into()))
    );

    let patch = settings.remove_provider_patch("local");
    assert!(patch["providers"]["local"].is_null());

    settings.compact_auto = false;
    settings.trigger_percent = 70;
    settings.keep_tokens = 9000;
    let patch = settings.compaction_patch();
    assert_eq!(patch["compaction"]["auto"], false);
    assert_eq!(patch["compaction"]["triggerPercent"], 70);
    assert_eq!(patch["compaction"]["keepTokens"], 9000);
}

#[test]
fn sidebar_groups_active_and_finished_and_filters_projects() {
    let mut sidebar = SidebarState::default();
    sidebar.apply_sessions(&json!({
        "sessions": [
            {"session_id": "a", "cwd": "/one", "updated_at": 3, "preview": "alpha"},
            {"session_id": "b", "cwd": "/two", "updated_at": 2, "preview": "beta"},
            {"session_id": "c", "cwd": "/one", "updated_at": 1, "preview": "gamma"}
        ]
    }));
    sidebar.set_active(Some("a".into()));
    let (active, finished) = sidebar.groups();
    assert_eq!(
        active.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["a"]
    );
    assert_eq!(
        finished.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["b", "c"]
    );
    assert_eq!(sidebar.projects(), vec!["/one", "/two"]);
    sidebar.project_filter = Some("/one".into());
    let (active, finished) = sidebar.groups();
    assert_eq!(
        active.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["a"]
    );
    assert_eq!(
        finished.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["c"]
    );
    sidebar.filter = "gam".into();
    assert_eq!(sidebar.visible().len(), 1);
}

#[test]
fn settings_edit_provider_preserves_model_context_windows() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "providers": {
            "local": {
                "name": "Local",
                "service": "openai-compatible",
                "baseUrl": "http://x",
                "models": [
                    {"id": "a", "contextWindow": 64000},
                    {"id": "b"}
                ]
            }
        },
        "hasKey": {"local": false}
    }));
    assert_eq!(
        settings.providers[0].context_windows,
        vec![("a".to_string(), 64000)]
    );
    settings.edit_provider("local");
    let form = settings.provider_form.as_ref().unwrap();
    assert_eq!(form.models, "a=64000, b");
    let patch = settings.save_provider_form().unwrap();
    assert_eq!(
        patch["providers"]["local"]["models"][0]["contextWindow"],
        64000
    );
    assert!(
        patch["providers"]["local"]["models"][1]
            .get("contextWindow")
            .is_none()
    );
}

#[test]
fn files_tree_rows_show_dirs_and_collapse() {
    let mut files = FilesState::default();
    files.set_listing(
        "src/a.rs\nsrc/b.rs\nREADME.md\nnested/deep/c.rs\n… truncated (showing 500 of 600 files)",
    );
    let rows = files.visible_rows();
    assert!(
        matches!(&rows[0], TreeRow::Dir { path, expanded: true, depth: 0, .. } if path == "nested")
    );
    assert!(
        matches!(&rows[1], TreeRow::Dir { path, expanded: true, depth: 1, .. } if path == "nested/deep")
    );
    assert!(matches!(&rows[2], TreeRow::File { path, depth: 2, .. } if path == "nested/deep/c.rs"));
    assert!(matches!(&rows[3], TreeRow::Dir { path, .. } if path == "src"));
    files.toggle_dir("src");
    let rows = files.visible_rows();
    assert!(
        rows.iter()
            .any(|row| matches!(row, TreeRow::Dir { path, expanded: false, .. } if path == "src"))
    );
    assert!(
        !rows
            .iter()
            .any(|row| matches!(row, TreeRow::File { path, .. } if path.starts_with("src/")))
    );
    assert_eq!(files.entries.len(), 4);
}

#[test]
fn find_hits_are_grouped_by_file_in_order() {
    let mut find = FindState::default();
    find.set_results("src/b.rs:2: beta\nsrc/a.rs:1: alpha\nsrc/b.rs:9: beta two");
    let grouped = find.grouped();
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped[0].0, "src/b.rs");
    assert_eq!(grouped[0].1.len(), 2);
    assert_eq!(grouped[1].0, "src/a.rs");
    assert_eq!(grouped[1].1[0].line, 1);
}

#[test]
fn terminal_status_reads_exit_code_and_timeout() {
    let mut terminal = TerminalState::default();
    terminal.apply_event(&TurnEvent::ToolCall {
        call_id: "c1".into(),
        tool: "run_command".into(),
        arguments: json!({"command": "echo hi"}),
    });
    assert!(terminal.entries[0].status_label().is_none());
    terminal.apply_event(&TurnEvent::ToolResult {
        call_id: "c1".into(),
        ok: true,
        content: "hi\nexit code: 0".into(),
    });
    assert_eq!(
        terminal.entries[0].status_label().as_deref(),
        Some("exit code: 0")
    );
    terminal.apply_event(&TurnEvent::ToolCall {
        call_id: "c2".into(),
        tool: "run_command".into(),
        arguments: json!({"command": "sleep 100"}),
    });
    terminal.apply_event(&TurnEvent::ToolResult {
        call_id: "c2".into(),
        ok: false,
        content: "timed out after 1s".into(),
    });
    assert_eq!(
        terminal.entries[1].status_label().as_deref(),
        Some("timed out after 1s")
    );
}

#[test]
fn settings_provider_enabled_preserved_and_toggled() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "providers": {"local": {
            "name": "Local",
            "service": "openai-compatible",
            "baseUrl": "http://x",
            "enabled": false,
            "models": [{"id": "a", "contextWindow": 64000}]
        }},
        "hasKey": {"local": true}
    }));
    assert!(!settings.providers[0].enabled);
    settings.edit_provider("local");
    assert!(!settings.provider_form.as_ref().unwrap().enabled);
    assert_eq!(
        settings.save_provider_form().unwrap()["providers"]["local"]["enabled"],
        false
    );

    let patch = settings.toggle_provider_patch("local").unwrap();
    assert_eq!(patch["providers"]["local"]["enabled"], true);
    assert_eq!(
        patch["providers"]["local"]["models"][0]["contextWindow"],
        64000
    );
    assert_eq!(patch["providers"]["local"]["baseUrl"], "http://x");
    assert!(patch["providers"]["local"].get("apiKey").is_none());
}

#[test]
fn settings_apply_config_reads_theme() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({"theme": "light"}));
    assert_eq!(settings.theme, "light");
    let empty = SettingsState::default();
    assert_eq!(empty.theme, "");
    let mut defaulted = SettingsState::default();
    defaulted.apply_config(&json!({}));
    assert_eq!(defaulted.theme, "dark");
}

#[test]
fn settings_skills_apply_and_group_by_topic() {
    let mut settings = SettingsState::default();
    settings.apply_skills(&json!({
        "skills": [
            {"name": "zeta", "description": "Z", "topic": "Rust"},
            {"name": "alpha", "description": "A", "topic": "General"},
            {"name": "beta", "description": "B", "topic": "Rust"}
        ]
    }));
    assert_eq!(settings.skills.len(), 3);
    let groups = settings.skills_by_topic();
    assert_eq!(groups[0].0, "Rust");
    assert_eq!(groups[0].1.len(), 2);
    assert_eq!(groups[1].0, "General");
    assert_eq!(settings.tab, SettingsTab::Models);
    settings.tab = SettingsTab::Skills;
    assert_eq!(settings.tab, SettingsTab::Skills);
}

#[test]
fn skills_manager_search_filters_selection_and_editor() {
    let mut settings = SettingsState::default();
    settings.apply_skills(&json!({
        "skills": [
            {"name": "plan", "description": "Plan work", "topic": "Planning", "source": "bundled", "enabled": true, "files": []},
            {"name": "review", "description": "Review code", "topic": "Review", "source": "bundled", "enabled": true, "files": []},
            {"name": "demo", "description": "Local demo", "topic": "Review", "source": "workspace", "enabled": false, "files": ["references/a.md"]}
        ]
    }));
    assert_eq!(settings.skills.len(), 3);
    settings.skills_enabled_filter = SkillEnabledFilter::Enabled;
    assert_eq!(settings.visible_skills_by_topic().len(), 2);
    settings.skills_enabled_filter = SkillEnabledFilter::Disabled;
    let disabled = settings.visible_skills_by_topic();
    assert_eq!(disabled.len(), 1);
    assert_eq!(disabled[0].1[0].name, "demo");
    assert_eq!(disabled[0].1[0].files, vec!["references/a.md"]);

    settings.skills_enabled_filter = SkillEnabledFilter::All;
    settings.skills_source_filter = Some("workspace".into());
    assert_eq!(settings.visible_skills_by_topic()[0].1.len(), 1);
    settings.skills_source_filter = None;
    settings.skills_search = "code".into();
    assert_eq!(settings.visible_skills_by_topic()[0].1.len(), 1);

    settings.skills_search.clear();
    settings.select_all_visible_skills(true);
    assert_eq!(settings.selected_skills().len(), 3);
    settings.toggle_skill_selected("plan");
    assert_eq!(settings.selected_skills(), vec!["demo", "review"]);
    settings.select_all_visible_skills(false);
    assert!(settings.selected_skills().is_empty());

    settings.set_skill_enabled_local("demo", true);
    assert!(
        settings
            .skills
            .iter()
            .find(|s| s.name == "demo")
            .unwrap()
            .enabled
    );
    settings.remove_skill_local("review");
    assert_eq!(settings.skills.len(), 2);

    settings.open_skill_editor("demo", "workspace", "---\nname: demo\n---\nbody");
    let (name, content) = settings.save_skill_editor().unwrap();
    assert_eq!(name, "demo");
    assert!(content.contains("body"));
    assert!(settings.skill_editor.is_none());
}

#[test]
fn usage_state_reads_cost_response_and_clamps_percent() {
    let mut usage = UsageState::default();
    assert_eq!(usage.context_percent(), 0);
    usage.apply_cost(&json!({
        "tokens": 64000,
        "context_window": 128000,
        "messages": 12,
        "input_tokens": 1000,
        "output_tokens": 200,
        "cached_tokens": 300,
        "cost": 0.0123,
        "breakdown": {"tools": 400, "summary": 500, "messages": 63500, "cache": 300}
    }));
    assert!(usage.available);
    assert_eq!(usage.context_percent(), 50);
    assert_eq!(usage.tools_tokens, 400);
    assert_eq!(usage.summary_tokens, 500);
    assert_eq!(usage.breakdown_messages, 63500);
    assert_eq!(usage.cost, Some(0.0123));
    assert_eq!(usage.input_tokens, 1000);
    usage.apply_cost(&json!({"tokens": 999999, "context_window": 1000}));
    assert_eq!(usage.context_percent(), 100);
    usage.apply_cost(&json!({"tokens": 10, "context_window": 0}));
    assert_eq!(usage.context_percent(), 0);
}

#[test]
fn settings_request_log_config_and_patch() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "requestLog": {
            "enabled": true,
            "includeBodies": true,
            "keepOnDevice": false,
            "paused": true,
            "maxEntries": 50
        }
    }));
    assert!(settings.request_log_enabled);
    assert!(settings.request_log_include_bodies);
    assert!(!settings.request_log_keep_on_device);
    assert!(settings.request_log_paused);
    assert_eq!(settings.request_log_max_entries, 50);
    settings.request_log_max_entries = 0;
    let patch = settings.request_log_patch();
    assert_eq!(patch["requestLog"]["maxEntries"], 1);
    assert_eq!(patch["requestLog"]["includeBodies"], true);
    settings.tab = SettingsTab::Logs;
    assert_eq!(settings.tab, SettingsTab::Logs);
}

#[test]
fn model_choices_include_capability_tags() {
    let details = json!([
        {"id": "gpt-x", "context_window": 128000, "reasoning": true, "vision": true, "input_price": 1.5, "output_price": 6.0},
        {"id": "plain", "context_window": 1000000, "reasoning": false, "vision": false}
    ]);
    let choices = model_choices("openai", &details);
    assert_eq!(choices[0].0, "openai:gpt-x");
    assert!(choices[0].1.contains("128k"));
    assert!(choices[0].1.contains("reasoning"));
    assert!(choices[0].1.contains("vision"));
    assert!(choices[0].1.contains("$1.5/$6"));
    assert_eq!(choices[1].0, "openai:plain");
    assert!(choices[1].1.contains("1.0M"));
}

#[test]
fn desktop_state_verification_notice() {
    let mut timeline = TimelineState::default();
    timeline.apply_event(
        &TurnEvent::Verification {
            commands: vec![
                apatracode_protocol::VerificationEntry {
                    command: "cargo test".into(),
                    ok: true,
                },
                apatracode_protocol::VerificationEntry {
                    command: "cargo clippy".into(),
                    ok: false,
                },
            ],
        },
        0,
    );
    let last = timeline.cards.last().unwrap();
    match last {
        Card::Notice { text } => assert!(text.contains("1/2"), "{text}"),
        other => panic!("expected notice, got {other:?}"),
    }
}

#[test]
fn todo_state_and_verification_state_reducers() {
    let mut todos = TodoState::default();
    todos.apply_todos(&json!({
        "todos": [
            {"content": "a", "status": "completed"},
            {"content": "b", "status": "in_progress"},
            {"content": "c", "status": "pending"}
        ]
    }));
    assert_eq!(todos.total(), 3);
    assert_eq!(todos.completed(), 1);
    todos.apply_todos(&json!({"todos": []}));
    assert_eq!(todos.total(), 0);

    let mut verification = VerificationState::default();
    verification.record_event(&TurnEvent::Verification {
        commands: vec![
            apatracode_protocol::VerificationEntry {
                command: "cargo test".into(),
                ok: true,
            },
            apatracode_protocol::VerificationEntry {
                command: "clippy".into(),
                ok: false,
            },
        ],
    });
    assert_eq!(verification.total(), 2);
    assert_eq!(verification.passed(), 1);
    verification.record_event(&TurnEvent::TextDelta { text: "hi".into() });
    assert_eq!(verification.total(), 2);
}

#[test]
fn settings_fallback_rows_are_limited_and_patch_skips_incomplete() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "fallback": [{"provider": "openai", "model": "gpt-b"}, {"provider": "", "model": "skip"}]
    }));
    assert_eq!(settings.fallback.len(), 1);
    assert_eq!(settings.fallback[0].model, "gpt-b");
    while settings.add_fallback_row() {}
    assert_eq!(settings.fallback.len(), SettingsState::MAX_FALLBACK);
    assert!(!settings.add_fallback_row());
    settings.fallback[1] = FallbackRow {
        provider: "anthropic".into(),
        model: "claude".into(),
    };
    settings.fallback[2] = FallbackRow {
        provider: "anthropic".into(),
        model: String::new(),
    };
    let patch = settings.fallback_patch();
    let targets = patch["fallback"].as_array().unwrap();
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[1]["provider"], "anthropic");
    assert_eq!(targets[1]["model"], "claude");
    settings.remove_fallback_row(0);
    assert_eq!(settings.fallback.len(), 3);
    assert_eq!(settings.fallback[0].provider, "anthropic");
}

#[test]
fn settings_thinking_level_and_per_model_patch_preserves_provider_fields() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "thinking": "medium",
        "providers": {
            "local": {
                "name": "Local",
                "service": "openai-compatible",
                "baseUrl": "http://x",
                "models": [{"id": "m1", "contextWindow": 64000, "reasoning": true, "thinking": "low"}]
            }
        }
    }));
    assert_eq!(settings.thinking.as_deref(), Some("medium"));
    assert_eq!(
        settings.providers[0].model_thinking,
        vec![("m1".to_string(), Some("low".to_string()))]
    );
    let patch = settings.set_thinking_patch("high");
    assert_eq!(patch["thinking"], "high");
    assert_eq!(settings.thinking.as_deref(), Some("high"));
    let patch = settings.set_thinking_patch("bogus");
    assert!(patch["thinking"].is_null());
    assert_eq!(settings.thinking, None);

    let patch = settings
        .model_thinking_patch("local", "m1", Some("off"))
        .expect("patch");
    let model = &patch["providers"]["local"]["models"][0];
    assert_eq!(model["id"], "m1");
    assert_eq!(model["contextWindow"], 64000);
    assert_eq!(model["reasoning"], true);
    assert_eq!(model["thinking"], "off");
    assert_eq!(patch["providers"]["local"]["name"], "Local");
    assert_eq!(patch["providers"]["local"]["baseUrl"], "http://x");

    let patch = settings
        .model_thinking_patch("local", "m2", Some("high"))
        .expect("patch");
    let models = patch["providers"]["local"]["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[1]["id"], "m2");
    assert_eq!(models[1]["thinking"], "high");

    let patch = settings
        .model_thinking_patch("local", "m1", None)
        .expect("patch");
    let model = &patch["providers"]["local"]["models"][0];
    assert!(model.get("thinking").is_none());
    assert_eq!(model["reasoning"], true);
    assert!(
        settings
            .model_thinking_patch("local", "m1", Some("nope"))
            .is_none()
    );
}

#[test]
fn settings_key_pools_mask_values_and_patch_never_echoes_keys() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "defaultModel": "local:m1",
        "providers": {
            "local": {
                "name": "Local",
                "service": "openai-compatible",
                "baseUrl": "http://x",
                "headers": {"X-Team": "alpha"},
                "proxy": "http://p:1",
                "models": [{"id": "m1"}]
            }
        },
        "hasKey": {"local": true},
        "keyPools": {"local": [{"name": "primary", "masked": "sk-p…last", "enabled": true}]}
    }));
    assert_eq!(settings.key_pools.len(), 1);
    assert_eq!(settings.key_pools[0].provider_id, "local");
    assert_eq!(settings.key_pools[0].masked, "sk-p…last");
    assert_eq!(settings.key_pool_provider, "local");
    assert!(!format!("{:?}", settings.key_pools).contains("sk-primary-secret"));

    settings.key_pool_name = "backup".into();
    settings.key_pool_key = "sk-backup-secret-value".into();
    let patch = settings.add_key_pool_patch().expect("patch");
    let local = &patch["providers"]["local"];
    assert_eq!(local["name"], "Local");
    assert_eq!(local["baseUrl"], "http://x");
    assert_eq!(local["headers"]["X-Team"], "alpha");
    assert_eq!(local["proxy"], "http://p:1");
    let keys = local["apiKeys"].as_array().unwrap();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], json!({"name": "primary", "enabled": true}));
    assert_eq!(
        keys[1],
        json!({"name": "backup", "enabled": true, "key": "sk-backup-secret-value"})
    );
    assert!(settings.key_pool_key.is_empty());
    assert_eq!(settings.key_pools.len(), 2);
    let added = settings
        .key_pools
        .iter()
        .find(|row| row.name == "backup")
        .unwrap();
    assert_eq!(added.masked, "sk-b…alue");
    assert!(settings.add_key_pool_patch().is_none());
    settings.key_pool_name = "backup".into();
    settings.key_pool_key = "sk-other-secret-value".into();
    assert!(settings.add_key_pool_patch().is_none());

    let patch = settings
        .toggle_key_pool_patch("local", "primary")
        .expect("patch");
    let keys = patch["providers"]["local"]["apiKeys"].as_array().unwrap();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0]["enabled"], true);
    assert!(keys.iter().all(|entry| entry.get("key").is_none()));
    assert_eq!(keys[0]["name"], "backup");
    assert!(!settings.key_pools.iter().all(|row| row.enabled));

    assert_eq!(
        settings.test_target_with_key("local", "primary"),
        Some(("local".to_string(), "m1".to_string(), "primary".to_string()))
    );

    let patch = settings
        .remove_key_pool_patch("local", "backup")
        .expect("patch");
    assert_eq!(
        patch["providers"]["local"]["apiKeys"],
        json!([{"name": "primary", "enabled": false}])
    );
    let patch = settings
        .remove_key_pool_patch("local", "primary")
        .expect("patch");
    assert_eq!(patch["providers"]["local"]["apiKeys"], json!([]));
    assert!(settings.key_pools.is_empty());
    assert!(settings.remove_key_pool_patch("local", "primary").is_none());
}

#[test]
fn settings_proxy_and_provider_form_keep_existing_fields() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "providers": {
            "local": {
                "name": "Local",
                "service": "openai-compatible",
                "baseUrl": "http://x",
                "headers": {"X-Team": "alpha"},
                "proxy": "http://p:1",
                "models": [{"id": "m1", "contextWindow": 64000, "reasoning": true, "thinking": "low"}]
            }
        },
        "hasKey": {"local": true}
    }));
    assert_eq!(settings.providers[0].proxy, "http://p:1");
    settings.proxy = "  http://proxy:8080 ".into();
    assert_eq!(
        settings.proxy_patch(),
        json!({"proxy": "http://proxy:8080"})
    );
    settings.proxy.clear();
    assert_eq!(settings.proxy_patch(), json!({"proxy": null}));

    settings.edit_provider("local");
    assert_eq!(settings.provider_form.as_ref().unwrap().proxy, "http://p:1");
    let form = settings.provider_form.as_mut().unwrap();
    form.base_url = "http://new".into();
    form.models = "m1=32000".into();
    let patch = settings.save_provider_form().expect("patch");
    let local = &patch["providers"]["local"];
    assert_eq!(local["baseUrl"], "http://new");
    assert_eq!(local["proxy"], "http://p:1");
    assert_eq!(local["headers"]["X-Team"], "alpha");
    assert_eq!(local["models"][0]["contextWindow"], 32000);
    assert_eq!(local["models"][0]["reasoning"], true);
    assert_eq!(local["models"][0]["thinking"], "low");

    settings.edit_provider("local");
    settings.provider_form.as_mut().unwrap().proxy = String::new();
    let patch = settings.save_provider_form().expect("patch");
    assert!(patch["providers"]["local"]["proxy"].is_null());

    let patch = settings.toggle_provider_patch("local").expect("patch");
    assert_eq!(patch["providers"]["local"]["enabled"], false);
    assert_eq!(patch["providers"]["local"]["proxy"], "http://p:1");
    assert_eq!(patch["providers"]["local"]["headers"]["X-Team"], "alpha");
    assert_eq!(patch["providers"]["local"]["models"][0]["thinking"], "low");
}

#[test]
fn settings_request_log_include_headers_round_trip() {
    let mut settings = SettingsState::default();
    assert!(!settings.request_log_include_headers);
    settings.apply_config(&json!({"requestLog": {"enabled": true, "includeHeaders": true}}));
    assert!(settings.request_log_include_headers);
    let patch = settings.request_log_patch();
    assert_eq!(patch["requestLog"]["includeHeaders"], true);
}

#[test]
fn memory_state_filters_edits_replaces_and_removes() {
    let mut memory = MemoryState::default();
    memory.apply(&json!({"entries": [
        {"folder": "core", "content": "Use cargo test", "keywords": [], "trigger_only": false},
        {"folder": "build", "content": "Strip ANSI codes", "keywords": ["ansi", "logs"], "trigger_only": true}
    ]}));
    assert_eq!(
        memory.folders(),
        vec!["build".to_string(), "core".to_string()]
    );
    assert_eq!(memory.visible().len(), 2);
    memory.folder = Some("build".into());
    assert_eq!(memory.visible().len(), 1);
    memory.filter = "ansi".into();
    assert_eq!(memory.visible().len(), 1);
    memory.filter = "missing".into();
    assert!(memory.visible().is_empty());
    memory.filter.clear();
    memory.folder = None;

    assert!(memory.begin_edit("build", "Strip ANSI codes"));
    assert_eq!(memory.draft.keywords, "ansi, logs");
    assert!(memory.draft.trigger_only);
    memory.draft.content = "Strip ANSI before diffing".into();
    memory.draft.keywords = "ansi".into();
    let params = memory.save_params("/w").expect("params");
    assert_eq!(params["content"], "Strip ANSI before diffing");
    assert_eq!(params["keywords"], json!(["ansi"]));
    assert_eq!(params["trigger_only"], true);
    assert_eq!(
        params["replace"],
        json!({"folder": "build", "content": "Strip ANSI codes"})
    );
    assert!(memory.editing.is_none());
    assert!(memory.draft.content.is_empty());

    // New entry without a replace block; blank content is refused.
    memory.draft.content = "  ".into();
    assert!(memory.save_params("/w").is_none());
    assert!(memory.save_error.is_some());
    memory.draft.content = "New note".into();
    memory.draft.folder = "notes".into();
    let params = memory.save_params("/w").expect("params");
    assert!(params.get("replace").is_none());
    assert_eq!(params["folder"], "notes");

    let remove = memory.remove_params("/w", "core", "Use cargo test");
    assert_eq!(remove["folder"], "core");
    assert_eq!(remove["content"], "Use cargo test");
}

#[test]
fn queue_state_edit_moves_removes_and_sends_now() {
    let mut queue = QueueState::default();
    queue.apply(&json!({"queue": [
        {"id": "a", "content": "first"},
        {"id": "b", "content": "second"},
        {"id": "c", "content": "third"}
    ]}));
    assert_eq!(queue.items.len(), 3);
    assert!(queue.begin_edit("b"));
    queue.draft = "second edited".into();
    let patch = queue.edit_patch("s1").expect("update patch");
    assert_eq!(
        patch,
        json!({"session_id": "s1", "id": "b", "content": "second edited"})
    );
    assert_eq!(queue.items[1].content, "second edited");
    assert!(queue.edit_patch("s1").is_none());

    let patch = queue.move_patch("s1", "c", -2).expect("reorder patch");
    assert_eq!(patch["ids"], json!(["c", "b", "a"]));
    assert!(queue.move_patch("s1", "c", -1).is_none());
    assert!(queue.move_patch("s1", "a", 1).is_none());
    let patch = queue.move_patch("s1", "c", 1).expect("reorder patch");
    assert_eq!(patch["ids"], json!(["b", "c", "a"]));

    assert_eq!(
        queue.remove_params("s1", "a"),
        json!({"session_id": "s1", "id": "a"})
    );
    assert_eq!(
        queue.send_now_params("s1", "b"),
        json!({"session_id": "s1", "id": "b"})
    );
    let content = queue
        .apply_sent(&json!({"id": "b", "content": "second edited"}))
        .expect("sent");
    assert_eq!(content, "second edited");
    assert_eq!(
        queue
            .items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["c", "a"]
    );
    queue.apply(&json!({"queue": []}));
    assert!(queue.items.is_empty());
}

#[test]
fn agent_state_reads_config_and_sets_params() {
    let mut agent = AgentState::default();
    agent.apply_config(&json!({"agents": {
        "reviewer": {"description": "Strict", "instructions": "Review"},
        "coder": {"description": "Builds", "instructions": "Code"}
    }}));
    assert_eq!(
        agent.available,
        vec!["coder".to_string(), "reviewer".to_string()]
    );
    assert!(agent.current.is_none());
    agent.apply_session(&json!({"agent": "reviewer"}));
    assert_eq!(agent.current.as_deref(), Some("reviewer"));
    let params = agent.set_params("s1", Some("coder"));
    assert_eq!(params, json!({"session_id": "s1", "agent": "coder"}));
    assert_eq!(agent.current.as_deref(), Some("coder"));
    let params = agent.set_params("s1", None);
    assert!(params["agent"].is_null());
    assert!(agent.current.is_none());
    agent.apply_session(&json!({"agent": "  "}));
    assert!(agent.current.is_none());
}

#[test]
fn automation_state_parses_adds_toggles_and_updates() {
    let mut state = AutomationState::default();
    state.apply(&json!({"automations": [
        {"id": "a1", "prompt": "Nightly tests", "schedule": {"kind": "daily", "hour": 9, "minute": 5}, "enabled": true},
        {"id": "a2", "prompt": "Ping", "schedule": {"kind": "hourly", "minute": 30}, "enabled": false, "model": "openai:m"}
    ]}));
    assert_eq!(state.items.len(), 2);
    assert_eq!(state.items[0].schedule_label, "daily @ 09:05");
    assert_eq!(state.items[1].schedule_label, "hourly @ :30");
    assert_eq!(state.items[1].model.as_deref(), Some("openai:m"));

    assert!(state.add_params().is_none());
    assert!(
        state
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("required")
    );
    state.draft.prompt = "Run lint".into();
    state.draft.workspace = "/w".into();
    state.draft.unmetered_only = true;
    let params = state.add_params().expect("params");
    assert_eq!(params["prompt"], "Run lint");
    assert_eq!(params["unmetered_only"], true);
    assert_eq!(
        params["schedule"],
        json!({"kind": "daily", "hour": 9, "minute": 0})
    );
    assert_eq!(params["workspace"], "/w");
    assert!(state.draft.prompt.is_empty());
    assert_eq!(state.draft.kind, "daily");

    state.draft.kind = "hourly".into();
    state.draft.prompt = "Hourly".into();
    state.draft.minute = "60".into();
    assert!(state.add_params().is_none());
    state.draft.minute = "15".into();
    assert_eq!(
        state.add_params().unwrap()["schedule"],
        json!({"kind": "hourly", "minute": 15})
    );

    state.draft.kind = "once".into();
    state.draft.prompt = "Once".into();
    state.draft.at_minute = "42".into();
    assert_eq!(
        state.add_params().unwrap()["schedule"],
        json!({"kind": "once", "at_minute": 42})
    );

    state.apply_one(&json!({"automation": {
        "id": "a1", "prompt": "Nightly tests", "schedule": {"kind": "daily", "hour": 9, "minute": 5}, "enabled": false
    }}));
    assert!(
        !state
            .items
            .iter()
            .find(|row| row.id == "a1")
            .unwrap()
            .enabled
    );
    state.apply_one(&json!({"automation": {
        "id": "a3", "prompt": "New", "schedule": {"kind": "once", "at_minute": 7}, "enabled": true
    }}));
    assert_eq!(state.items.len(), 3);
    assert_eq!(
        state.toggle_params("a1", true),
        json!({"id": "a1", "enabled": true})
    );
    assert_eq!(state.remove_params("a1"), json!({"id": "a1"}));
}

#[test]
fn sidebar_titles_pins_archives_and_content_search() {
    let mut sidebar = SidebarState::default();
    sidebar.apply_sessions(&json!({"sessions": [
        {"session_id": "a", "cwd": "/one", "updated_at": 3, "preview": "old prompt", "title": "Release notes", "pinned": true, "agent": "reviewer"},
        {"session_id": "b", "cwd": "/one", "updated_at": 2, "preview": "beta", "archived": true},
        {"session_id": "c", "cwd": "/two", "updated_at": 1, "preview": "gamma"}
    ]}));
    let visible: Vec<&str> = sidebar.visible().iter().map(|s| s.id.as_str()).collect();
    assert_eq!(visible, vec!["a", "c"]);
    assert_eq!(sidebar.sessions[0].label(), "Release notes");
    assert_eq!(sidebar.sessions[2].label(), "gamma");
    assert!(sidebar.sessions[0].pinned);
    assert!(sidebar.sessions[1].archived);

    sidebar.show_archived = true;
    assert_eq!(sidebar.visible().len(), 3);
    sidebar.show_archived = false;
    sidebar.filter = "release".into();
    assert_eq!(sidebar.visible().len(), 1);
    sidebar.filter = "reviewer".into();
    assert_eq!(sidebar.visible()[0].id, "a");
    sidebar.filter = "gamma".into();
    assert_eq!(sidebar.visible()[0].id, "c");
    sidebar.filter.clear();

    // Content search overrides the text filter until cleared or the list reloads.
    sidebar.filter = "needle in body".into();
    sidebar.apply_search(&json!({"sessions": [{"session_id": "c"}]}));
    assert_eq!(sidebar.visible().len(), 1);
    assert_eq!(sidebar.visible()[0].id, "c");
    sidebar.clear_search();
    assert!(sidebar.visible().is_empty());
    sidebar.filter.clear();

    let pin = sidebar.toggle_pin_patch("a").unwrap();
    assert_eq!(pin, json!({"session_id": "a", "pinned": false}));
    assert!(!sidebar.sessions[0].pinned);
    let pin = sidebar.toggle_pin_patch("a").unwrap();
    assert_eq!(pin["pinned"], true);

    let archive = sidebar.toggle_archive_patch("c").unwrap();
    assert_eq!(archive, json!({"session_id": "c", "archived": true}));
    assert!(sidebar.visible().iter().all(|s| s.id != "c"));
    let archive = sidebar.toggle_archive_patch("c").unwrap();
    assert_eq!(archive["archived"], false);

    assert!(sidebar.begin_rename("a"));
    assert_eq!(sidebar.rename_text, "Release notes");
    sidebar.rename_text = "  Ship 1.0  ".into();
    let rename = sidebar.commit_rename().unwrap();
    assert_eq!(rename, json!({"session_id": "a", "title": "Ship 1.0"}));
    assert_eq!(sidebar.sessions[0].title.as_deref(), Some("Ship 1.0"));
    assert!(sidebar.begin_rename("c"));
    sidebar.rename_text = "   ".into();
    let rename = sidebar.commit_rename().unwrap();
    assert!(rename["title"].is_null());
    assert!(sidebar.sessions[2].title.is_none());
    assert!(sidebar.commit_rename().is_none());

    // A normal list reload drops the temporary search filter.
    sidebar.apply_search(&json!({"sessions": []}));
    assert!(sidebar.visible().is_empty());
    sidebar.apply_sessions(
        &json!({"sessions": [{"session_id": "a", "cwd": "/one", "updated_at": 1, "preview": "p"}]}),
    );
    assert_eq!(sidebar.visible().len(), 1);
}

#[test]
fn subagent_state_tracks_running_done_cancel_and_dismiss() {
    let mut state = SubagentState::default();
    let running = TurnEvent::Subagent {
        call_id: "c1".into(),
        index: 0,
        total: 2,
        model: "openai:m".into(),
        status: "running".into(),
        detail: String::new(),
    };
    assert!(state.apply_event(&running));
    assert_eq!(state.cards.len(), 1);
    assert!(state.cards[0].running());
    assert_eq!(state.cards[0].label(), "1/2");
    assert_eq!(
        SubagentState::cancel_params(&state.cards[0]),
        json!({"call_id": "c1", "index": 0})
    );
    let done = TurnEvent::Subagent {
        call_id: "c1".into(),
        index: 0,
        total: 2,
        model: "openai:m".into(),
        status: "done".into(),
        detail: "result text".into(),
    };
    state.apply_event(&done);
    assert_eq!(state.cards.len(), 1);
    assert!(!state.cards[0].running());
    assert_eq!(state.cards[0].detail, "result text");
    state.apply_event(&TurnEvent::Subagent {
        call_id: "c1".into(),
        index: 1,
        total: 2,
        model: "openai:m".into(),
        status: "running".into(),
        detail: String::new(),
    });
    assert_eq!(state.cards.len(), 2);
    state.clear_finished();
    assert_eq!(state.cards.len(), 1);
    assert_eq!(state.cards[0].index, 1);
    state.dismiss("c1", 1);
    assert!(state.cards.is_empty());
    assert!(!state.apply_event(&TurnEvent::TurnFinished {
        reason: TurnEnd::Completed
    }));
}

#[test]
fn settings_subagents_patch_keeps_other_fields() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({
        "subagents": {"enabled": true, "allowActionTools": false, "model": "openai:m", "maxSteps": 5}
    }));
    assert!(settings.subagents_enabled);
    settings.subagents_enabled = false;
    let patch = settings.subagents_patch();
    assert_eq!(patch["subagents"]["enabled"], false);
    assert_eq!(patch["subagents"]["allowActionTools"], false);
    assert_eq!(patch["subagents"]["model"], "openai:m");
    assert_eq!(patch["subagents"]["maxSteps"], 5);
    settings.apply_config(&json!({}));
    assert!(settings.subagents_enabled);
    assert_eq!(settings.subagents_patch()["subagents"]["enabled"], true);
}

#[test]
fn timeline_tool_cards_track_duration_input_output_and_collapse() {
    let mut timeline = TimelineState::default();
    timeline.apply_event(
        &TurnEvent::ToolCall {
            call_id: "c1".into(),
            tool: "run_command".into(),
            arguments: json!({"command": "echo hi"}),
        },
        1_000,
    );
    assert!(!timeline.tool_expanded("c1"));
    assert!(timeline.tool_shows_output("c1"));
    timeline.toggle_tool("c1");
    assert!(timeline.tool_expanded("c1"));
    timeline.set_tool_view("c1", false);
    assert!(!timeline.tool_shows_output("c1"));
    timeline.set_tool_view("c1", true);
    assert!(timeline.tool_shows_output("c1"));
    timeline.apply_event(
        &TurnEvent::ToolResult {
            call_id: "c1".into(),
            ok: true,
            content: "exit code: 0\nfull output line".into(),
        },
        1_450,
    );
    match &timeline.cards[0] {
        Card::Tool {
            input,
            output,
            full_output,
            duration_ms,
            ..
        } => {
            assert_eq!(
                input,
                &serde_json::to_string_pretty(&json!({"command": "echo hi"})).unwrap()
            );
            assert_eq!(output.as_deref(), Some("exit code: 0"));
            assert_eq!(
                full_output.as_deref(),
                Some("exit code: 0\nfull output line")
            );
            assert_eq!(*duration_ms, Some(450));
        }
        other => panic!("{other:?}"),
    }
    timeline.toggle_tool("c1");
    assert!(!timeline.tool_expanded("c1"));
}

#[test]
fn settings_search_matches_tabs_by_words() {
    let mut settings = SettingsState::default();
    assert!(settings.matching_tabs().is_empty());
    settings.search = "proxy".into();
    let tabs = settings.matching_tabs();
    assert!(tabs.contains(&SettingsTab::Models));
    assert!(tabs.contains(&SettingsTab::General));
    assert!(!tabs.contains(&SettingsTab::Memory));
    settings.search = "memory panel".into();
    assert_eq!(settings.matching_tabs(), Vec::<SettingsTab>::new());
    settings.search = "memory".into();
    let tabs = settings.matching_tabs();
    assert!(tabs.contains(&SettingsTab::Memory));
    assert!(tabs.contains(&SettingsTab::Backup));
    settings.search = "daftar harian".into();
    assert!(settings.matching_tabs().is_empty());
    settings.search = "  ".into();
    assert!(settings.matching_tabs().is_empty());
}

#[test]
fn editor_save_response_keeps_edits_made_while_saving_dirty() {
    let mut editor = EditorState::default();
    editor.open_file(
        "a.rs",
        &json!({"exists": true, "path": "a.rs", "content": "one", "sha256": "a".repeat(64)}),
    );
    editor.open.as_mut().unwrap().draft = "two".into();
    assert!(editor.begin_save("/w").is_some());
    editor.open.as_mut().unwrap().draft = "three".into();
    editor.apply_save(&json!({"ok": true, "path": "a.rs", "sha256": "b".repeat(64)}));
    assert_eq!(editor.open.as_ref().unwrap().content, "two");
    assert!(
        editor.dirty(),
        "edits after Save was clicked must stay dirty"
    );

    // A response for a different path does not touch the open file.
    editor.apply_save(&json!({"ok": true, "path": "other.rs", "sha256": "c".repeat(64)}));
    assert_eq!(editor.open.as_ref().unwrap().draft, "three");
    assert!(editor.dirty());

    // A response that arrives after switching files is ignored.
    assert!(editor.begin_save("/w").is_some());
    editor.open_file(
        "b.rs",
        &json!({"exists": true, "path": "b.rs", "content": "bee", "sha256": "d".repeat(64)}),
    );
    editor.apply_save(&json!({"ok": true, "path": "a.rs", "sha256": "e".repeat(64)}));
    assert_eq!(
        editor.open.as_ref().unwrap().base_sha256,
        Some("d".repeat(64))
    );
    assert!(!editor.dirty());
}

#[test]
fn editor_state_tracks_dirty_drafts_stale_errors_and_sha_based_saves() {
    let mut editor = EditorState::default();
    assert!(!editor.dirty());
    assert!(editor.save_params("/w").is_none());
    editor.open_file(
        "src/a.rs",
        &json!({"exists": true, "path": "src/a.rs", "content": "old", "sha256": "a".repeat(64)}),
    );
    assert!(!editor.dirty());
    editor.open.as_mut().unwrap().draft = "new".into();
    assert!(editor.dirty());
    let params = editor.save_params("/w").expect("params");
    assert_eq!(params["content"], "new");
    assert_eq!(params["path"], "src/a.rs");
    assert_eq!(params["cwd"], "/w");
    assert_eq!(params["base_sha256"], "a".repeat(64));

    // A stale or failed save keeps the draft and shows the error.
    editor.set_error("stale save: file changed on disk".into());
    assert_eq!(editor.open.as_ref().unwrap().draft, "new");
    assert!(editor.error.is_some());
    assert!(editor.dirty());

    editor.apply_save(&json!({"ok": true, "path": "src/a.rs", "sha256": "b".repeat(64)}));
    assert!(!editor.dirty());
    assert!(editor.error.is_none());
    assert_eq!(
        editor.save_params("/w").unwrap()["base_sha256"],
        "b".repeat(64)
    );

    editor.open.as_mut().unwrap().draft = "other".into();
    editor.revert();
    assert_eq!(editor.open.as_ref().unwrap().draft, "new");
    assert!(!editor.dirty());

    // A new file has no base hash until after its first save.
    editor.open_file(
        "new.txt",
        &json!({"exists": false, "path": "new.txt", "content": ""}),
    );
    editor.open.as_mut().unwrap().draft = "fresh".into();
    assert!(
        editor
            .save_params("/w")
            .unwrap()
            .get("base_sha256")
            .is_none()
    );
    editor.apply_save(&json!({"ok": true, "path": "new.txt", "sha256": "c".repeat(64)}));
    assert!(editor.open.as_ref().unwrap().exists);
    editor.close();
    assert!(editor.open.is_none());
}

#[test]
fn backup_state_exports_previews_restores_and_validates_password() {
    let mut backup = BackupState::default();
    assert_eq!(backup.export_chat_params("/w"), json!({"cwd": "/w"}));
    assert!(backup.preview_params().is_none());
    assert!(backup.restore_chat_params("/w", "skip").is_none());

    backup.apply_export(&json!({"archive": "{\"version\":1}", "sessions": 2, "memories": 1}));
    assert_eq!(backup.chat_archive, "{\"version\":1}");
    assert!(backup.report.as_deref().unwrap_or_default().contains("2"));
    assert_eq!(
        backup.preview_params().unwrap(),
        json!({"archive": "{\"version\":1}"})
    );

    backup.apply_preview(&json!({
        "sessions": 2, "memories": 1,
        "session_files": ["a.jsonl", "b.jsonl"], "memory_files": ["memory.md"]
    }));
    let preview = backup.chat_preview.clone().unwrap();
    assert_eq!(preview.sessions, 2);
    assert_eq!(preview.memories, 1);
    assert_eq!(preview.session_files.len(), 2);
    assert_eq!(preview.memory_files, vec!["memory.md"]);

    let restore = backup.restore_chat_params("/w", "keep_both").unwrap();
    assert_eq!(restore["mode"], "keep_both");
    backup.apply_report(&json!({"added": 1, "renamed": 2, "skipped": 3}));
    assert!(backup.chat_preview.is_none());
    assert!(backup.report.as_deref().unwrap_or_default().contains("3"));

    backup.password = "abc".into();
    assert!(backup.export_settings_params().is_none());
    assert!(
        backup
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("at least 6")
    );
    backup.password = " secret1 ".into();
    backup.include_secrets = true;
    let params = backup.export_settings_params().unwrap();
    assert_eq!(params["password"], "secret1");
    assert_eq!(params["include_secrets"], true);
    backup.apply_settings_export(&json!({"archive": "encrypted-text"}));
    assert_eq!(backup.settings_archive, "encrypted-text");
    let restore = backup.restore_settings_params("skip").unwrap();
    assert_eq!(restore["archive"], "encrypted-text");
    assert_eq!(restore["password"], "secret1");
    backup.settings_archive.clear();
    assert!(backup.restore_settings_params("skip").is_none());
    assert!(
        backup
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Paste")
    );
}

#[test]
fn tool_runs_group_only_consecutive_tool_cards() {
    let mut timeline = TimelineState::default();
    timeline.push_user("go");
    for call in ["a", "b", "c"] {
        timeline.apply_event(
            &TurnEvent::ToolCall {
                call_id: call.into(),
                tool: "read_file".into(),
                arguments: json!({"path": "a.txt"}),
            },
            10,
        );
        timeline.apply_event(
            &TurnEvent::ToolResult {
                call_id: call.into(),
                ok: true,
                content: "ok".into(),
            },
            20,
        );
    }
    timeline.apply_event(
        &TurnEvent::TextDelta {
            text: "answer".into(),
        },
        30,
    );
    timeline.apply_event(
        &TurnEvent::ToolCall {
            call_id: "d".into(),
            tool: "grep".into(),
            arguments: json!({"query": "x"}),
        },
        40,
    );
    let runs = tool_runs(&timeline.cards);
    assert_eq!(runs, vec![(1, 4), (5, 6)]);
    assert!(tool_runs(&[]).is_empty());
}

#[test]
fn changes_layout_toggles_between_inline_and_side_by_side() {
    let mut changes = ChangesState::default();
    assert!(!changes.side_by_side);
    changes.toggle_layout();
    assert!(changes.side_by_side);
    changes.toggle_layout();
    assert!(!changes.side_by_side);
}

#[test]
fn plugins_state_lists_and_builds_manager_params() {
    let mut plugins = PluginsState::default();
    plugins.apply_list(&json!({"plugins": [{
        "name": "demo", "description": "Demo bundle", "version": "1.2",
        "scope": "global", "enabled": true, "skills": true, "instructions": 2,
        "source": "/src/demo"
    }]}));
    assert_eq!(plugins.items.len(), 1);
    let row = &plugins.items[0];
    assert_eq!(row.name, "demo");
    assert_eq!(row.version.as_deref(), Some("1.2"));
    assert!(row.skills);
    assert_eq!(row.instructions, 2);
    assert_eq!(row.source.as_deref(), Some("/src/demo"));

    assert!(plugins.install_params().is_none());
    assert!(
        plugins
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("required")
    );
    plugins.install_source = " /src/other ".into();
    assert_eq!(
        plugins.install_params().unwrap(),
        json!({"source": "/src/other"})
    );
    plugins.install_source = "https://example.test/plugin.zip".into();
    assert_eq!(
        plugins.install_params().unwrap(),
        json!({"url": "https://example.test/plugin.zip"})
    );
    plugins.install_source = "npm:@scope/kit".into();
    assert_eq!(
        plugins.install_params().unwrap(),
        json!({"package": "@scope/kit"})
    );

    let toggle = plugins.toggle_params("demo", false);
    assert_eq!(toggle, json!({"name": "demo", "enabled": false}));
    assert!(!plugins.items[0].enabled);
    assert_eq!(plugins.update_params("demo"), json!({"name": "demo"}));
    assert_eq!(plugins.uninstall_params("demo"), json!({"name": "demo"}));
    plugins.apply_report("Installed demo");
    assert!(
        plugins
            .report
            .as_deref()
            .unwrap_or_default()
            .contains("Installed")
    );
    plugins.apply_list(&json!({"plugins": []}));
    assert!(plugins.items.is_empty());
}

#[test]
fn plugins_state_expands_prompt_commands() {
    let mut plugins = PluginsState::default();
    plugins.apply_commands(&json!({"commands": [
        {
            "name": "review", "description": "Review code",
            "prompt": "Review $ARGUMENTS and list risks", "plugin": "kit", "scope": "workspace"
        },
        {
            "name": "count", "description": "Count lines",
            "shell": "wc -l $ARGUMENTS", "plugin": "kit", "scope": "workspace"
        }
    ]}));
    assert_eq!(plugins.commands.len(), 2);
    assert_eq!(
        plugins
            .expand_command("review", "  src/main.rs ")
            .as_deref(),
        Some("Review src/main.rs and list risks")
    );
    assert!(plugins.expand_command("count", "a.rs").is_none());
    assert_eq!(
        plugins.shell_command("count", " a.rs ").as_deref(),
        Some("wc -l a.rs")
    );
    assert!(plugins.shell_command("review", "x").is_none());
    assert!(plugins.expand_command("missing", "x").is_none());
    plugins.apply_commands(&json!({"commands": []}));
    assert!(plugins.commands.is_empty());
}

#[test]
fn editor_draft_persists_only_dirty_drafts_and_restores() {
    let mut editor = EditorState::default();
    assert!(editor.draft_value().is_none());
    editor.open_file(
        "src/a.rs",
        &json!({"exists": true, "path": "src/a.rs", "content": "old", "sha256": "a".repeat(64)}),
    );
    assert!(editor.draft_value().is_none());
    editor.open.as_mut().unwrap().draft = "draft text".into();
    let value = editor.draft_value().expect("dirty draft value");
    assert_eq!(value["path"], "src/a.rs");
    assert_eq!(value["content"], "old");
    assert_eq!(value["draft"], "draft text");
    assert_eq!(value["base_sha256"], "a".repeat(64));

    let mut restored = EditorState::default();
    assert!(restored.restore_draft(&value));
    assert!(restored.dirty());
    assert_eq!(restored.open.as_ref().unwrap().draft, "draft text");
    assert_eq!(restored.save_params("/w").unwrap()["path"], "src/a.rs");
    assert!(!restored.restore_draft(&json!({"path": "", "draft": "x"})));
    assert!(!restored.restore_draft(&json!({"path": "a.rs"})));
}

#[test]
fn changes_state_remove_clears_file_and_focus() {
    let mut changes = ChangesState::default();
    changes.apply_event(&TurnEvent::FileChanged {
        path: "a.rs".into(),
        diff: "+x".into(),
        added: 1,
        removed: 0,
    });
    changes.focus("a.rs".into());
    changes.remove("a.rs");
    assert!(changes.files.is_empty());
    assert!(changes.focused.is_none());
    changes.remove("missing.rs");
}

#[test]
fn backup_state_previews_settings_files_before_restore() {
    let mut backup = BackupState::default();
    assert!(backup.preview_settings_params().is_none());
    backup.settings_archive = "encrypted".into();
    backup.password = "secret1".into();
    let params = backup.preview_settings_params().unwrap();
    assert_eq!(params["archive"], "encrypted");
    assert_eq!(params["password"], "secret1");
    backup.apply_settings_preview(&json!({"files": ["config.jsonc", "credentials.json"]}));
    assert_eq!(
        backup.settings_files,
        Some(vec![
            "config.jsonc".to_string(),
            "credentials.json".to_string()
        ])
    );
    backup.apply_report(&json!({"added": 1, "renamed": 0, "skipped": 0}));
    assert!(backup.settings_files.is_none());
    backup.password = "abc".into();
    backup.settings_archive = "encrypted".into();
    assert!(backup.preview_settings_params().is_none());
}

#[test]
fn thinking_deltas_form_one_collapsible_card() {
    let mut timeline = TimelineState::default();
    timeline.apply_event(
        &TurnEvent::ThinkingDelta {
            text: "first ".into(),
        },
        1,
    );
    timeline.apply_event(
        &TurnEvent::ThinkingDelta {
            text: "second".into(),
        },
        2,
    );
    assert_eq!(timeline.cards.len(), 1);
    match &timeline.cards[0] {
        Card::Thinking { text, expanded } => {
            assert_eq!(text, "first second");
            assert!(!*expanded);
        }
        other => panic!("{other:?}"),
    }
    timeline.toggle_thinking(0);
    assert!(matches!(
        &timeline.cards[0],
        Card::Thinking { expanded: true, .. }
    ));
    timeline.apply_event(
        &TurnEvent::TextDelta {
            text: "answer".into(),
        },
        3,
    );
    timeline.apply_event(
        &TurnEvent::ThinkingDelta {
            text: "again".into(),
        },
        4,
    );
    assert_eq!(timeline.cards.len(), 3);
    assert!(matches!(&timeline.cards[1], Card::Assistant { text, .. } if text == "answer"));
    assert!(tool_runs(&timeline.cards).is_empty());
}

#[test]
fn mcp_remote_edit_preserves_oauth_and_transport() {
    let mut settings = SettingsState::default();
    settings.apply_config(&json!({"mcp": {"servers": {"remote": {
        "type": "remote",
        "url": "https://example.test/mcp",
        "headers": {"A": "b"},
        "oauth": {"clientId": "cid", "scopes": ["one"]},
        "transport": "sse",
        "disabled": false
    }}}}));
    settings.edit_server("remote");
    settings.server_form.as_mut().unwrap().headers = "A: c".into();
    let (name, config) = settings.save_server_form().expect("saved");
    assert_eq!(name, "remote");
    assert_eq!(config["oauth"]["clientId"], "cid");
    assert_eq!(config["oauth"]["scopes"][0], "one");
    assert_eq!(config["transport"], "sse");
    assert_eq!(config["headers"]["A"], "c");
}
