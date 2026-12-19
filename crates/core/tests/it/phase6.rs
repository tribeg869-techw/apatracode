use apatracode_config::{AutoContinueConfig, PermissionPreset, RetryConfig};
use apatracode_core::{ConfigState, Engine, SessionStore};
use apatracode_protocol::{TurnEnd, TurnEvent};
use apatracode_providers::{ProviderError, ProviderEvent, StopReason};
use serde_json::json;

use super::engine_helpers::*;

fn filter_usage(events: Vec<TurnEvent>) -> Vec<TurnEvent> {
    events
        .into_iter()
        .filter(|event| !matches!(event, TurnEvent::Usage { .. }))
        .collect()
}

#[tokio::test]
async fn task_tool_runs_parallel_subagents() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "task",
            json!({"tasks": [{"prompt": "one"}, {"prompt": "two"}]}),
        ),
        text_reply("sub one"),
        text_reply("sub two"),
        text_reply("done"),
    ]);
    let (mut engine, _store) = make_engine(provider.clone(), "subagent");
    let cwd = temp_dir("subagent-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    let tool_result = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolResult {
                ok: true, content, ..
            } if content.contains("Task 1:") => Some(content),
            _ => None,
        })
        .expect("task tool result");
    assert!(tool_result.contains("Task 1:\nsub one"), "{tool_result}");
    assert!(tool_result.contains("Task 2:\nsub two"), "{tool_result}");
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        }
    )));
    let calls = provider.calls();
    assert_eq!(calls.len(), 4, "parent + two subagents + parent final");
    assert!(calls[1].tools.iter().all(|tool| tool.name != "write_file"));
}

#[tokio::test]
async fn subagents_are_read_only_by_default() {
    let provider = Scripted::new(vec![
        tool_reply("c1", "task", json!({"prompt": "write a file"})),
        tool_reply(
            "w1",
            "write_file",
            json!({"path": "x.txt", "content": "no"}),
        ),
        text_reply("could not write"),
        text_reply("parent done"),
    ]);
    let (mut engine, _store) = make_engine(provider, "subagent-readonly");
    engine.config_state_mut().config.permission = PermissionPreset::Blaze;
    let cwd = temp_dir("subagent-readonly-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        !cwd.join("x.txt").exists(),
        "read-only subagent must not write"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::ToolResult { ok: true, content, .. } if content.contains("could not write")
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn subagent_model_override_uses_configured_model() {
    let provider = Scripted::new(vec![
        tool_reply("c1", "task", json!({"prompt": "inspect"})),
        text_reply("sub result"),
        text_reply("done"),
    ]);
    let mut state = ConfigState::default();
    state.config.default_model = Some("openai:base".into());
    state.config.permission = PermissionPreset::Blaze;
    state.config.subagents.model = Some("openai:custom".into());
    let dir = temp_dir("subagent-model");
    let store = SessionStore::new(dir.join("sessions"));
    let mut engine =
        Engine::new(provider.clone(), registry(), store, "test-model".into()).with_config(state);
    let cwd = temp_dir("subagent-model-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    let calls = provider.calls();
    assert_eq!(calls[1].model, "custom");
    assert_eq!(calls[0].model, "test-model");
}

#[tokio::test]
async fn auto_continue_retries_errors_and_stops_at_limit() {
    let provider = Scripted::new(vec![
        vec![Err(ProviderError::Http("temporary failure".into()))],
        text_reply("recovered"),
    ]);
    let (mut engine, _store) = make_engine(provider.clone(), "auto-continue");
    engine.config_state_mut().config.retry = RetryConfig {
        max_retries: 0,
        base_delay_ms: 1,
        stream_stall_timeout_ms: 5000,
    };
    engine.config_state_mut().config.auto_continue = AutoContinueConfig {
        enabled: true,
        max_retries: 1,
    };
    let cwd = temp_dir("auto-continue-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::TextDelta { text } if text == "recovered")),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        }
    )));
    assert_eq!(provider.calls().len(), 2);

    let provider = Scripted::new(vec![
        vec![Err(ProviderError::Http("temporary failure".into()))],
        vec![Err(ProviderError::Http("temporary failure".into()))],
        vec![Err(ProviderError::Http("temporary failure".into()))],
    ]);
    let (mut engine, _store) = make_engine(provider.clone(), "auto-continue-limit");
    engine.config_state_mut().config.retry = RetryConfig {
        max_retries: 0,
        base_delay_ms: 1,
        stream_stall_timeout_ms: 5000,
    };
    engine.config_state_mut().config.auto_continue = AutoContinueConfig {
        enabled: true,
        max_retries: 2,
    };
    let cwd = temp_dir("auto-continue-limit-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    assert!(events.iter().any(|e| matches!(
        e,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Error
        }
    )));
    assert_eq!(provider.calls().len(), 3);
}

fn file_check_command() -> &'static str {
    if cfg!(windows) {
        "if (Test-Path done.txt) { exit 0 } else { exit 1 }"
    } else {
        "test -f done.txt"
    }
}

fn failing_check_command() -> &'static str {
    if cfg!(windows) { "exit 1" } else { "false" }
}

#[tokio::test]
async fn goal_check_fails_then_passes_after_tool_write() {
    let provider = Scripted::new(vec![
        text_reply("try1"),
        tool_reply(
            "w1",
            "write_file",
            json!({"path": "done.txt", "content": "ok"}),
        ),
        text_reply("finished"),
    ]);
    let (mut engine, _store) = make_engine(provider.clone(), "goal-pass");
    engine.config_state_mut().config.permission = PermissionPreset::Blaze;
    let cwd = temp_dir("goal-pass-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    engine
        .set_goal(
            &session_id,
            Some(("finish task".into(), file_check_command().into(), 3, None)),
        )
        .unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    let statuses: Vec<(bool, String)> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::GoalStatus {
                active, message, ..
            } => Some((*active, message.clone())),
            _ => None,
        })
        .collect();
    assert!(
        statuses
            .iter()
            .any(|(active, message)| *active && message.contains("failed")),
        "{statuses:?}"
    );
    assert!(
        statuses
            .iter()
            .any(|(active, message)| !*active && message.contains("passed")),
        "{statuses:?}"
    );
    assert!(cwd.join("done.txt").exists());
    assert_eq!(provider.calls().len(), 3);
    assert!(engine.goal(&session_id).is_none());
}

#[tokio::test]
async fn goal_stops_at_max_turns_and_budget() {
    let provider = Scripted::new(vec![text_reply("a"), text_reply("b")]);
    let (mut engine, _store) = make_engine(provider.clone(), "goal-turns");
    let cwd = temp_dir("goal-turns-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    engine
        .set_goal(
            &session_id,
            Some(("loop".into(), failing_check_command().into(), 2, None)),
        )
        .unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    let last = events
        .iter()
        .rev()
        .find_map(|event| match event {
            TurnEvent::GoalStatus {
                active, message, ..
            } => Some((*active, message.clone())),
            _ => None,
        })
        .unwrap();
    assert!(!last.0);
    assert!(last.1.contains("max turns"), "{last:?}");
    assert_eq!(provider.calls().len(), 2);

    let provider = Scripted::new(vec![vec![
        Ok(ProviderEvent::Usage {
            input_tokens: 5,
            output_tokens: 10,
            cached_tokens: 0,
        }),
        Ok(ProviderEvent::TextDelta("done".into())),
        Ok(ProviderEvent::Finished {
            stop: StopReason::EndTurn,
        }),
    ]]);
    let (mut engine, _store) = make_engine(provider.clone(), "goal-budget");
    let cwd = temp_dir("goal-budget-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    engine
        .set_goal(
            &session_id,
            Some(("budget".into(), failing_check_command().into(), 5, Some(10))),
        )
        .unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        events.iter().any(|event| matches!(
            event,
            TurnEvent::GoalStatus { active: false, message, .. } if message.contains("budget")
        )),
        "{events:?}"
    );
    assert_eq!(provider.calls().len(), 1);
}

#[test]
fn automation_store_fake_clock_pause_and_restart() {
    use apatracode_core::{AutomationSchedule, AutomationStore};
    let dir = temp_dir("automation-store");
    let mut store = AutomationStore::default();
    let hourly = store
        .add(
            "hourly".into(),
            AutomationSchedule::Hourly { minute: 5 },
            None,
            None,
        )
        .unwrap();
    store
        .add(
            "daily".into(),
            AutomationSchedule::Daily {
                hour: 2,
                minute: 30,
            },
            None,
            None,
        )
        .unwrap();
    assert!(store.due(4).is_empty());
    assert_eq!(store.due(65).len(), 1);
    store.mark_run(&hourly.id, 65);
    assert!(store.due(65).is_empty());
    assert_eq!(store.due(125).len(), 1);
    store.save(Some(&dir)).unwrap();
    let reloaded = AutomationStore::load(Some(&dir));
    assert!(
        reloaded.due(125).iter().all(|item| item.prompt == "hourly")
            || reloaded.due(125).len() == 1
    );
    let mut store = reloaded;
    store.set_enabled(&hourly.id, false).unwrap();
    assert!(store.due(125).is_empty());
    assert!(store.remove(&hourly.id));
    assert!(!store.remove(&hourly.id));
}

#[tokio::test]
async fn subagent_events_report_running_and_done() {
    let provider = Scripted::new(vec![
        tool_reply(
            "c1",
            "task",
            json!({"tasks": [{"prompt": "one"}, {"prompt": "two"}]}),
        ),
        text_reply("sub one"),
        text_reply("sub two"),
        text_reply("done"),
    ]);
    let (mut engine, _store) = make_engine(provider, "subagent-events");
    let cwd = temp_dir("subagent-events-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    let running: Vec<&TurnEvent> = events
        .iter()
        .filter(|event| matches!(event, TurnEvent::Subagent { status, .. } if status == "running"))
        .collect();
    let done: Vec<&TurnEvent> = events
        .iter()
        .filter(|event| matches!(event, TurnEvent::Subagent { status, .. } if status == "done"))
        .collect();
    assert_eq!(running.len(), 2, "{events:?}");
    assert_eq!(done.len(), 2, "{events:?}");
    let details: Vec<&str> = done
        .iter()
        .filter_map(|event| match event {
            TurnEvent::Subagent { detail, .. } => Some(detail.as_str()),
            _ => None,
        })
        .collect();
    assert!(details.iter().any(|detail| detail.contains("sub one")));
    assert!(details.iter().any(|detail| detail.contains("sub two")));
    assert!(done.iter().all(|event| matches!(
        event,
        TurnEvent::Subagent {
            call_id,
            total: 2,
            ..
        } if call_id == "c1"
    )));
    assert!(!engine.cancel_subagent("c1", 0).await);
}

#[tokio::test]
async fn cancelling_one_subagent_emits_cancelled_and_lets_turn_finish() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use apatracode_core::engine::cancel_subagent_token;
    use apatracode_providers::{Provider, ProviderRequest, ProviderStream};
    use futures_util::stream;

    struct HangingProvider {
        calls: AtomicUsize,
    }

    impl Provider for HangingProvider {
        fn stream(&self, _request: ProviderRequest) -> ProviderStream {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            match call {
                0 => Box::pin(stream::iter(vec![
                    Ok(ProviderEvent::ToolCall {
                        id: "c1".into(),
                        name: "task".into(),
                        arguments: json!({"prompt": "slow"}),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop: StopReason::ToolCalls,
                    }),
                ])),
                1 => Box::pin(stream::pending()),
                _ => Box::pin(stream::iter(vec![
                    Ok(ProviderEvent::TextDelta("done".into())),
                    Ok(ProviderEvent::Finished {
                        stop: StopReason::EndTurn,
                    }),
                ])),
            }
        }
    }

    let provider = Arc::new(HangingProvider {
        calls: AtomicUsize::new(0),
    });
    let store = SessionStore::new(temp_dir("subagent-cancel-store").join("sessions"));
    let engine = Engine::new(provider, registry(), store, "test-model".into())
        .with_config(ConfigState::default());
    let mut engine = engine;
    let cwd = temp_dir("subagent-cancel-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let cancels = engine.subagent_cancel_handle();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = tokio_util::sync::CancellationToken::new();
    let session_for_task = session_id.clone();
    let task = tokio::spawn(async move {
        let result = engine
            .run_turn(&session_for_task, "go".into(), tx, cancel)
            .await;
        (engine, result)
    });

    let mut saw_running = false;
    let mut saw_cancelled = false;
    let mut finished = false;
    while let Some(event) = rx.recv().await {
        match event {
            TurnEvent::Subagent {
                call_id,
                index,
                status,
                ..
            } if status == "running" => {
                saw_running = true;
                let cancels = cancels.clone();
                tokio::spawn(async move {
                    assert!(cancel_subagent_token(&cancels, &call_id, index).await);
                });
            }
            TurnEvent::Subagent { status, detail, .. } if status == "cancelled" => {
                saw_cancelled = true;
                assert_eq!(detail, "(cancelled)");
            }
            TurnEvent::TurnFinished { .. } => {
                finished = true;
                break;
            }
            _ => {}
        }
    }
    let (_engine, result) = task.await.unwrap();
    result.unwrap();
    assert!(saw_running, "no running event");
    assert!(saw_cancelled, "no cancelled event");
    assert!(finished, "turn did not finish");
}
