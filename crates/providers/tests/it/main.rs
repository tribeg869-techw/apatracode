use apatracode_providers::{
    Anthropic, Gemini, Message, OpenAiCompat, Provider, ProviderError, ProviderEvent,
    ProviderRequest, StopReason,
};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const BODY: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
    "data: [DONE]\n\n"
);

async fn serve_once(body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
        );
        let _ = sock.write_all(response.as_bytes()).await;
        let _ = sock.flush().await;
    });
    format!("http://{addr}")
}

fn request() -> ProviderRequest {
    ProviderRequest {
        model: "test-model".into(),
        messages: vec![Message::user("hello")],
        tools: vec![],
        system: None,
    }
}

#[tokio::test]
async fn stream_parses_text_tool_calls_and_finish() {
    let base = serve_once(BODY).await;
    let provider = OpenAiCompat::new(base, None, "test-model".into());
    let mut stream = provider.stream(request());
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("stream item"));
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Hello".into()),
            ProviderEvent::ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            },
            ProviderEvent::Finished {
                stop: StopReason::ToolCalls
            },
        ]
    );
}

#[tokio::test]
async fn truncated_stream_reports_an_error() {
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
        );
        let _ = sock.write_all(response.as_bytes()).await;
        let _ = sock.shutdown().await;
    });
    let provider = OpenAiCompat::new(format!("http://{addr}"), None, "test-model".into());
    let mut stream = provider.stream(request());
    let mut events = Vec::new();
    let mut saw_error = false;
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => events.push(event),
            Err(_) => saw_error = true,
        }
    }
    assert_eq!(events, vec![ProviderEvent::TextDelta("partial".into())]);
    assert!(
        saw_error,
        "stream ended without [DONE] must report an error"
    );
}

#[tokio::test]
async fn invalid_tool_argument_json_still_emits_a_tool_call() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"not json\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let base = serve_once(body).await;
    let provider = OpenAiCompat::new(base, None, "test-model".into());
    let mut stream = provider.stream(request());
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("stream item"));
    }
    assert!(
        events.iter().any(|event| matches!(
            event,
            ProviderEvent::ToolCall { id, name, arguments }
                if id == "c1" && name == "read_file" && arguments.is_null()
        )),
        "got: {events:?}"
    );
}

const ANTHROPIC_BODY: &str = concat!(
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

const GEMINI_BODY: &str = concat!(
    "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello \"}]}}]}\n\n",
    "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"a.rs\"}}}]}}]}\n\n",
    "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[]},\"finishReason\":\"STOP\"}]}\n\n",
);

#[tokio::test]
async fn anthropic_stream_parses_text_tool_calls_and_finish() {
    let base = serve_once(ANTHROPIC_BODY).await;
    let provider = Anthropic::new(base, Some("key".into()), "claude-test".into());
    let mut stream = provider.stream(request());
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("stream item"));
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::ToolCall {
                id: "toolu_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            },
            ProviderEvent::TextDelta("Hi".into()),
            ProviderEvent::Finished {
                stop: StopReason::ToolCalls
            },
        ]
    );
}

#[tokio::test]
async fn gemini_stream_parses_text_tool_calls_and_finish() {
    let base = serve_once(GEMINI_BODY).await;
    let provider = Gemini::new(base, Some("key".into()), "gemini-test".into());
    let mut stream = provider.stream(request());
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("stream item"));
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Hello ".into()),
            ProviderEvent::ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            },
            ProviderEvent::Finished {
                stop: StopReason::ToolCalls
            },
        ]
    );
}

const ANTHROPIC_TRUNCATED: &str = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n";

const GEMINI_TRUNCATED: &str = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"partial\"}]}}]}\n\n";

#[tokio::test]
async fn anthropic_truncated_stream_reports_error() {
    let base = serve_once(ANTHROPIC_TRUNCATED).await;
    let provider = Anthropic::new(base, Some("key".into()), "claude-test".into());
    let mut stream = provider.stream(request());
    let mut saw_error = false;
    while let Some(item) = stream.next().await {
        if matches!(item, Err(ProviderError::Truncated)) {
            saw_error = true;
        }
    }
    assert!(saw_error, "truncated anthropic stream must report an error");
}

#[tokio::test]
async fn gemini_truncated_stream_reports_error() {
    let base = serve_once(GEMINI_TRUNCATED).await;
    let provider = Gemini::new(base, Some("key".into()), "gemini-test".into());
    let mut stream = provider.stream(request());
    let mut saw_error = false;
    while let Some(item) = stream.next().await {
        if matches!(item, Err(ProviderError::Truncated)) {
            saw_error = true;
        }
    }
    assert!(saw_error, "truncated gemini stream must report an error");
}

#[test]
fn factory_requires_keys_for_hosted_services_but_not_local() {
    use apatracode_config::{ProviderService, ResolvedModel};

    for service in [
        ProviderService::Anthropic,
        ProviderService::Gemini,
        ProviderService::OpenRouter,
    ] {
        let resolved = ResolvedModel {
            provider_id: "p".into(),
            service,
            model: "m".into(),
            base_url: "http://127.0.0.1:1".into(),
            api_key: None,
            api_keys: Vec::new(),
            headers: std::collections::HashMap::new(),
            proxy: None,
            thinking: None,
        };
        let error = apatracode_providers::try_from_resolved(&resolved)
            .err()
            .expect("missing key must fail");
        assert!(error.to_string().contains("missing API key"));
    }

    let local = ResolvedModel {
        provider_id: "local".into(),
        service: ProviderService::OpenAiCompatible,
        model: "m".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: None,
        api_keys: Vec::new(),
        headers: std::collections::HashMap::new(),
        proxy: None,
        thinking: None,
    };
    assert!(apatracode_providers::try_from_resolved(&local).is_ok());
}

async fn capture_one(
    response_body: &'static str,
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
                    let _ = tx.send(format!("{head}\r\n\r\n{body}"));
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{response_body}"
        );
        let _ = sock.write_all(response.as_bytes()).await;
    });
    (format!("http://{addr}"), rx)
}

#[test]
fn catalog_parsers_and_cache_fallback() {
    use apatracode_providers::catalog::{
        ModelInfo, parse_anthropic_models, parse_gemini_models, parse_models_dev,
        parse_openai_models, read_cache, write_cache,
    };
    let openai = parse_openai_models(&serde_json::json!({
        "data": [{
            "id": "gpt-x",
            "context_length": 128000,
            "pricing": {"prompt": "0.000001", "completion": "0.000002"},
            "supported_parameters": ["reasoning"],
            "architecture": {"input_modalities": ["text", "image"]}
        }]
    }));
    assert_eq!(openai[0].id, "gpt-x");
    assert_eq!(openai[0].context_window, Some(128000));
    assert!(openai[0].reasoning);
    assert!(openai[0].vision);
    assert!((openai[0].input_price.unwrap() - 1.0).abs() < 1e-9);
    assert!((openai[0].output_price.unwrap() - 2.0).abs() < 1e-9);

    let anthropic = parse_anthropic_models(&serde_json::json!({
        "data": [{"id": "claude", "max_input_tokens": 200000}]
    }));
    assert_eq!(anthropic[0].context_window, Some(200000));

    let gemini = parse_gemini_models(&serde_json::json!({
        "models": [{"name": "models/gemini-2.5-pro", "inputTokenLimit": 1048576}]
    }));
    assert_eq!(gemini[0].id, "gemini-2.5-pro");
    assert_eq!(gemini[0].context_window, Some(1048576));
    assert!(gemini[0].reasoning);

    let dev = parse_models_dev(
        &serde_json::json!({
            "providers": {
                "anthropic": {
                    "models": {
                        "claude-a": {
                            "cost": {"input": 3.0, "output": 15.0},
                            "limit": {"context": 200000},
                            "reasoning": true,
                            "modalities": {"input": ["text", "image"]}
                        }
                    }
                }
            }
        }),
        apatracode_config::ProviderService::Anthropic,
    );
    assert_eq!(dev[0].id, "claude-a");
    assert_eq!(dev[0].context_window, Some(200000));
    assert!(dev[0].reasoning && dev[0].vision);
    assert_eq!(dev[0].input_price, Some(3.0));

    let dir = std::env::temp_dir().join(format!(
        "catalog-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let models = vec![ModelInfo {
        id: "cached".into(),
        context_window: Some(32000),
        reasoning: false,
        vision: true,
        input_price: None,
        output_price: None,
    }];
    write_cache(&dir, "local", &models);
    assert_eq!(read_cache(&dir, "local", Some(3600)).unwrap(), models);
    assert_eq!(read_cache(&dir, "local", None).unwrap(), models);
    assert!(read_cache(&dir, "missing", None).is_none());
}

#[test]
fn fallback_classification_and_context_limit_parsing() {
    use apatracode_providers::fallback::{FailureKind, classify_text, parse_context_limit};
    assert_eq!(
        classify_text("http error: 429 Too Many Requests"),
        FailureKind::RateLimit
    );
    assert_eq!(
        classify_text("http error: 402 insufficient_quota"),
        FailureKind::Quota
    );
    assert_eq!(
        classify_text("http error: 503 service unavailable"),
        FailureKind::Temporary
    );
    assert_eq!(
        classify_text("http error: 401 invalid api key"),
        FailureKind::Auth
    );
    assert_eq!(
        classify_text("maximum context length exceeded"),
        FailureKind::ContextTooLong
    );
    assert_eq!(classify_text("something odd"), FailureKind::Other);

    assert_eq!(
        parse_context_limit("This model's maximum context length is 128,000 tokens"),
        Some(128000)
    );
    assert_eq!(
        parse_context_limit("context window of 32768 exceeded"),
        Some(32768)
    );
    assert_eq!(parse_context_limit("too long"), None);
    assert_eq!(parse_context_limit("limit of 12 tokens"), None);
}

#[test]
fn debug_log_redacts_masks_and_limits_entries() {
    use apatracode_config::RequestLogConfig;
    use apatracode_providers::debug_log::{
        append_entry, clear, export_text, mask_headers, read_entries, redact_value,
    };
    let mut headers = std::collections::BTreeMap::new();
    headers.insert("Authorization".to_string(), "Bearer secret".to_string());
    headers.insert("X-Api-Key".to_string(), "key-value".to_string());
    headers.insert("X-Trace".to_string(), "trace-1".to_string());
    let masked = mask_headers(&headers);
    assert_eq!(masked["Authorization"], "***");
    assert_eq!(masked["X-Api-Key"], "***");
    assert_eq!(masked["X-Trace"], "trace-1");

    let value = redact_value(
        &serde_json::json!({"messages": [{"content": "uses sk-secret here"}], "headers": {"a": "sk-secret"}}),
        &["sk-secret".to_string()],
    );
    assert!(!value.to_string().contains("sk-secret"));
    assert!(value.to_string().contains("***"));

    let dir = std::env::temp_dir().join(format!(
        "log-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut config = RequestLogConfig {
        enabled: false,
        ..Default::default()
    };
    append_entry(&dir, &config, serde_json::json!({"action": "request"}), &[]);
    assert!(read_entries(&dir).is_empty());

    config.enabled = true;
    config.max_entries = 2;
    for i in 0..3 {
        append_entry(
            &dir,
            &config,
            serde_json::json!({"action": "request", "n": i}),
            &[],
        );
    }
    let entries = read_entries(&dir);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["n"], 1);
    assert_eq!(entries[1]["n"], 2);
    assert!(export_text(&dir).contains("\"n\": 2"));
    clear(&dir);
    assert!(read_entries(&dir).is_empty());
}

#[tokio::test]
async fn key_rotation_custom_headers_and_thinking_body() {
    use apatracode_providers::{HttpOptions, KeyRing, OpenAiCompat, Provider};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (capture_tx, mut capture_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        for index in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let read = sock.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&buf).to_string();
            let _ = capture_tx.send(request);
            if index == 0 {
                let body = "{\"error\":\"invalid key bad-key\"}";
                let response = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(response.as_bytes()).await;
            } else {
                let body =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(response.as_bytes()).await;
            }
            let _ = sock.flush().await;
        }
    });

    let ring = KeyRing::new(vec!["bad-key".into(), "good-key".into()]);
    let options = HttpOptions {
        headers: std::collections::HashMap::from([("X-Custom".to_string(), "yes".to_string())]),
        proxy: None,
        thinking: Some("medium".into()),
    };
    let provider =
        OpenAiCompat::with_options(format!("http://{addr}"), ring, "m".into(), options, false);
    let mut stream = provider.stream(request());
    let mut texts = Vec::new();
    while let Some(item) = stream.next().await {
        if let ProviderEvent::TextDelta(text) = item.unwrap() {
            texts.push(text);
        }
    }
    assert_eq!(texts, vec!["ok"]);
    let first = capture_rx.recv().await.unwrap();
    let second = capture_rx.recv().await.unwrap();
    assert!(
        first
            .to_ascii_lowercase()
            .contains("authorization: bearer bad-key"),
        "{first}"
    );
    assert!(
        first.to_ascii_lowercase().contains("x-custom: yes"),
        "{first}"
    );
    assert!(
        second
            .to_ascii_lowercase()
            .contains("authorization: bearer good-key"),
        "{second}"
    );
    assert!(
        first.contains("reasoning_effort") || first.contains("\"medium\""),
        "{first}"
    );
}

#[tokio::test]
async fn thinking_bodies_and_usage_for_each_service() {
    use apatracode_providers::{Anthropic, Gemini, OpenAiCompat, Provider};
    use futures_util::StreamExt;

    let (base, req_rx) = capture_one("data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":2}}}\n\ndata: [DONE]\n\n").await;
    let openai = OpenAiCompat::new(base, Some("key".into()), "m".into());
    let mut stream = openai.stream(request());
    let mut usage = None;
    while let Some(item) = stream.next().await {
        if let ProviderEvent::Usage {
            input_tokens,
            output_tokens,
            cached_tokens,
        } = item.unwrap()
        {
            usage = Some((input_tokens, output_tokens, cached_tokens));
        }
    }
    assert_eq!(usage, Some((10, 4, 2)));
    let req = req_rx.await.unwrap();
    assert!(req.contains("include_usage"));

    let anthropic_body = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":20,\"cache_read_input_tokens\":5}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let (base, req_rx) = capture_one(anthropic_body).await;
    let anthropic = Anthropic::new(base, Some("key".into()), "claude".into());
    let mut stream = anthropic.stream(request());
    let mut usage = None;
    while let Some(item) = stream.next().await {
        if let ProviderEvent::Usage {
            input_tokens,
            output_tokens,
            cached_tokens,
        } = item.unwrap()
        {
            usage = Some((input_tokens, output_tokens, cached_tokens));
        }
    }
    assert_eq!(usage, Some((20, 7, 5)));
    let req = req_rx.await.unwrap();
    assert!(req.contains("\"model\":\"test-model\""));

    let gemini_body = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":30,\"candidatesTokenCount\":8,\"cachedContentTokenCount\":3}}\n\n";
    let (base, _req_rx) = capture_one(gemini_body).await;
    let gemini = Gemini::new(base, Some("key".into()), "gemini-2.5-pro".into());
    let mut stream = gemini.stream(request());
    let mut usage = None;
    while let Some(item) = stream.next().await {
        if let ProviderEvent::Usage {
            input_tokens,
            output_tokens,
            cached_tokens,
        } = item.unwrap()
        {
            usage = Some((input_tokens, output_tokens, cached_tokens));
        }
    }
    assert_eq!(usage, Some((30, 8, 3)));
}

#[tokio::test]
async fn thinking_levels_map_to_provider_request_fields() {
    use apatracode_providers::{Anthropic, Gemini, HttpOptions, KeyRing, OpenAiCompat, Provider};
    use futures_util::StreamExt;

    fn req() -> ProviderRequest {
        ProviderRequest {
            model: "m".into(),
            messages: vec![Message::user("hi")],
            tools: vec![],
            system: None,
        }
    }
    async fn drain(mut stream: apatracode_providers::ProviderStream) {
        while let Some(item) = stream.next().await {
            let _ = item;
        }
    }
    let openai_body = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n";
    let thinking = Some("high".to_string());

    let (base, rx) = capture_one(openai_body).await;
    let provider = OpenAiCompat::with_options(
        base,
        KeyRing::new(vec!["k".into()]),
        "m".into(),
        HttpOptions {
            thinking: thinking.clone(),
            ..Default::default()
        },
        false,
    );
    drain(provider.stream(req())).await;
    let request = rx.await.unwrap();
    assert!(
        request.contains("\"reasoning_effort\":\"high\""),
        "{request}"
    );

    let (base, rx) = capture_one(openai_body).await;
    let provider = OpenAiCompat::with_options(
        base,
        KeyRing::new(vec!["k".into()]),
        "m".into(),
        HttpOptions {
            thinking: thinking.clone(),
            ..Default::default()
        },
        true,
    );
    drain(provider.stream(req())).await;
    let request = rx.await.unwrap();
    assert!(
        request.contains("\"reasoning\":{\"effort\":\"high\"}"),
        "{request}"
    );

    let anthropic_body = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let (base, rx) = capture_one(anthropic_body).await;
    let provider = Anthropic::with_options(
        base,
        KeyRing::new(vec!["k".into()]),
        "m".into(),
        HttpOptions {
            thinking: thinking.clone(),
            ..Default::default()
        },
    );
    drain(provider.stream(req())).await;
    let request = rx.await.unwrap();
    assert!(request.contains("\"thinking\""), "{request}");
    assert!(request.contains("\"type\":\"enabled\""), "{request}");
    assert!(request.contains("\"budget_tokens\":8192"), "{request}");
    assert!(request.contains("\"max_tokens\":9216"), "{request}");

    let gemini_body = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\"}]}\n\n";
    let (base, rx) = capture_one(gemini_body).await;
    let provider = Gemini::with_options(
        base,
        KeyRing::new(vec!["k".into()]),
        "m".into(),
        HttpOptions {
            thinking,
            ..Default::default()
        },
    );
    drain(provider.stream(req())).await;
    let request = rx.await.unwrap();
    assert!(request.contains("\"thinkingBudget\":8192"), "{request}");
}

#[tokio::test]
async fn provider_errors_redact_api_keys() {
    use apatracode_providers::{OpenAiCompat, Provider};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = sock.read(&mut buf).await;
        let body = "{\"error\":\"rejected key sk-secret\"}";
        let response = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(response.as_bytes()).await;
    });
    let provider = OpenAiCompat::new(
        format!("http://{addr}"),
        Some("sk-secret".into()),
        "m".into(),
    );
    let mut stream = provider.stream(ProviderRequest {
        model: "m".into(),
        messages: vec![Message::user("hi")],
        tools: vec![],
        system: None,
    });
    let mut error_text = String::new();
    while let Some(item) = stream.next().await {
        if let Err(error) = item {
            error_text = error.to_string();
        }
    }
    assert!(error_text.contains("***"), "{error_text}");
    assert!(!error_text.contains("sk-secret"), "{error_text}");
}

#[tokio::test]
async fn system_prompt_maps_to_each_service() {
    use apatracode_providers::{Anthropic, Gemini, OpenAiCompat, Provider};
    use futures_util::StreamExt;
    async fn drain(mut stream: apatracode_providers::ProviderStream) {
        while let Some(item) = stream.next().await {
            let _ = item;
        }
    }
    fn with_system() -> ProviderRequest {
        ProviderRequest {
            model: "m".into(),
            messages: vec![Message::user("hi")],
            tools: vec![],
            system: Some("SYS RULE".into()),
        }
    }
    let (base, rx) =
        capture_one("data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n")
            .await;
    drain(OpenAiCompat::new(base, Some("k".into()), "m".into()).stream(with_system())).await;
    let request = rx.await.unwrap();
    assert!(request.contains("\"role\":\"system\""), "{request}");
    assert!(request.contains("SYS RULE"), "{request}");

    let (base, rx) =
        capture_one("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n").await;
    drain(Anthropic::new(base, Some("k".into()), "m".into()).stream(with_system())).await;
    let request = rx.await.unwrap();
    assert!(request.contains("\"system\":\"SYS RULE\""), "{request}");

    let (base, rx) = capture_one("data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\"}]}\n\n").await;
    drain(Gemini::new(base, Some("k".into()), "m".into()).stream(with_system())).await;
    let request = rx.await.unwrap();
    assert!(request.contains("systemInstruction"), "{request}");
    assert!(request.contains("SYS RULE"), "{request}");
}

#[tokio::test]
async fn reasoning_content_streams_as_thinking_delta() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let base = serve_once(body).await;
    let provider = OpenAiCompat::new(base, None, "test-model".into());
    let mut stream = provider.stream(request());
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("stream item"));
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::ThinkingDelta("plan".into()),
            ProviderEvent::TextDelta("answer".into()),
            ProviderEvent::Finished {
                stop: StopReason::EndTurn
            },
        ]
    );
}

#[test]
fn tool_arguments_repair_common_model_slips() {
    use apatracode_providers::tool_args::parse_tool_arguments;
    use serde_json::json;

    assert_eq!(parse_tool_arguments("").unwrap(), json!({}));
    assert_eq!(
        parse_tool_arguments("{\"path\":\"a.rs\"}").unwrap(),
        json!({"path": "a.rs"})
    );
    assert_eq!(
        parse_tool_arguments("```json\n{\"path\":\"a.rs\",}\n```").unwrap(),
        json!({"path": "a.rs"})
    );
    assert_eq!(
        parse_tool_arguments("Here is the call: {\"path\":\"a.rs\"} thanks").unwrap(),
        json!({"path": "a.rs"})
    );
    assert_eq!(
        parse_tool_arguments("{\"path\":\"a.rs\" // note\n}").unwrap(),
        json!({"path": "a.rs"})
    );
    assert_eq!(
        parse_tool_arguments("{“path”:“a.rs”}").unwrap(),
        json!({"path": "a.rs"})
    );
    assert_eq!(
        parse_tool_arguments("\"{\\\"path\\\":\\\"a.rs\\\"}\"").unwrap(),
        json!({"path": "a.rs"})
    );
    assert!(parse_tool_arguments("not json at all").is_none());
}

#[tokio::test]
async fn anthropic_marks_last_tool_with_prompt_cache_breakpoint() {
    use apatracode_providers::{Anthropic, Provider, ProviderRequest, ToolSchema};
    let (base, rx) =
        capture_one("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n").await;
    let request = ProviderRequest {
        model: "m".into(),
        messages: vec![Message::user("hi")],
        tools: vec![ToolSchema {
            name: "read_file".into(),
            description: "read".into(),
            parameters: serde_json::json!({"type": "object"}),
        }],
        system: None,
    };
    let mut stream = Anthropic::new(base, Some("k".into()), "m".into()).stream(request);
    while let Some(item) = stream.next().await {
        let _ = item;
    }
    let body = rx.await.unwrap();
    assert!(
        body.contains("\"cache_control\":{\"type\":\"ephemeral\"}"),
        "{body}"
    );
    assert!(body.contains("\"name\":\"read_file\""), "{body}");
}

#[tokio::test]
async fn replay_provider_serves_cassette_events_and_roundtrips() {
    use apatracode_providers::replay::ReplayProvider;
    use apatracode_providers::{Provider, ProviderEvent, StopReason};

    let cassette = include_str!("../fixtures/basic_tool_call.json");
    let provider = ReplayProvider::from_cassette(cassette).unwrap();
    let roundtrip = ReplayProvider::from_cassette(&provider.to_cassette().to_string()).unwrap();
    let mut stream = roundtrip.stream(request());
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("replay event"));
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::ThinkingDelta("read the file first ".into()),
            ProviderEvent::TextDelta("Checking ".into()),
            ProviderEvent::TextDelta("a.rs".into()),
            ProviderEvent::ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            },
            ProviderEvent::Usage {
                input_tokens: 42,
                output_tokens: 7,
                cached_tokens: 12,
            },
            ProviderEvent::Finished {
                stop: StopReason::ToolCalls,
            },
        ]
    );
    assert!(ReplayProvider::from_cassette("not json").is_err());
    assert!(ReplayProvider::from_cassette("{\"events\":[{\"type\":\"nope\"}]}").is_err());
}

#[tokio::test]
async fn gateway_models_discovery_uses_provider_auth_and_parses_context() {
    use apatracode_config::ProviderService;
    use apatracode_providers::catalog::fetch_catalog;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let mut request = String::new();
        loop {
            let read = sock.read(&mut buf).await.unwrap();
            if read == 0 {
                break;
            }
            request.push_str(&String::from_utf8_lossy(&buf[..read]));
            if request.contains("\r\n\r\n") {
                break;
            }
        }
        let body = r#"{"data":[{"id":"custom-model","context_length":32000}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(response.as_bytes()).await;
        let _ = sock.flush().await;
        request
    });
    let base = format!("http://{addr}/v1");
    let models = fetch_catalog(
        ProviderService::OpenAiCompatible,
        &base,
        Some("gateway-key"),
    )
    .await
    .unwrap();
    assert_eq!(models[0].id, "custom-model");
    assert_eq!(models[0].context_window, Some(32_000));
    let request = captured.await.unwrap();
    assert!(request.starts_with("GET /v1/models "), "{request}");
    let lower = request.to_lowercase();
    assert!(
        lower.contains("authorization: bearer gateway-key"),
        "{request}"
    );
}
