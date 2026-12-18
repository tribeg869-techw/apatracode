//! Redacted provider request log stored on device.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_config::RequestLogConfig;
use serde_json::{Value, json};

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("provider-log.jsonl")
}

/// Masks sensitive header values.
pub fn mask_headers(headers: &BTreeMap<String, String>) -> Value {
    let mut out = serde_json::Map::new();
    for (key, value) in headers {
        let lower = key.to_ascii_lowercase();
        let masked = lower.contains("authorization")
            || lower.contains("api-key")
            || lower.contains("apikey")
            || lower.contains("token")
            || lower.contains("secret");
        out.insert(
            key.clone(),
            Value::String(if masked {
                "***".to_string()
            } else {
                value.clone()
            }),
        );
    }
    Value::Object(out)
}

/// Replaces configured secrets inside strings recursively.
pub fn redact_value(value: &Value, secrets: &[String]) -> Value {
    match value {
        Value::String(text) => Value::String(redact_text(text, secrets)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_value(item, secrets))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| (key.clone(), redact_value(val, secrets)))
                .collect(),
        ),
        other => other.clone(),
    }
}

pub fn redact_text(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "***");
        }
    }
    out
}

pub fn append_entry(
    data_dir: &Path,
    config: &RequestLogConfig,
    mut entry: Value,
    secrets: &[String],
) {
    if !config.enabled || config.paused || !config.keep_on_device {
        return;
    }
    entry = redact_value(&entry, secrets);
    if let Some(object) = entry.as_object_mut() {
        object
            .entry("timestamp_ms".to_string())
            .or_insert_with(|| json!(now_ms()));
    }
    let path = log_path(data_dir);
    if let Some(parent) = path.parent()
        && fs::create_dir_all(parent).is_err()
    {
        return;
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        if let Ok(line) = serde_json::to_string(&entry) {
            let _ = writeln!(file, "{line}");
        }
    }
    trim_log(&path, config.max_entries.max(1));
}

fn trim_log(path: &Path, max_entries: usize) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.len() <= max_entries {
        return;
    }
    let keep = &lines[lines.len() - max_entries..];
    let _ = fs::write(path, format!("{}\n", keep.join("\n")));
}

pub fn read_entries(data_dir: &Path) -> Vec<Value> {
    let Ok(text) = fs::read_to_string(log_path(data_dir)) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

pub fn clear(data_dir: &Path) {
    let _ = fs::remove_file(log_path(data_dir));
}

pub fn export_text(data_dir: &Path) -> String {
    read_entries(data_dir)
        .into_iter()
        .filter_map(|entry| serde_json::to_string_pretty(&entry).ok())
        .collect::<Vec<_>>()
        .join("\n---\n")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
