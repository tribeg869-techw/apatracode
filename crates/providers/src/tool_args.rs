//! Best-effort parsing of tool-call argument JSON emitted by models.

use serde_json::{Value, json};

/// Parses tool-call arguments, repairing common model formatting slips:
/// markdown fences, prose around the object, trailing commas, line comments,
/// smart quotes and double-encoded JSON strings.
pub fn parse_tool_arguments(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(json!({}));
    }
    if let Some(value) = parse_value(trimmed) {
        return Some(value);
    }
    let unfenced = strip_markdown_fence(trimmed);
    if unfenced != trimmed
        && let Some(value) = parse_value(unfenced)
    {
        return Some(value);
    }
    let extracted = extract_json(unfenced).unwrap_or(unfenced);
    if let Some(value) = parse_value(extracted) {
        return Some(value);
    }
    let normalized = normalize_smart_quotes(extracted);
    if let Some(value) = parse_value(&normalized) {
        return Some(value);
    }
    let without_comments = strip_line_comments(&normalized);
    if let Some(value) = parse_value(&without_comments) {
        return Some(value);
    }
    let trimmed_commas = strip_trailing_commas(&without_comments);
    parse_value(&trimmed_commas)
}

fn parse_value(text: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(text.trim()).ok()?;
    if let Value::String(inner) = &value {
        let inner = inner.trim();
        let looks_like_json = (inner.starts_with('{') && inner.ends_with('}'))
            || (inner.starts_with('[') && inner.ends_with(']'));
        if looks_like_json && let Ok(nested) = serde_json::from_str::<Value>(inner) {
            return Some(nested);
        }
    }
    Some(value)
}

fn strip_markdown_fence(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let rest = rest.strip_prefix("json").unwrap_or(rest);
    let rest = rest.trim_start_matches(['\r', '\n']);
    rest.strip_suffix("```").map(str::trim).unwrap_or(rest)
}

fn extract_json(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let start = bytes
        .iter()
        .position(|byte| *byte == b'{' || *byte == b'[')?;
    let (open, close) = if bytes[start] == b'{' {
        (b'{', b'}')
    } else {
        (b'[', b']')
    };
    let end = bytes.iter().rposition(|byte| *byte == close)?;
    if end <= start {
        return None;
    }
    let slice = &text[start..=end];
    if open == b'{' && !slice.ends_with('}') {
        return None;
    }
    Some(slice)
}

fn normalize_smart_quotes(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            other => other,
        })
        .collect()
}

fn strip_line_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            index += 1;
            continue;
        }
        if ch == ',' {
            let mut look = index + 1;
            while look < chars.len() && chars[look].is_whitespace() {
                look += 1;
            }
            if look < chars.len() && matches!(chars[look], '}' | ']') {
                index += 1;
                continue;
            }
        }
        out.push(ch);
        index += 1;
    }
    out
}
