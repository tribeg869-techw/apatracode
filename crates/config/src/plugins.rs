//! Plugin bundles: directories with a `plugin.json` manifest contributing skills,
//! instruction files and optional MCP servers. No executable code is loaded.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{AgentConfig, Config, ConfigError, McpConfig, jsonc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginScope {
    Global,
    Workspace,
}

/// Declarative prompt command contributed by a plugin; never executes shell code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub prompt: String,
    /// Optional shell command (`!cmd`); executes only when `plugins.hooksEnabled` is true.
    #[serde(default)]
    pub shell: Option<String>,
}

/// Lifecycle event a plugin hook attaches to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    BeforeTurn,
    AfterTurn,
    BeforeTool,
    AfterTool,
}

impl HookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeTurn => "before_turn",
            Self::AfterTurn => "after_turn",
            Self::BeforeTool => "before_tool",
            Self::AfterTool => "after_tool",
        }
    }
}

/// Declared hook command from a plugin manifest; executes only when hooks are enabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginHook {
    pub event: HookEvent,
    pub command: String,
    #[serde(default = "default_hook_timeout")]
    pub timeout_seconds: u64,
    #[serde(skip)]
    pub plugin: String,
}

fn default_hook_timeout() -> u64 {
    15
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailablePluginCommand {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub shell: Option<String>,
    pub plugin: String,
    pub scope: PluginScope,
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
    pub agents: HashMap<String, AgentConfig>,
    pub commands: Vec<PluginCommand>,
    pub hooks: Vec<PluginHook>,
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
pub fn check_plugin_dir(directory: &Path) -> Result<PluginBundle, String> {
    load_manifest(directory, PluginScope::Global).map_err(|error| error.to_string())
}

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
    let mut agents: HashMap<String, AgentConfig> = HashMap::new();
    if let Some(items) = value.get("agents").filter(|value| !value.is_null()) {
        let Some(map) = items.as_object() else {
            return Err(ConfigError::Parse(format!(
                "plugin `{name}`: agents must be an object of named profiles"
            )));
        };
        for (agent_name, agent_value) in map {
            if agent_name.is_empty()
                || agent_name.len() > 60
                || agent_name
                    .chars()
                    .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
            {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: agent name `{agent_name}` must use a-z, 0-9, '-' or '_'"
                )));
            }
            let agent: AgentConfig =
                serde_json::from_value(agent_value.clone()).map_err(|error| {
                    ConfigError::Parse(format!("plugin `{name}` agent `{agent_name}`: {error}"))
                })?;
            agents.insert(agent_name.clone(), agent);
        }
    }
    let mut commands: Vec<PluginCommand> = Vec::new();
    if let Some(items) = value.get("commands").filter(|value| !value.is_null()) {
        let Some(array) = items.as_array() else {
            return Err(ConfigError::Parse(format!(
                "plugin `{name}`: commands must be a list"
            )));
        };
        for (index, item) in array.iter().enumerate() {
            let command: PluginCommand = serde_json::from_value(item.clone()).map_err(|error| {
                ConfigError::Parse(format!("plugin `{name}` command #{}: {error}", index + 1))
            })?;
            let command_name = command.name.trim();
            if command_name.is_empty()
                || command_name.len() > 40
                || command_name
                    .chars()
                    .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
            {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: command name `{}` must use a-z, 0-9, '-' or '_'",
                    command.name
                )));
            }
            let shell = command
                .shell
                .as_deref()
                .map(str::trim)
                .filter(|shell| !shell.is_empty())
                .map(str::to_string);
            if command.prompt.trim().is_empty() && shell.is_none() {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: command `{command_name}` needs a prompt or shell command"
                )));
            }
            if shell
                .as_deref()
                .is_some_and(|shell| shell.chars().count() > 2000)
            {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: command `{command_name}` shell must be at most 2000 characters"
                )));
            }
            if commands
                .iter()
                .any(|existing| existing.name == command_name)
            {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}`: duplicate command `{command_name}`"
                )));
            }
            commands.push(PluginCommand {
                name: command_name.to_string(),
                description: command.description,
                prompt: command.prompt,
                shell,
            });
        }
    }
    let mut hooks: Vec<PluginHook> = Vec::new();
    if let Some(items) = value.get("hooks").filter(|value| !value.is_null()) {
        let Some(array) = items.as_array() else {
            return Err(ConfigError::Parse(format!(
                "plugin `{name}`: hooks must be a list"
            )));
        };
        for (index, item) in array.iter().enumerate() {
            let mut hook: PluginHook = serde_json::from_value(item.clone()).map_err(|error| {
                ConfigError::Parse(format!("plugin `{name}` hook #{}: {error}", index + 1))
            })?;
            let command = hook.command.trim().to_string();
            if command.is_empty() || command.chars().count() > 2000 {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}` hook #{}: command must be 1-2000 characters",
                    index + 1
                )));
            }
            if hook.timeout_seconds == 0 || hook.timeout_seconds > 120 {
                return Err(ConfigError::Parse(format!(
                    "plugin `{name}` hook #{}: timeoutSeconds must be 1-120",
                    index + 1
                )));
            }
            hook.command = command;
            hook.plugin = name.clone();
            hooks.push(hook);
        }
    }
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
        agents,
        commands,
        hooks,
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

/// MCP server names contributed by enabled workspace-scoped plugin bundles.
/// They need the same workspace trust approval as `.apatracode/config.jsonc` servers.
pub fn workspace_plugin_mcp_servers(
    config: &Config,
    data_dir: Option<&Path>,
    workspace: &Path,
) -> Vec<String> {
    let Ok(bundles) = load_bundles(config, data_dir, Some(workspace)) else {
        return Vec::new();
    };
    bundles
        .iter()
        .filter(|bundle| bundle.enabled && bundle.scope == PluginScope::Workspace)
        .flat_map(|bundle| bundle.mcp.servers.keys().cloned())
        .collect()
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
        for (name, agent) in &bundle.agents {
            config
                .agents
                .entry(name.clone())
                .or_insert_with(|| agent.clone());
        }
    }
    Ok(())
}

/// Prompt commands from enabled bundles; workspace bundles override global names.
pub fn plugin_commands(
    config: &Config,
    data_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<Vec<AvailablePluginCommand>, ConfigError> {
    let bundles = load_bundles(config, data_dir, cwd)?;
    let mut commands: BTreeMap<String, AvailablePluginCommand> = BTreeMap::new();
    for bundle in bundles.iter().filter(|bundle| bundle.enabled) {
        for command in &bundle.commands {
            commands.insert(
                command.name.clone(),
                AvailablePluginCommand {
                    name: command.name.clone(),
                    description: command.description.clone(),
                    prompt: command.prompt.clone(),
                    shell: command.shell.clone(),
                    plugin: bundle.name.clone(),
                    scope: bundle.scope,
                },
            );
        }
    }
    Ok(commands.into_values().collect())
}

/// Hook commands from enabled bundles; returns empty unless `plugins.hooksEnabled` is true.
pub fn plugin_hooks(
    config: &Config,
    data_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<Vec<PluginHook>, ConfigError> {
    if !config.plugins.hooks_enabled {
        return Ok(Vec::new());
    }
    let bundles = load_bundles(config, data_dir, cwd)?;
    Ok(bundles
        .into_iter()
        .filter(|bundle| bundle.enabled)
        .flat_map(|bundle| bundle.hooks)
        .collect())
}

/// Replaces `$ARGUMENTS` in a plugin command prompt; never runs shell code.
pub fn expand_plugin_command(prompt: &str, arguments: &str) -> String {
    prompt.replace("$ARGUMENTS", arguments.trim())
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
    ensure_plugin_name(name)?;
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
    if let Some(archive_path) = source.strip_prefix("archive:") {
        let archive_path = Path::new(archive_path);
        if !archive_path.is_file() {
            return Err(format!(
                "plugin `{name}` archive `{}` is missing",
                archive_path.display()
            ));
        }
        let bytes = fs::read(archive_path).map_err(|error| {
            format!("cannot read archive `{}`: {error}", archive_path.display())
        })?;
        let temp = temp_import_dir(data_dir)?;
        let result = (|| {
            extract_archive_bytes(&bytes, &temp)?;
            let root = find_plugin_root(&temp)?;
            let manifest =
                load_manifest(&root, PluginScope::Global).map_err(|error| error.to_string())?;
            if manifest.name != name {
                return Err(format!(
                    "archive manifest name `{}` does not match installed plugin `{name}`",
                    manifest.name
                ));
            }
            let dest = plugins_dir(data_dir).join(name);
            if dest.exists() {
                fs::remove_dir_all(&dest).map_err(|error| error.to_string())?;
            }
            if let Err(error) = copy_bundle(&root, &dest) {
                let _ = fs::remove_dir_all(&dest);
                return Err(error);
            }
            load_manifest(&dest, PluginScope::Global).map_err(|error| error.to_string())
        })();
        let _ = fs::remove_dir_all(&temp);
        return result;
    }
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
    ensure_plugin_name(name)?;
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
    ensure_plugin_name(name)?;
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

fn valid_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 60
        && name
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'))
}

fn ensure_plugin_name(name: &str) -> Result<(), String> {
    if valid_plugin_name(name) {
        Ok(())
    } else {
        Err(format!("invalid plugin name `{name}`"))
    }
}

/// Registry view for `plugins/list`.
pub fn installed_plugins(data_dir: &Path) -> Vec<InstalledPlugin> {
    read_registry(data_dir).installed
}

// ---------- Archives (zip, tar, tar.gz) ----------

const MAX_ARCHIVE_BYTES: usize = 20 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: usize = 30 * 1024 * 1024;
const MAX_TAR_ENTRIES: usize = 10_000;
const MAX_TAR_METADATA_BYTES: usize = 1024 * 1024;

fn temp_import_dir(data_dir: &Path) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = data_dir.join(format!(".plugin-import-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir)
}

fn safe_archive_path(name: &str) -> Result<PathBuf, String> {
    let cleaned = name.replace('\\', "/");
    let mut path = PathBuf::new();
    for part in cleaned.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return Err(format!("unsafe path `{name}` in archive"));
        }
        path.push(part);
    }
    if path.as_os_str().is_empty() {
        return Err(format!("empty path `{name}` in archive"));
    }
    Ok(path)
}

fn read_le16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_le32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn extract_zip(bytes: &[u8], target: &Path) -> Result<(), String> {
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    let start = bytes.len().saturating_sub(22 + 65_535);
    let mut eocd = None;
    if bytes.len() >= 22 {
        for pos in (start..=bytes.len() - 22).rev() {
            if bytes[pos..].starts_with(&EOCD) {
                eocd = Some(pos);
                break;
            }
        }
    }
    let eocd = eocd.ok_or_else(|| "invalid zip archive: end record not found".to_string())?;
    let entries = read_le16(bytes, eocd + 10).ok_or("invalid zip archive")? as usize;
    let mut offset = read_le32(bytes, eocd + 16).ok_or("invalid zip archive")? as usize;
    let mut total = 0usize;
    for _ in 0..entries {
        if read_le32(bytes, offset) != Some(0x0201_4b50) {
            return Err("invalid zip archive: bad central directory entry".into());
        }
        let flags = read_le16(bytes, offset + 8).ok_or("invalid zip archive")?;
        if flags & 1 != 0 {
            return Err("encrypted zip entries are not supported".into());
        }
        let method = read_le16(bytes, offset + 10).ok_or("invalid zip archive")?;
        let compressed_size = read_le32(bytes, offset + 20).ok_or("invalid zip archive")? as usize;
        let name_len = read_le16(bytes, offset + 28).ok_or("invalid zip archive")? as usize;
        let extra_len = read_le16(bytes, offset + 30).ok_or("invalid zip archive")? as usize;
        let comment_len = read_le16(bytes, offset + 32).ok_or("invalid zip archive")? as usize;
        let local_offset = read_le32(bytes, offset + 42).ok_or("invalid zip archive")? as usize;
        let name_bytes = bytes
            .get(offset + 46..offset + 46 + name_len)
            .ok_or("invalid zip archive")?;
        let name = String::from_utf8_lossy(name_bytes).to_string();
        offset += 46 + name_len + extra_len + comment_len;
        if name.ends_with('/') || name.starts_with("__MACOSX/") {
            continue;
        }
        if read_le32(bytes, local_offset) != Some(0x0403_4b50) {
            return Err("invalid zip archive: bad local header".into());
        }
        let local_name = read_le16(bytes, local_offset + 26).ok_or("invalid zip archive")? as usize;
        let local_extra =
            read_le16(bytes, local_offset + 28).ok_or("invalid zip archive")? as usize;
        let data_start = local_offset + 30 + local_name + local_extra;
        let compressed = bytes
            .get(data_start..data_start + compressed_size)
            .ok_or("invalid zip archive: truncated entry")?;
        let data: Vec<u8> = match method {
            0 => compressed.to_vec(),
            8 => {
                let mut out = Vec::new();
                flate2::read::DeflateDecoder::new(compressed)
                    .take(MAX_EXTRACTED_BYTES as u64 + 1)
                    .read_to_end(&mut out)
                    .map_err(|error| format!("invalid deflate data in `{name}`: {error}"))?;
                out
            }
            other => return Err(format!("unsupported zip compression method {other}")),
        };
        if data.len() > MAX_EXTRACTED_BYTES {
            return Err("archive expands beyond the 30 MB limit".into());
        }
        total += data.len();
        if total > MAX_EXTRACTED_BYTES {
            return Err("archive expands beyond the 30 MB limit".into());
        }
        let relative = safe_archive_path(&name)?;
        let dest = target.join(relative);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        fs::write(&dest, data).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn tar_cstr(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn extract_tar(bytes: &[u8], target: &Path) -> Result<(), String> {
    let mut offset = 0usize;
    let mut total = 0usize;
    let mut entries = 0usize;
    let mut saw_entry = false;
    while offset + 512 <= bytes.len() {
        let header = &bytes[offset..offset + 512];
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        saw_entry = true;
        let name = tar_cstr(&header[0..100]);
        let prefix = tar_cstr(&header[345..500]);
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size_field = &header[124..136];
        if size_field.first().is_some_and(|byte| byte & 0x80 != 0) {
            return Err("unsupported base-256 tar size field".into());
        }
        let size_text = tar_cstr(size_field);
        let size = usize::from_str_radix(size_text.trim(), 8)
            .map_err(|_| format!("invalid tar size for `{full}`"))?;
        let typeflag = header[156];
        entries += 1;
        if entries > MAX_TAR_ENTRIES {
            return Err("invalid tar archive: too many entries".into());
        }
        let entry_limit = if matches!(typeflag, b'x' | b'g' | b'L' | b'K') {
            MAX_TAR_METADATA_BYTES
        } else {
            MAX_EXTRACTED_BYTES
        };
        if size > entry_limit {
            return Err(format!(
                "tar entry `{full}` expands beyond the {} byte limit",
                entry_limit
            ));
        }
        offset += 512;
        let data_end = offset
            .checked_add(size)
            .ok_or("invalid tar archive: overflowing entry size")?;
        if data_end > bytes.len() {
            return Err("invalid tar archive: truncated entry".into());
        }
        let data = &bytes[offset..data_end];
        match typeflag {
            b'0' | 0 => {
                if !full.ends_with('/') && !full.starts_with("__MACOSX/") {
                    total += size;
                    if total > MAX_EXTRACTED_BYTES {
                        return Err("archive expands beyond the 30 MB limit".into());
                    }
                    let relative = safe_archive_path(&full)?;
                    let dest = target.join(relative);
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                    }
                    fs::write(&dest, data).map_err(|error| error.to_string())?;
                }
            }
            b'5' => {
                if !full.starts_with("__MACOSX/") {
                    let relative = safe_archive_path(&full)?;
                    fs::create_dir_all(target.join(relative)).map_err(|error| error.to_string())?;
                }
            }
            b'1' | b'2' => {
                return Err("refusing link entries in plugin archives".into());
            }
            b'x' | b'g' | b'L' | b'K' => {}
            other => {
                return Err(format!("unsupported tar entry type `{}`", other as char));
            }
        }
        offset = data_end + ((512 - (size % 512)) % 512);
    }
    if !saw_entry {
        return Err("empty or invalid tar archive".into());
    }
    Ok(())
}

fn extract_archive_bytes(bytes: &[u8], target: &Path) -> Result<(), String> {
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err("archive is too large (over 20 MB)".into());
    }
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        return extract_zip(bytes, target);
    }
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(bytes)
            .take(MAX_EXTRACTED_BYTES as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|error| format!("invalid gzip archive: {error}"))?;
        if out.len() > MAX_EXTRACTED_BYTES {
            return Err("archive expands beyond the 30 MB limit".into());
        }
        return extract_tar(&out, target);
    }
    extract_tar(bytes, target).map_err(|error| format!("unsupported or invalid archive: {error}"))
}

fn find_plugin_root(dir: &Path) -> Result<PathBuf, String> {
    if dir.join("plugin.json").is_file() {
        return Ok(dir.to_path_buf());
    }
    let mut candidates: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|error| error.to_string())?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.join("plugin.json").is_file())
        .collect();
    candidates.sort();
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        _ => Err("archive must contain a single plugin folder with plugin.json".into()),
    }
}

fn install_extracted(
    data_dir: &Path,
    plugin_root: &Path,
    source: Option<String>,
) -> Result<PluginBundle, String> {
    let manifest =
        load_manifest(plugin_root, PluginScope::Global).map_err(|error| error.to_string())?;
    let dest = plugins_dir(data_dir).join(&manifest.name);
    if dest.exists() {
        return Err(format!(
            "plugin `{}` is already installed; use update or uninstall first",
            manifest.name
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    if let Err(error) = copy_bundle(plugin_root, &dest) {
        let _ = fs::remove_dir_all(&dest);
        return Err(error);
    }
    let mut registry = read_registry(data_dir);
    registry.installed.retain(|item| item.name != manifest.name);
    registry.installed.push(InstalledPlugin {
        name: manifest.name.clone(),
        source,
    });
    registry.installed.sort_by(|a, b| a.name.cmp(&b.name));
    write_registry(data_dir, &registry)?;
    load_manifest(&dest, PluginScope::Global).map_err(|error| error.to_string())
}

/// Installs an npm package as a plugin: a tarball (.tgz/.zip, e.g. `npm pack` output),
/// an unpacked package folder, or a `node_modules/<name>` folder. The bundle is the
/// package itself: plugin.json at its root or one folder down (npm tarball layout).
pub fn install_npm(data_dir: &Path, source: &Path) -> Result<PluginBundle, String> {
    if !source.exists() {
        return Err(format!("npm package `{}` was not found", source.display()));
    }
    if source.is_dir() {
        return install_folder(data_dir, source);
    }
    if source.is_file() {
        return install_archive_bytes(
            data_dir,
            &fs::read(source).map_err(|error| error.to_string())?,
        );
    }
    Err(format!(
        "npm package `{}` is neither a file nor a directory",
        source.display()
    ))
}

/// Installs a plugin from a zip, tar or tar.gz archive file; updates can re-read the archive.
pub fn install_archive(data_dir: &Path, archive_path: &Path) -> Result<PluginBundle, String> {
    let bytes = fs::read(archive_path)
        .map_err(|error| format!("cannot read archive `{}`: {error}", archive_path.display()))?;
    let temp = temp_import_dir(data_dir)?;
    let result = (|| {
        extract_archive_bytes(&bytes, &temp)?;
        let root = find_plugin_root(&temp)?;
        let source = fs::canonicalize(archive_path).unwrap_or_else(|_| archive_path.to_path_buf());
        install_extracted(
            data_dir,
            &root,
            Some(format!("archive:{}", source.display())),
        )
    })();
    let _ = fs::remove_dir_all(&temp);
    result
}

/// Installs a plugin from archive bytes (for example a release download); no source is recorded.
pub fn install_archive_bytes(data_dir: &Path, bytes: &[u8]) -> Result<PluginBundle, String> {
    let temp = temp_import_dir(data_dir)?;
    let result = (|| {
        extract_archive_bytes(bytes, &temp)?;
        let root = find_plugin_root(&temp)?;
        install_extracted(data_dir, &root, None)
    })();
    let _ = fs::remove_dir_all(&temp);
    result
}
