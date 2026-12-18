//! Failure classification, retry policy and context-limit parsing.

use crate::ProviderError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    RateLimit,
    Quota,
    Temporary,
    ContextTooLong,
    Auth,
    Other,
}

pub fn classify_error(error: &ProviderError) -> FailureKind {
    let text = error.to_string().to_ascii_lowercase();
    if text.contains("too long")
        || text.contains("context")
        || text.contains("maximum")
        || text.contains("token limit")
        || text.contains("length")
    {
        return FailureKind::ContextTooLong;
    }
    if text.contains("insufficient_quota")
        || text.contains("quota")
        || text.contains("credit")
        || text.contains("billing")
        || text.contains("402")
    {
        return FailureKind::Quota;
    }
    if text.contains("429")
        || text.contains("rate limit")
        || text.contains("too many requests")
        || text.contains("overloaded")
    {
        return FailureKind::RateLimit;
    }
    if text.contains("401")
        || text.contains("403")
        || text.contains("invalid api key")
        || text.contains("unauthorized")
        || text.contains("forbidden")
    {
        return FailureKind::Auth;
    }
    if text.contains("500")
        || text.contains("502")
        || text.contains("503")
        || text.contains("504")
        || text.contains("timed out")
        || text.contains("timeout")
        || text.contains("stalled")
        || text.contains("connection")
        || text.contains("temporarily")
        || text.contains("truncated")
        || text.contains("ended before")
    {
        return FailureKind::Temporary;
    }
    FailureKind::Other
}

pub fn classify_text(text: &str) -> FailureKind {
    classify_error(&ProviderError::Http(text.to_string()))
}

pub fn is_retryable(kind: FailureKind) -> bool {
    matches!(kind, FailureKind::RateLimit | FailureKind::Temporary)
}

/// Parses a context window size from a provider error message.
pub fn parse_context_limit(error: &str) -> Option<u32> {
    let lower = error.to_ascii_lowercase();
    let markers = [
        "context length is",
        "maximum context length is",
        "maximum context length",
        "context window is",
        "context window of",
        "limit of",
        "maximum of",
        "max context length",
        "max_tokens is",
        "maximum tokens is",
    ];
    let mut found: Option<u32> = None;
    for marker in markers {
        let mut rest = lower.as_str();
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            let digits: String = after
                .trim_start()
                .chars()
                .take_while(|ch| ch.is_ascii_digit() || *ch == ',' || *ch == '_')
                .filter(|ch| ch.is_ascii_digit())
                .collect();
            if let Ok(value) = digits.parse::<u32>()
                && (1_000..=10_000_000).contains(&value)
            {
                found = Some(found.map_or(value, |current| current.min(value)));
            }
            rest = &rest[pos + marker.len()..];
        }
    }
    found
}
