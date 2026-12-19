//! Plugin bundles: directories with a `plugin.json` manifest contributing skills,
//! instruction files and optional MCP servers. No executable code is loaded.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Config, ConfigError, McpConfig, jsonc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginScope {
    Global,
    Workspace,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginBundle {
    pub name: String,
    pub scope: PluginScope,
    pub enabled: bool,
    pub directory: PathBuf,
    pub description: String,
    pub version: Option<String>,
    /// Resolved skills directory, when the manifest declares one that exists.
    pub skills: Option<PathBuf>,
    /// Resolved instruction files declared by the manifest.
    pub instructions: Vec<PathBuf>,
    pub mcp: McpConfig,
}

fn relative_inside(directory: &Path, relative: &str, label: &str) -> Result<PathBuf, ConfigError> {
    let trimmed = relative.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::Parse(format!(
            "{label} path must not be empty"
        )));
    }
    let path = Path::new(trimmed);
    if path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(ConfigError::Parse(format!(
            "{label} path `{relative}` must stay inside the plugin"
        )));
    }
    Ok(directory.join(path))
}

/// Parses and validates one plugin bundle directory.
pub fn load_manifest(directory: &Path, scope: PluginScope) -> Result<PluginBundle, ConfigError> {
    let manifest_path = directory.join("plugin.json");
    let text = fs::read_to_string(&manifest_path).map_err(|error| {
        ConfigError::Parse(format!(
            "plugin `{}`: cannot read plugin.json: {error}",
            directory.display()
        ))
    })?;
    let cleaned = jsonc::strip(&text);
    let value: Value = serde_json::from_str(&cleaned).map_err(|error| {
        ConfigError::Parse(format!(
            "plugin `{}`: invalid plugin.json: {error}",
            directory.display()
        ))
    })?;
    if !value.is_object() {
        return Err(ConfigError::Parse(format!(
            "plugin `{}`: plugin.json must be an object",
            directory.display()
        )));
    }
    let name = value["name"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            ConfigError::Parse(format!(
                "plugin `{}`: manifest needs a name",
                directory.display()
            ))
        })?
        .to_string();
    if name.len() > 60
        || name
            .chars()
            .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
    {
        return Err(ConfigError::Parse(format!(
            "plugin name `{name}` must use a-z, 0-9, '-' or '_' (max 60 chars)"
        )));
    }
    let enabled = match value.get("enabled") {
        None | Some(Value::Null) => true,
        Some(value) => value.as_bool().ok_or_else(|| {
            ConfigError::Parse(format!("plugin `{name}`: enabled must be true or false"))
        })?,
    };
    let description = value["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let version = value["version"].as_str().map(str::to_string);
    let skills = match value.get("skills") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let relative = value.as_str().ok_or_else(|| {
                ConfigError::Parse(format!(
                    "plugin `{name}`: skills must be a relative directory path"
                ))
            })?;
            let path = relative_inside(directory, relative, "skills")
                .map_err(|error| ConfigError::Parse(format!("plugin `{name}`: {error}")))?;
            if !path.is_dir() {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: skills directory `{relative}` was not found"
                )));
            }
            Some(path)
        }
    };
    let mut instructions = Vec::new();
    if let Some(items) = value.get("instructions").filter(|value| !value.is_null()) {
        let Some(array) = items.as_array() else {
            return Err(ConfigError::Parse(format!(
                "plugin `{name}`: instructions must be a list of relative paths"
            )));
        };
        for item in array {
            let Some(relative) = item.as_str() else {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: instructions must be a list of relative paths"
                )));
            };
            let path = relative_inside(directory, relative, "instruction")
                .map_err(|error| ConfigError::Parse(format!("plugin `{name}`: {error}")))?;
            if !path.is_file() {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: instruction file `{relative}` was not found"
                )));
            }
            instructions.push(path);
        }
    }
    let mcp: McpConfig = match value.get("mcp").filter(|value| !value.is_null()) {
        None => McpConfig::default(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| ConfigError::Parse(format!("plugin `{name}` mcp: {error}")))?,
    };
    Ok(PluginBundle {
        name,
        scope,
        enabled,
        directory: directory.to_path_buf(),
        description,
        version,
        skills,
        instructions,
        mcp,
    })
}

fn discover_bundle_dirs(root: &Path) -> Vec<PathBuf> {
    if root.join("plugin.json").is_file() {
        return vec![root.to_path_buf()];
    }
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.join("plugin.json").is_file())
        .collect();
    dirs.sort();
    dirs
}

/// Finds plugin bundles from global and workspace plugin directories and `plugins.paths`.
/// Workspace bundles override global bundles with the same name.
pub fn load_bundles(
    config: &Config,
    data_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<Vec<PluginBundle>, ConfigError> {
    let mut global_roots: Vec<PathBuf> = Vec::new();
    let mut workspace_roots: Vec<PathBuf> = Vec::new();
    if let Some(data_dir) = data_dir {
        global_roots.push(data_dir.join("plugins"));
    }
    if let Some(cwd) = cwd {
        workspace_roots.push(cwd.join(".apatracode").join("plugins"));
    }
    for raw in &config.plugins.paths {
        let root = PathBuf::from(raw);
        let scope = match cwd {
            Some(cwd) if root.starts_with(cwd) => PluginScope::Workspace,
            _ => PluginScope::Global,
        };
        match scope {
            PluginScope::Global => global_roots.push(root),
            PluginScope::Workspace => workspace_roots.push(root),
        }
    }
    let mut bundles: BTreeMap<String, PluginBundle> = BTreeMap::new();
    for (scope, roots) in [
        (PluginScope::Global, global_roots),
        (PluginScope::Workspace, workspace_roots),
    ] {
        for root in roots {
            for directory in discover_bundle_dirs(&root) {
                let bundle = load_manifest(&directory, scope)?;
                bundles.insert(bundle.name.clone(), bundle);
            }
        }
    }
    Ok(bundles.into_values().collect())
}

/// Adds enabled plugin capabilities to a merged config: skills directories,
/// instruction files and MCP servers not already configured.
pub fn apply_plugins(
    config: &mut Config,
    data_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<(), ConfigError> {
    let bundles = load_bundles(config, data_dir, cwd)?;
    for bundle in bundles.iter().filter(|bundle| bundle.enabled) {
        if let Some(skills) = &bundle.skills {
            let path = skills.to_string_lossy().to_string();
            if !config.skills.paths.contains(&path) {
                config.skills.paths.push(path);
            }
        }
        for instruction in &bundle.instructions {
            let path = instruction.to_string_lossy().to_string();
            if !config.instructions.contains(&path) {
                config.instructions.push(path);
            }
        }
        for (name, server) in &bundle.mcp.servers {
            config
                .mcp
                .servers
                .entry(name.clone())
                .or_insert_with(|| server.clone());
        }
    }
    Ok(())
}

// ---------- Plugin manager (local folder install/update/uninstall) ----------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRegistry {
    #[serde(default)]
    pub installed: Vec<InstalledPlugin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPlugin {
    pub name: String,
    #[serde(default)]
    pub source: Option<String>,
}

pub fn registry_path(data_dir: &Path) -> PathBuf {
    data_dir.join("plugin-registry.json")
}

fn read_registry(data_dir: &Path) -> PluginRegistry {
    fs::read_to_string(registry_path(data_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_registry(data_dir: &Path, registry: &PluginRegistry) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(registry).map_err(|error| error.to_string())?;
    fs::write(registry_path(data_dir), format!("{text}\n")).map_err(|error| error.to_string())
}

/// Copy directory contents, refusing symlinks and special files.
pub fn copy_bundle(source: &Path, target: &Path) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|error| error.to_string())?;
    let entries = fs::read_dir(source).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        let path = entry.path();
        let dest = target.join(entry.file_name());
        if file_type.is_symlink() {
            return Err(format!("refusing to install symlink `{}`", path.display()));
        }
        if file_type.is_dir() {
            copy_bundle(&path, &dest)?;
        } else if file_type.is_file() {
            fs::copy(&path, &dest).map_err(|error| error.to_string())?;
        } else {
            return Err(format!("unsupported file `{}`", path.display()));
        }
    }
    Ok(())
}

fn plugins_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins")
}

fn installed_manifest_path(data_dir: &Path, name: &str) -> PathBuf {
    plugins_dir(data_dir).join(name).join("plugin.json")
}

/// Copies a local plugin folder into `<data_dir>/plugins/<name>` and records its source.
pub fn install_folder(data_dir: &Path, source: &Path) -> Result<PluginBundle, String> {
    if !source.is_dir() {
        return Err(format!(
            "plugin source `{}` is not a directory",
            source.display()
        ));
    }
    let bundle = load_manifest(source, PluginScope::Global).map_err(|error| error.to_string())?;
    let dest = plugins_dir(data_dir).join(&bundle.name);
    if dest.exists() {
        return Err(format!(
            "plugin `{}` is already installed; use update or uninstall first",
            bundle.name
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    if let Err(error) = copy_bundle(source, &dest) {
        let _ = fs::remove_dir_all(&dest);
        return Err(error);
    }
    let source_text = fs::canonicalize(source)
        .unwrap_or_else(|_| source.to_path_buf())
        .to_string_lossy()
        .to_string();
    let mut registry = read_registry(data_dir);
    registry.installed.retain(|item| item.name != bundle.name);
    registry.installed.push(InstalledPlugin {
        name: bundle.name.clone(),
        source: Some(source_text),
    });
    registry.installed.sort_by(|a, b| a.name.cmp(&b.name));
    write_registry(data_dir, &registry)?;
    load_manifest(&dest, PluginScope::Global).map_err(|error| error.to_string())
}

/// Re-copies an installed plugin from its recorded source folder.
pub fn update_plugin(data_dir: &Path, name: &str) -> Result<PluginBundle, String> {
    let registry = read_registry(data_dir);
    let entry = registry
        .installed
        .iter()
        .find(|item| item.name == name)
        .ok_or_else(|| format!("plugin `{name}` is not installed"))?;
    let Some(source) = entry.source.as_deref() else {
        return Err(format!(
            "plugin `{name}` has no recorded source folder; install it again"
        ));
    };
    let source = Path::new(source);
    if !source.is_dir() {
        return Err(format!(
            "plugin `{name}` source folder `{}` is missing",
            source.display()
        ));
    }
    let manifest = load_manifest(source, PluginScope::Global).map_err(|error| error.to_string())?;
    if manifest.name != name {
        return Err(format!(
            "source manifest name `{}` does not match installed plugin `{name}`",
            manifest.name
        ));
    }
    let dest = plugins_dir(data_dir).join(name);
    if dest.exists() {
        fs::remove_dir_all(&dest).map_err(|error| error.to_string())?;
    }
    if let Err(error) = copy_bundle(source, &dest) {
        let _ = fs::remove_dir_all(&dest);
        return Err(error);
    }
    load_manifest(&dest, PluginScope::Global).map_err(|error| error.to_string())
}

/// Removes an installed plugin folder and its registry entry.
pub fn uninstall_plugin(data_dir: &Path, name: &str) -> Result<bool, String> {
    let mut registry = read_registry(data_dir);
    let before = registry.installed.len();
    registry.installed.retain(|item| item.name != name);
    let dest = plugins_dir(data_dir).join(name);
    let removed_dir = if dest.is_dir() {
        fs::remove_dir_all(&dest).map_err(|error| error.to_string())?;
        true
    } else {
        false
    };
    let removed_entry = registry.installed.len() != before;
    if removed_entry {
        write_registry(data_dir, &registry)?;
    }
    Ok(removed_dir || removed_entry)
}

/// Writes the `enabled` flag into an installed plugin's manifest.
pub fn set_installed_enabled(
    data_dir: &Path,
    name: &str,
    enabled: bool,
) -> Result<PluginBundle, String> {
    let manifest_path = installed_manifest_path(data_dir, name);
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("plugin `{name}` is not installed: {error}"))?;
    let cleaned = jsonc::strip(&text);
    let mut value: Value =
        serde_json::from_str(&cleaned).map_err(|error| format!("plugin `{name}`: {error}"))?;
    let Some(object) = value.as_object_mut() else {
        return Err(format!("plugin `{name}`: plugin.json must be an object"));
    };
    object.insert("enabled".to_string(), Value::Bool(enabled));
    let pretty = serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?;
    fs::write(&manifest_path, format!("{pretty}\n")).map_err(|error| error.to_string())?;
    load_manifest(&plugins_dir(data_dir).join(name), PluginScope::Global)
        .map_err(|error| error.to_string())
}

/// Registry view for `plugins/list`.
pub fn installed_plugins(data_dir: &Path) -> Vec<InstalledPlugin> {
    read_registry(data_dir).installed
}
