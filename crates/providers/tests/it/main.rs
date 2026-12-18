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
    };
    assert!(apatracode_providers::try_from_resolved(&local).is_ok());
}
