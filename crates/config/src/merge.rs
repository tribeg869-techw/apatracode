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

fn normalize_relative(base_dir: &Path, value: &str, label: &str) -> Result<String, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::Parse(format!(
            "{label} path must not be empty"
        )));
    }
    let path = Path::new(trimmed);
    if path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(ConfigError::Parse(format!(
            "{label} path `{value}` must not contain `..`"
        )));
    }
    if path.is_absolute() {
        return Ok(trimmed.to_string());
    }
    let normalized: String = trimmed.trim_start_matches("./").to_string();
    Ok(base_dir.join(normalized).to_string_lossy().to_string())
}

/// Repositories are untrusted input: the workspace config layer cannot raise
/// permission presets, enable executable plugin hooks or action subagents, or
/// redefine providers, proxy and web search endpoints that carry credentials.
fn restrict_workspace_security(value: &mut Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    for key in [
        "permission",
        "permissionRules",
        "permissions",
        "providers",
        "proxy",
        "webSearch",
    ] {
        object.remove(key);
    }
    if let Some(plugins) = object.get_mut("plugins").and_then(Value::as_object_mut) {
        plugins.remove("hooksEnabled");
        if plugins.is_empty() {
            object.remove("plugins");
        }
    }
    if let Some(subagents) = object.get_mut("subagents").and_then(Value::as_object_mut) {
        subagents.remove("allowActionTools");
        if subagents.is_empty() {
            object.remove("subagents");
        }
    }
}

fn normalize_layer_paths(
    value: &mut Value,
    base_dir: &Path,
    workspace: Option<&Path>,
) -> Result<(), ConfigError> {
    let Some(object) = value.as_object_mut() else {
        return Ok(());
    };
    let base_is_workspace = workspace.is_some_and(|workspace| workspace == base_dir);
    let normalize = |text: &str, label: &str| -> Result<String, ConfigError> {
        if base_is_workspace {
            if Path::new(text).is_absolute() {
                return Err(ConfigError::Parse(format!(
                    "{label} `{text}` must be workspace-relative"
                )));
            }
            normalize_relative(Path::new(""), text, label)
        } else {
            normalize_relative(base_dir, text, label)
        }
    };
    if let Some(paths) = object
        .get_mut("skills")
        .and_then(|skills| skills.get_mut("paths"))
        .and_then(Value::as_array_mut)
    {
        for path in paths {
            if let Some(text) = path.as_str() {
                *path = Value::String(normalize(text, "skills")?);
            }
        }
    }
    if let Some(paths) = object
        .get_mut("plugins")
        .and_then(|plugins| plugins.get_mut("paths"))
        .and_then(Value::as_array_mut)
    {
        for path in paths {
            if let Some(text) = path.as_str() {
                *path = Value::String(normalize(text, "plugins")?);
            }
        }
    }
    if let Some(instructions) = object.get_mut("instructions").and_then(Value::as_array_mut) {
        for entry in instructions {
            if let Some(text) = entry.as_str() {
                let trimmed = text.trim();
                let (prefix, rest) = match trimmed.strip_prefix('!') {
                    Some(rest) => ("!", rest),
                    None => ("", trimmed),
                };
                *entry = Value::String(format!("{prefix}{}", normalize(rest, "instruction")?));
            }
        }
    }
    if let Some(references) = object.get_mut("references").and_then(Value::as_array_mut) {
        for reference in references {
            if let Some(path) = reference.get_mut("path")
                && let Some(text) = path.as_str()
            {
                *path = Value::String(normalize(text, "reference")?);
            }
        }
    }
    Ok(())
}

/// Reads layers in order: global, workspace, env file, env inline content.
pub fn layer_values(
    data_dir: &Path,
    workspace: Option<&Path>,
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Vec<Value>, ConfigError> {
    let mut layers = Vec::new();
    if let Some(mut value) = read_value(&data_dir.join("config.jsonc"), "global config.jsonc")? {
        normalize_layer_paths(&mut value, data_dir, workspace)?;
        layers.push(value);
    }
    if let Some(workspace) = workspace
        && let Some(mut value) = read_value(
            &workspace.join(".apatracode").join("config.jsonc"),
            "workspace config.jsonc",
        )?
    {
        normalize_layer_paths(&mut value, workspace, Some(workspace))?;
        restrict_workspace_security(&mut value);
        layers.push(value);
    }
    if let Some(configured) = env("APATRACODE_CONFIG").filter(|value| !value.trim().is_empty()) {
        let base_workspace = workspace.unwrap_or(data_dir);
        let path = workspace_relative(base_workspace, &configured)?;
        let mut value = read_value(&path, "APATRACODE_CONFIG")?.ok_or_else(|| {
            ConfigError::Parse(format!("APATRACODE_CONFIG `{configured}` was not found"))
        })?;
        let parent = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| base_workspace.to_path_buf());
        normalize_layer_paths(&mut value, &parent, workspace)?;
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
        let mut value: Value = serde_json::from_str(&cleaned)
            .map_err(|error| ConfigError::Parse(format!("APATRACODE_CONFIG_CONTENT: {error}")))?;
        if !value.is_object() {
            return Err(ConfigError::Parse(
                "APATRACODE_CONFIG_CONTENT must be a JSON object".into(),
            ));
        }
        let base = workspace.unwrap_or(data_dir);
        normalize_layer_paths(&mut value, base, workspace)?;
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
