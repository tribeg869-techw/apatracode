use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use apatracode_config::{
    FallbackTarget, ModelConfig, ProviderConfig, ProviderService, RequestLogConfig, RetryConfig,
};
use apatracode_core::{ConfigState, Engine, SessionStore};
use apatracode_protocol::{TurnEnd, TurnEvent};
use apatracode_providers::{
    Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream, StopReason,
};
use futures_util::stream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::engine_helpers::*;

fn filter_usage(events: Vec<TurnEvent>) -> Vec<TurnEvent> {
    events
        .into_iter()
        .filter(|event| !matches!(event, TurnEvent::Usage { .. }))
        .collect()
}

async fn fake_openai_server(
    body: &'static str,
) -> (String, tokio::sync::oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        loop {
            let read = sock.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + length {
                    let body = String::from_utf8_lossy(&buf[pos + 4..pos + 4 + length]).to_string();
                    let _ = tx.send(body);
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
        );
        let _ = sock.write_all(response.as_bytes()).await;
    });
    (format!("http://{addr}"), rx)
}

fn engine_with_config(
    provider: Arc<dyn Provider>,
    tag: &str,
    state: ConfigState,
) -> (Engine, PathBuf) {
    let dir = temp_dir(tag);
    let store = SessionStore::new(dir.join("sessions"));
    let engine = Engine::new(provider, registry(), store, "test-model".into()).with_config(state);
    (engine, dir)
}

#[tokio::test]
async fn transient_errors_retry_and_partial_streams_do_not() {
    let provider = Scripted::new(vec![
        vec![Err(ProviderError::Http("429 rate limit".into()))],
        text_reply("ok"),
    ]);
    let (mut engine, _store) = make_engine(provider.clone(), "retry");
    engine.config_state_mut().config.retry = RetryConfig {
        max_retries: 1,
        base_delay_ms: 1,
        stream_stall_timeout_ms: 5000,
    };
    let cwd = temp_dir("retry-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "ok")),
        "{events:?}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Completed
        }
    )));
    assert_eq!(provider.calls().len(), 2);

    let partial = Scripted::new(vec![vec![
        Ok(ProviderEvent::TextDelta("partial".into())),
        Err(ProviderError::Http("429 rate limit".into())),
    ]]);
    let (mut engine, _store) = make_engine(partial.clone(), "retry-partial");
    engine.config_state_mut().config.retry = RetryConfig {
        max_retries: 2,
        base_delay_ms: 1,
        stream_stall_timeout_ms: 5000,
    };
    let cwd = temp_dir("retry-partial-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "partial"))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnFinished {
            reason: TurnEnd::Error
        }
    )));
    assert_eq!(
        partial.calls().len(),
        1,
        "partial stream must not be retried"
    );
}

struct StallFirstProvider {
    calls: AtomicUsize,
}

impl Provider for StallFirstProvider {
    fn stream(&self, _request: ProviderRequest) -> ProviderStream {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Box::pin(stream::pending::<Result<ProviderEvent, ProviderError>>())
        } else {
            Box::pin(stream::iter(text_reply("recovered")))
        }
    }
}

#[tokio::test]
async fn stalled_stream_times_out_and_retries() {
    let provider = Arc::new(StallFirstProvider {
        calls: AtomicUsize::new(0),
    });
    let dir = temp_dir("stall");
    let store = SessionStore::new(dir.join("sessions"));
    let mut engine = Engine::new(provider.clone(), registry(), store, "test-model".into());
    engine.config_state_mut().config.retry = RetryConfig {
        max_retries: 1,
        base_delay_ms: 1,
        stream_stall_timeout_ms: 30,
    };
    let cwd = temp_dir("stall-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "recovered")),
        "{events:?}"
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn quota_error_falls_back_to_configured_target() {
    let primary = Scripted::new(vec![vec![Err(ProviderError::Http(
        "402 insufficient_quota".into(),
    ))]]);
    let (base, request_rx) = fake_openai_server(
        "data: {\"choices\":[{\"delta\":{\"content\":\"from fallback\"}}]}\n\ndata: [DONE]\n\n",
    )
    .await;
    let dir = temp_dir("fallback");
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:test-model".into());
    state.config.fallback = vec![FallbackTarget {
        provider: "local".into(),
        model: "fb-model".into(),
    }];
    state.config.providers.insert(
        "local".into(),
        ProviderConfig {
            name: "Local".into(),
            service: ProviderService::OpenAiCompatible,
            base_url: base,
            enabled: true,
            headers: HashMap::new(),
            proxy: None,
            models: Vec::new(),
        },
    );
    let (mut engine, _dir) = engine_with_config(primary.clone(), "fallback", state);
    let cwd = temp_dir("fallback-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        events.iter().any(
            |event| matches!(event, TurnEvent::ModelFallback { to, .. } if to == "local:fb-model")
        ),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "from fallback")),
        "{events:?}"
    );
    let body = request_rx.await.unwrap();
    assert!(body.contains("\"model\":\"fb-model\""), "{body}");
    assert_eq!(primary.calls().len(), 1, "quota must switch immediately");
}

#[tokio::test]
async fn usage_cost_and_context_breakdown() {
    let provider = Scripted::new(vec![vec![
        Ok(ProviderEvent::TextDelta("hi".into())),
        Ok(ProviderEvent::Usage {
            input_tokens: 1000,
            output_tokens: 500,
            cached_tokens: 100,
        }),
        Ok(ProviderEvent::Finished {
            stop: StopReason::EndTurn,
        }),
    ]]);
    let (mut engine, _store) = make_engine(provider, "usage");
    engine
        .config_state_mut()
        .config
        .providers
        .get_mut("openai")
        .unwrap()
        .models = vec![ModelConfig {
        id: "test-model".into(),
        context_window: Some(128_000),
        reasoning: false,
        vision: false,
        input_price: Some(1.5),
        output_price: Some(6.0),
        cache_input_price: None,
        thinking: None,
        tools: Default::default(),
    }];
    let cwd = temp_dir("usage-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = run_turn_text(&mut engine, &session_id, "go").await;
    let cost = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::Usage {
                input_tokens,
                output_tokens,
                cached_tokens,
                cost,
            } => {
                assert_eq!(
                    (*input_tokens, *output_tokens, *cached_tokens),
                    (1000, 500, 100)
                );
                Some(*cost)
            }
            _ => None,
        })
        .flatten()
        .expect("usage event");
    assert!((cost - 0.0045).abs() < 1e-9, "cost was {cost}");
    let breakdown = engine.session_cost(&session_id).unwrap();
    assert_eq!(breakdown.input_tokens, 1000);
    assert_eq!(breakdown.output_tokens, 500);
    assert_eq!(breakdown.cached_tokens, 100);
    assert!((breakdown.cost_usd.unwrap() - 0.0045).abs() < 1e-9);
    assert!(breakdown.context_tokens > 0);
    assert!(breakdown.tools_tokens > 0);
}

#[tokio::test]
async fn context_limit_is_learned_and_persisted() {
    let provider = Scripted::new(vec![
        vec![Err(ProviderError::Http(
            "maximum context length is 1000 tokens".into(),
        ))],
        text_reply("SUMMARY"),
        text_reply("done"),
    ]);
    let dir = temp_dir("context-learn");
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.compaction.auto = false;
    state.config.compaction.keep_tokens = 500;
    let (mut engine, _store) = engine_with_config(provider.clone(), "context-learn", state);
    let cwd = temp_dir("context-learn-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    let events = filter_usage(run_turn_text(&mut engine, &session_id, "go").await);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ContextCompacted { .. })),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text } if text == "done"))
    );
    assert_eq!(provider.calls().len(), 3);
    let loaded = apatracode_config::load(&dir).unwrap();
    assert_eq!(
        loaded.config.learned_context_windows.get("test-model"),
        Some(&1000)
    );
    assert!(dir.join("config.jsonc").exists());
}

#[tokio::test]
async fn request_log_redacts_secrets_and_records_retry_reasons() {
    let provider = Scripted::new(vec![
        vec![Err(ProviderError::Http(
            "429 rate limit using sk-secret".into(),
        ))],
        text_reply("ok"),
    ]);
    let dir = temp_dir("request-log");
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:test-model".into());
    state.config.retry = RetryConfig {
        max_retries: 1,
        base_delay_ms: 1,
        stream_stall_timeout_ms: 5000,
    };
    state.config.request_log = RequestLogConfig {
        enabled: true,
        include_bodies: true,
        include_headers: false,
        keep_on_device: true,
        paused: false,
        max_entries: 50,
    };
    state
        .credentials
        .keys
        .insert("openai".into(), "sk-secret".into());
    let (mut engine, _store) = engine_with_config(provider, "request-log", state);
    let cwd = temp_dir("request-log-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    let entries = apatracode_providers::debug_log::read_entries(&dir);
    assert!(entries.len() >= 2, "{entries:?}");
    let text = apatracode_providers::debug_log::export_text(&dir);
    assert!(!text.contains("sk-secret"), "secret leaked in log: {text}");
    assert!(text.contains("***"));
    let actions: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["action"].as_str())
        .collect();
    assert!(actions.contains(&"error"), "{actions:?}");
    assert!(actions.contains(&"retry"), "{actions:?}");
    assert!(actions.contains(&"request"), "{actions:?}");
    assert!(entries.iter().any(|entry| entry.get("body").is_some()));
}

#[tokio::test]
async fn request_log_header_capture_masks_auth_and_custom_headers() {
    let provider = Scripted::new(vec![text_reply("ok")]);
    let dir = temp_dir("request-log-headers");
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    state.config.default_model = Some("openai:test-model".into());
    state.config.request_log = RequestLogConfig {
        enabled: true,
        include_bodies: false,
        include_headers: true,
        keep_on_device: true,
        paused: false,
        max_entries: 50,
    };
    let openai = state.config.providers.get_mut("openai").unwrap();
    openai.headers.insert("X-Trace".into(), "abc123".into());
    openai
        .headers
        .insert("X-Api-Secret".into(), "header-secret".into());
    state
        .credentials
        .keys
        .insert("openai".into(), "sk-secret".into());
    let (mut engine, _store) = engine_with_config(provider, "request-log-headers", state);
    let cwd = temp_dir("request-log-headers-cwd");
    let session_id = engine.new_session(&cwd).unwrap();
    run_turn_text(&mut engine, &session_id, "go").await;
    let entries = apatracode_providers::debug_log::read_entries(&dir);
    let entry = entries
        .iter()
        .find(|entry| entry["action"] == "request")
        .expect("request entry");
    assert_eq!(entry["headers"]["X-Trace"], "abc123", "{entry}");
    assert_eq!(entry["headers"]["X-Api-Secret"], "***", "{entry}");
    assert_eq!(entry["headers"]["authorization"], "***", "{entry}");
    let text = apatracode_providers::debug_log::export_text(&dir);
    assert!(!text.contains("sk-secret"), "secret leaked in log: {text}");
    assert!(
        !text.contains("header-secret"),
        "header leaked in log: {text}"
    );
}

#[test]
fn key_pool_patches_merge_by_name_and_sanitized_masks_values() {
    let dir = temp_dir("key-pools");
    let mut state = ConfigState {
        config_path: dir.join("config.jsonc"),
        ..Default::default()
    };
    let provider = |api_keys: serde_json::Value| {
        serde_json::json!({
            "providers": {
                "openai": {
                    "name": "OpenAI",
                    "service": "openai-compatible",
                    "baseUrl": "http://127.0.0.1:1/v1",
                    "apiKeys": api_keys
                }
            }
        })
    };
    state
        .apply_patch(&provider(serde_json::json!([
            {"name": "first", "key": "sk-first-secret-value", "enabled": true},
            {"name": "second", "key": "sk-second-secret-value", "enabled": true}
        ])))
        .unwrap();
    // Names only: stored keys are kept, enabled flag changes, new name carries its own key.
    state
        .apply_patch(&provider(serde_json::json!([
            {"name": "first", "enabled": false},
            {"name": "second"},
            {"name": "third", "key": "sk-third-secret-value"}
        ])))
        .unwrap();
    let pool = &state.credentials.pools["openai"];
    assert_eq!(pool.len(), 3);
    assert_eq!(pool[0].key, "sk-first-secret-value");
    assert!(!pool[0].enabled);
    assert_eq!(pool[1].key, "sk-second-secret-value");
    assert!(pool[1].enabled);
    assert_eq!(pool[2].name, "third");
    // A new name without a key is rejected, and the stored pool stays intact.
    let error = state
        .apply_patch(&provider(serde_json::json!([{"name": "fourth"}])))
        .unwrap_err()
        .to_string();
    assert!(error.contains("needs a key"), "{error}");
    assert_eq!(state.credentials.pools["openai"].len(), 3);

    let sanitized = state.sanitized();
    let text = sanitized.to_string();
    assert!(!text.contains("sk-first-secret-value"), "{text}");
    assert!(!text.contains("sk-second-secret-value"), "{text}");
    assert!(!text.contains("sk-third-secret-value"), "{text}");
    assert_eq!(sanitized["keyPools"]["openai"][0]["name"], "first");
    assert_eq!(sanitized["keyPools"]["openai"][0]["enabled"], false);
    assert_eq!(sanitized["keyPools"]["openai"][0]["masked"], "sk-f…alue");
    assert_eq!(sanitized["hasKey"]["openai"], true);
}
