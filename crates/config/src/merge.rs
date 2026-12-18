//! Layered config loading and JSON value merging.

use std::fs;
use std::path::Path;

use serde_json::{Map, Value};

use crate::{ConfigError, jsonc};

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

fn read_value(path: &Path, label: &str) -> Result<Option<Value>, ConfigError> {
    if !path.exists() {
        return Ok(None);
    }
    let metadata = fs::metadata(path)?;
    if metadata.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::Parse(format!(
            "{label} exceeds the 1 MB config limit"
        )));
    }
    let text = fs::read_to_string(path)?;
    let cleaned = jsonc::strip(&text);
    let value: Value = serde_json::from_str(&cleaned)
        .map_err(|error| ConfigError::Parse(format!("{label}: {error}")))?;
    if !value.is_object() {
        return Err(ConfigError::Parse(format!("{label} must be a JSON object")));
    }
    Ok(Some(value))
}

fn workspace_relative(workspace: &Path, relative: &str) -> Result<std::path::PathBuf, ConfigError> {
    let path = Path::new(relative.trim());
    if relative.trim().is_empty()
        || path.is_absolute()
        || path.components().any(|item| {
            matches!(
                item,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(ConfigError::Parse(format!(
            "APATRACODE_CONFIG `{relative}` must be relative to the workspace"
        )));
    }
    Ok(workspace.join(path))
}

/// Reads layers in order: global, workspace, env file, env inline content.
pub fn layer_values(
    data_dir: &Path,
    workspace: Option<&Path>,
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Vec<Value>, ConfigError> {
    let mut layers = Vec::new();
    if let Some(value) = read_value(&data_dir.join("config.jsonc"), "global config.jsonc")? {
        layers.push(value);
    }
    if let Some(workspace) = workspace
        && let Some(value) = read_value(
            &workspace.join(".apatracode").join("config.jsonc"),
            "workspace config.jsonc",
        )?
    {
        layers.push(value);
    }
    if let Some(configured) = env("APATRACODE_CONFIG").filter(|value| !value.trim().is_empty()) {
        let workspace = workspace.unwrap_or(data_dir);
        let path = workspace_relative(workspace, &configured)?;
        let value = read_value(&path, "APATRACODE_CONFIG")?.ok_or_else(|| {
            ConfigError::Parse(format!("APATRACODE_CONFIG `{configured}` was not found"))
        })?;
        layers.push(value);
    }
    if let Some(inline) = env("APATRACODE_CONFIG_CONTENT").filter(|value| !value.trim().is_empty())
    {
        if inline.len() as u64 > MAX_CONFIG_BYTES {
            return Err(ConfigError::Parse(
                "APATRACODE_CONFIG_CONTENT exceeds the 1 MB limit".into(),
            ));
        }
        let cleaned = jsonc::strip(&inline);
        let value: Value = serde_json::from_str(&cleaned)
            .map_err(|error| ConfigError::Parse(format!("APATRACODE_CONFIG_CONTENT: {error}")))?;
        if !value.is_object() {
            return Err(ConfigError::Parse(
                "APATRACODE_CONFIG_CONTENT must be a JSON object".into(),
            ));
        }
        layers.push(value);
    }
    Ok(layers)
}

/// Merges layers: objects recursively, arrays concatenate, scalars replace and
/// `null` removes the inherited value.
pub fn merge_layers(layers: &[Value]) -> Value {
    let mut merged = Value::Object(Map::new());
    for layer in layers {
        merged = merge_values(merged, layer);
    }
    merged
}

pub fn merge_values(base: Value, overlay: &Value) -> Value {
    match overlay {
        Value::Object(overlay_map) => {
            let mut result = match base {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            for (key, value) in overlay_map {
                if value.is_null() {
                    result.remove(key);
                    continue;
                }
                let next = match result.remove(key) {
                    Some(existing) => merge_values(existing, value),
                    None => value.clone(),
                };
                result.insert(key.clone(), next);
            }
            Value::Object(result)
        }
        Value::Array(overlay_items) => {
            if let Value::Array(mut base_items) = base {
                base_items.extend(overlay_items.iter().cloned());
                Value::Array(base_items)
            } else {
                Value::Array(overlay_items.clone())
            }
        }
        value => value.clone(),
    }
}
