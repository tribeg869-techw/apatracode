//! Web tools: `web_fetch`, `http_request`, `web_search`.

use std::time::Duration;

use apatracode_config::{WebSearchConfig, WebSearchKind, WebSearchProvider};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};

use crate::net::{
    MAX_RESPONSE_BYTES, client_no_redirect_for, extract_html_text, extract_image_urls,
    read_body_limited, validate_url_resolved,
};
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

fn page_text(text: &str, offset: usize, limit: usize) -> String {
    let total = text.chars().count();
    let slice: String = text.chars().skip(offset).take(limit).collect();
    if offset + limit < total {
        format!(
            "{slice}\n… truncated (showing chars {}-{} of {total}; next_offset={})",
            offset + 1,
            offset + slice.chars().count(),
            offset + limit
        )
    } else {
        slice
    }
}

pub struct WebFetchTool;

#[async_trait::async_trait]
impl Tool for WebFetchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "web_fetch",
            description: "Fetch a public URL and return readable text with paging, find and image URLs.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "offset": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50000},
                    "find": {"type": "string"}
                },
                "required": ["url"]
            }),
            risk: Risk::Execute,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("fetch {}", args["url"].as_str().unwrap_or("?"))
    }

    async fn execute(&self, args: Value, _cwd: &std::path::Path) -> Result<ToolOutput, ToolError> {
        let url = args["url"]
            .as_str()
            .ok_or_else(|| ToolError("web_fetch needs `url`".into()))?;
        let target = validate_url_resolved(url).await?;
        let parsed = target.url.clone();
        let client = client_no_redirect_for(&target);
        let response = client
            .get(parsed)
            .send()
            .await
            .map_err(|error| ToolError(format!("request failed: {error}")))?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            return Ok(ToolOutput {
                content: format!(
                    "redirect {status} to {location} (redirects are not followed automatically)"
                ),
            });
        }
        if !status.is_success() {
            return Err(ToolError(format!("HTTP {status}")));
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = read_body_limited(response, MAX_RESPONSE_BYTES).await?;
        let is_pdf = content_type.contains("application/pdf") || bytes.starts_with(b"%PDF");
        let body = if is_pdf {
            String::new()
        } else {
            String::from_utf8_lossy(&bytes).to_string()
        };
        let is_html =
            !is_pdf && (content_type.contains("text/html") || content_type.contains("xhtml"));
        let images = if is_html {
            extract_image_urls(&body)
        } else {
            Vec::new()
        };
        let mut text = if is_pdf {
            crate::net::extract_pdf_text(&bytes).map_err(ToolError)?
        } else if is_html {
            extract_html_text(&body)
        } else if content_type.starts_with("text/")
            || content_type.contains("json")
            || content_type.contains("xml")
            || content_type.contains("javascript")
        {
            body
        } else {
            return Err(ToolError(format!(
                "unsupported content type `{content_type}`"
            )));
        };
        if let Some(find) = args["find"].as_str().filter(|find| !find.trim().is_empty()) {
            let needle = find.to_lowercase();
            let lines: Vec<&str> = text.lines().collect();
            let mut passages = Vec::new();
            for (index, line) in lines.iter().enumerate() {
                if line.to_lowercase().contains(&needle) {
                    let start = index.saturating_sub(1);
                    let end = (index + 2).min(lines.len());
                    passages.push(lines[start..end].join("\n"));
                    if passages.len() >= 5 {
                        break;
                    }
                }
            }
            text = if passages.is_empty() {
                format!("No passages matched `{find}`.")
            } else {
                passages.join("\n---\n")
            };
        }
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = args["limit"]
            .as_u64()
            .map_or(20_000, |n| n.clamp(1, 50_000)) as usize;
        let mut content = page_text(&text, offset, limit);
        if !images.is_empty() {
            content.push_str("\n\nImage URLs:\n");
            content.push_str(&images.join("\n"));
        }
        Ok(ToolOutput { content })
    }
}

pub struct HttpRequestTool;

#[async_trait::async_trait]
impl Tool for HttpRequestTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "http_request",
            description: "Send an HTTP request to a public address; redirects are not followed.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "method": {"type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE"]},
                    "headers": {"type": "object"},
                    "body": {"type": "string"}
                },
                "required": ["url"]
            }),
            risk: Risk::Execute,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!(
            "{} {}",
            args["method"].as_str().unwrap_or("GET"),
            args["url"].as_str().unwrap_or("?")
        )
    }

    async fn execute(&self, args: Value, _cwd: &std::path::Path) -> Result<ToolOutput, ToolError> {
        let url = args["url"]
            .as_str()
            .ok_or_else(|| ToolError("http_request needs `url`".into()))?;
        let target = validate_url_resolved(url).await?;
        let parsed = target.url.clone();
        let method = args["method"]
            .as_str()
            .unwrap_or("GET")
            .to_ascii_uppercase();
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| ToolError(format!("invalid method `{method}`")))?;
        if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
            return Err(ToolError(
                "method must be GET, POST, PUT, PATCH or DELETE".into(),
            ));
        }
        let mut headers = HeaderMap::new();
        if let Some(custom) = args["headers"].as_object() {
            for (name, value) in custom {
                let lower = name.to_ascii_lowercase();
                if matches!(lower.as_str(), "host" | "content-length" | "connection") {
                    return Err(ToolError(format!("header `{name}` is not allowed")));
                }
                let header_name = HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| ToolError(format!("invalid header name `{name}`")))?;
                let header_value = HeaderValue::from_str(value.as_str().unwrap_or_default())
                    .map_err(|_| ToolError(format!("invalid header value for `{name}`")))?;
                headers.insert(header_name, header_value);
            }
        }
        let client = client_no_redirect_for(&target);
        let mut request = client.request(method, parsed).headers(headers);
        if let Some(body) = args["body"].as_str() {
            request = request.body(body.to_string());
        }
        let response = request
            .send()
            .await
            .map_err(|error| ToolError(format!("request failed: {error}")))?;
        let status = response.status();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let bytes = read_body_limited(response, 1024 * 1024).await?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        let limit = if status.is_success() { 100_000 } else { 2_000 };
        let truncated: String = text.chars().take(limit).collect();
        let mut content = format!("status: {status}\ncontent-type: {content_type}\n");
        if let Some(location) = location {
            content.push_str(&format!("location: {location}\n"));
        }
        content.push('\n');
        content.push_str(&truncated);
        if text.chars().count() > limit {
            content.push_str("\n… truncated");
        }
        Ok(ToolOutput { content })
    }
}

pub struct WebSearchTool {
    pub config: WebSearchConfig,
}

impl WebSearchTool {
    fn providers(&self) -> Vec<WebSearchProvider> {
        if !self.config.providers.is_empty() {
            return self.config.providers.clone();
        }
        let mut providers = Vec::new();
        if std::env::var("TAVILY_API_KEY").is_ok_and(|key| !key.is_empty()) {
            providers.push(WebSearchProvider {
                name: "tavily".into(),
                url: "https://api.tavily.com/search".into(),
                api_key_env: Some("TAVILY_API_KEY".into()),
                kind: WebSearchKind::Tavily,
            });
        }
        if std::env::var("BRAVE_SEARCH_API_KEY").is_ok_and(|key| !key.is_empty()) {
            providers.push(WebSearchProvider {
                name: "brave".into(),
                url: "https://api.search.brave.com/res/v1/web/search".into(),
                api_key_env: Some("BRAVE_SEARCH_API_KEY".into()),
                kind: WebSearchKind::Brave,
            });
        }
        providers
    }
}

fn parse_results(kind: WebSearchKind, value: &Value) -> Vec<(String, String, String)> {
    let items = match kind {
        WebSearchKind::Tavily => value["results"].as_array(),
        WebSearchKind::Brave => value["web"]["results"].as_array(),
    };
    let mut out = Vec::new();
    for item in items.into_iter().flatten() {
        let title = item["title"].as_str().unwrap_or("").to_string();
        let url = item["url"].as_str().unwrap_or("").to_string();
        let snippet = if kind == WebSearchKind::Tavily {
            item["content"].as_str()
        } else {
            item["description"].as_str()
        }
        .unwrap_or("")
        .to_string();
        if !url.is_empty() {
            out.push((title, url, snippet));
        }
    }
    out
}

#[async_trait::async_trait]
impl Tool for WebSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "web_search",
            description: "Search the web through configured providers, falling through on failures.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 10}
                },
                "required": ["query"]
            }),
            risk: Risk::Execute,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("search {}", args["query"].as_str().unwrap_or("?"))
    }

    async fn execute(&self, args: Value, _cwd: &std::path::Path) -> Result<ToolOutput, ToolError> {
        let query = args["query"]
            .as_str()
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .ok_or_else(|| ToolError("web_search needs a non-empty `query`".into()))?;
        let max_results = args["max_results"].as_u64().map_or(5, |n| n.clamp(1, 10));
        let providers = self.providers();
        if providers.is_empty() {
            return Err(ToolError(
                "no web search provider configured (set webSearch in config or TAVILY_API_KEY / BRAVE_SEARCH_API_KEY)".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let mut errors = Vec::new();
        for provider in providers {
            let key = provider
                .api_key_env
                .as_deref()
                .and_then(|name| std::env::var(name).ok())
                .filter(|key| !key.is_empty());
            if provider.api_key_env.is_some() && key.is_none() {
                errors.push(format!("{}: missing API key", provider.name));
                continue;
            }
            let result = match provider.kind {
                WebSearchKind::Tavily => {
                    let mut body = json!({ "query": query, "max_results": max_results });
                    if let Some(key) = &key {
                        body["api_key"] = json!(key);
                    }
                    client
                        .post(&provider.url)
                        .json(&body)
                        .send()
                        .await
                        .and_then(|response| response.error_for_status())
                }
                WebSearchKind::Brave => {
                    let mut request = client
                        .get(&provider.url)
                        .query(&[("q", query), ("count", &max_results.to_string())]);
                    if let Some(key) = &key {
                        request = request.header("X-Subscription-Token", key);
                    }
                    request
                        .send()
                        .await
                        .and_then(|response| response.error_for_status())
                }
            };
            let response = match result {
                Ok(response) => response,
                Err(error) => {
                    errors.push(format!("{}: {error}", provider.name));
                    continue;
                }
            };
            let value: Value = match response.json().await {
                Ok(value) => value,
                Err(error) => {
                    errors.push(format!("{}: invalid JSON: {error}", provider.name));
                    continue;
                }
            };
            let results = parse_results(provider.kind, &value);
            if results.is_empty() {
                errors.push(format!("{}: no results", provider.name));
                continue;
            }
            let mut lines = vec![format!("provider: {}", provider.name)];
            for (index, (title, url, snippet)) in results.iter().enumerate() {
                lines.push(format!("{}. {title}\n   {url}\n   {snippet}", index + 1));
            }
            return Ok(ToolOutput {
                content: lines.join("\n"),
            });
        }
        Err(ToolError(format!(
            "all web search providers failed: {}",
            errors.join("; ")
        )))
    }
}
