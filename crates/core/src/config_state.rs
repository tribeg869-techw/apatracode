//! Engine-owned configuration state and provider checks.

use std::path::{Path, PathBuf};

use apatracode_config::{
    Config, ConfigError, Credentials, ProviderConfig, ResolvedModel, save_config, save_credentials,
};
use apatracode_providers::{Message, ProviderEvent, ProviderRequest};
use serde_json::{Map, Value};

#[derive(Debug, Clone)]
pub struct ConfigState {
    pub config: Config,
    pub credentials: Credentials,
    pub config_path: PathBuf,
}

impl Default for ConfigState {
    fn default() -> Self {
        Self {
            config: Config::default(),
            credentials: Credentials::default(),
            config_path: PathBuf::new(),
        }
    }
}

impl ConfigState {
    pub fn load(data_dir: &Path) -> Result<Self, ConfigError> {
        let loaded = apatracode_config::load(data_dir)?;
        Ok(Self {
            config: loaded.config,
            credentials: loaded.credentials,
            config_path: loaded.config_path,
        })
    }

    pub fn data_dir(&self) -> Option<PathBuf> {
        if self.config_path.as_os_str().is_empty() {
            None
        } else {
            self.config_path.parent().map(Path::to_path_buf)
        }
    }

    /// Config plus `hasKey` flags and masked key pools. Credentials are never included.
    pub fn sanitized(&self) -> Value {
        let mut value = serde_json::to_value(&self.config).unwrap_or(Value::Null);
        let mut has_key = Map::new();
        for id in self.config.providers.keys() {
            let present = apatracode_config::env_api_key(id).is_some()
                || self
                    .credentials
                    .keys
                    .get(id)
                    .is_some_and(|key| !key.is_empty())
                || self.credentials.pools.get(id).is_some_and(|pool| {
                    pool.iter()
                        .any(|entry| entry.enabled && !entry.key.is_empty())
                });
            has_key.insert(id.clone(), Value::Bool(present));
        }
        value["hasKey"] = Value::Object(has_key);
        let mut pools = Map::new();
        for (id, pool) in &self.credentials.pools {
            let rows: Vec<Value> = pool
                .iter()
                .map(|entry| {
                    serde_json::json!({
                        "name": entry.name,
                        "enabled": entry.enabled,
                        "masked": apatracode_config::mask_key(&entry.key),
                    })
                })
                .collect();
            pools.insert(id.clone(), Value::Array(rows));
        }
        value["keyPools"] = Value::Object(pools);
        value
    }

    pub fn resolved_for(&self, provider_id: &str, model: &str) -> Option<ResolvedModel> {
        let provider = self
            .config
            .providers
            .get(provider_id)
            .filter(|provider| provider.enabled)?;
        let base_url = if provider.base_url.is_empty() {
            provider.service.default_base_url().to_string()
        } else {
            provider.base_url.clone()
        };
        let api_key = apatracode_config::env_api_key(provider_id).or_else(|| {
            self.credentials
                .keys
                .get(provider_id)
                .filter(|key| !key.is_empty())
                .cloned()
        });
        let mut api_keys: Vec<String> = Vec::new();
        if let Some(key) = &api_key {
            api_keys.push(key.clone());
        }
        if let Some(pool) = self.credentials.pools.get(provider_id) {
            for entry in pool {
                if entry.enabled && !entry.key.is_empty() && !api_keys.contains(&entry.key) {
                    api_keys.push(entry.key.clone());
                }
            }
        }
        let headers = provider.headers.clone();
        let proxy = provider.proxy.clone().or_else(|| self.config.proxy.clone());
        let thinking = self.config.thinking_for(provider_id, model);
        Some(ResolvedModel {
            provider_id: provider_id.to_string(),
            service: provider.service,
            model: model.to_string(),
            base_url,
            api_key,
            api_keys,
            headers,
            proxy,
            thinking,
        })
    }

    pub fn apply_patch(&mut self, patch: &Value) -> Result<(), ConfigError> {
        let original_config = self.config.clone();
        let original_credentials = self.credentials.clone();
        let result = self.apply_patch_inner(patch);
        if result.is_err() {
            self.config = original_config;
            self.credentials = original_credentials;
        }
        result
    }

    fn apply_patch_inner(&mut self, patch: &Value) -> Result<(), ConfigError> {
        if let Some(value) = patch.get("defaultModel") {
            self.config.default_model = if value.is_null() {
                None
            } else {
                Some(
                    value
                        .as_str()
                        .ok_or_else(|| ConfigError::Parse("defaultModel must be a string".into()))?
                        .to_string(),
                )
            };
        }
        if let Some(value) = patch.get("permission") {
            self.config.permission = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("permission: {error}")))?;
        }
        if let Some(value) = patch.get("language") {
            self.config.language = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("language: {error}")))?;
        }
        if let Some(value) = patch.get("defaultAgent") {
            self.config.default_agent = if value.is_null() {
                None
            } else {
                Some(
                    value
                        .as_str()
                        .ok_or_else(|| ConfigError::Parse("defaultAgent must be a string".into()))?
                        .to_string(),
                )
            };
        }
        if let Some(value) = patch.get("agents") {
            self.config.agents = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("agents: {error}")))?;
        }
        if let Some(value) = patch.get("instructions") {
            self.config.instructions = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("instructions: {error}")))?;
        }
        if let Some(value) = patch.get("references") {
            self.config.references = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("references: {error}")))?;
        }
        if let Some(value) = patch.get("permissions") {
            self.config.permissions = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("permissions: {error}")))?;
        }
        if let Some(value) = patch.get("memory") {
            self.config.memory = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("memory: {error}")))?;
        }
        if let Some(value) = patch.get("subagents") {
            self.config.subagents = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("subagents: {error}")))?;
        }
        if let Some(value) = patch.get("autoContinue") {
            self.config.auto_continue = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("autoContinue: {error}")))?;
        }
        if let Some(value) = patch.get("steering") {
            self.config.steering = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("steering: {error}")))?;
        }
        if let Some(value) = patch.get("thinking") {
            self.config.thinking = if value.is_null() {
                None
            } else {
                Some(
                    value
                        .as_str()
                        .ok_or_else(|| ConfigError::Parse("thinking must be a string".into()))?
                        .to_string(),
                )
            };
        }
        if let Some(value) = patch.get("fallback") {
            self.config.fallback = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("fallback: {error}")))?;
        }
        if let Some(value) = patch.get("retry") {
            self.config.retry = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("retry: {error}")))?;
        }
        if let Some(value) = patch.get("proxy") {
            self.config.proxy = if value.is_null() {
                None
            } else {
                Some(
                    value
                        .as_str()
                        .ok_or_else(|| ConfigError::Parse("proxy must be a string".into()))?
                        .to_string(),
                )
            };
        }
        if let Some(value) = patch.get("askUserTimeoutSecs") {
            self.config.ask_user_timeout_secs = value
                .as_u64()
                .filter(|secs| *secs > 0)
                .ok_or_else(|| ConfigError::Parse("askUserTimeoutSecs must be positive".into()))?;
        }
        if let Some(value) = patch.get("requestLog") {
            self.config.request_log = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("requestLog: {error}")))?;
        }
        if let Some(value) = patch.get("theme") {
            self.config.theme = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("theme: {error}")))?;
        }
        if let Some(value) = patch.get("compaction") {
            self.config.compaction = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("compaction: {error}")))?;
        }
        if let Some(value) = patch.get("permissionRules") {
            self.config.permission_rules = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("permissionRules: {error}")))?;
        }
        if let Some(value) = patch.get("providerPolicy") {
            self.config.provider_policy = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("providerPolicy: {error}")))?;
        }
        if let Some(providers) = patch.get("providers").and_then(Value::as_object) {
            for (id, value) in providers {
                if value.is_null() {
                    self.config.providers.remove(id);
                    self.credentials.keys.remove(id);
                    continue;
                }
                let api_key = value
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let api_keys = value.get("apiKeys").cloned();
                let mut provider_value = value.clone();
                if let Some(object) = provider_value.as_object_mut() {
                    object.remove("apiKey");
                    object.remove("apiKeys");
                }
                let provider: ProviderConfig = serde_json::from_value(provider_value)
                    .map_err(|error| ConfigError::Parse(format!("provider `{id}`: {error}")))?;
                self.config.providers.insert(id.clone(), provider);
                if let Some(key) = api_key {
                    if key.is_empty() {
                        self.credentials.keys.remove(id);
                    } else {
                        self.credentials.keys.insert(id.clone(), key);
                    }
                }
                if let Some(keys) = api_keys {
                    let existing = self.credentials.pools.get(id).cloned().unwrap_or_default();
                    let parsed = parse_named_keys(id, &keys, &existing)?;
                    if parsed.is_empty() {
                        self.credentials.pools.remove(id);
                    } else {
                        self.credentials.pools.insert(id.clone(), parsed);
                    }
                }
            }
        }
        if let Some(value) = patch.get("webSearch") {
            self.config.web_search = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::Parse(format!("webSearch: {error}")))?;
        }
        if let Some(skills) = patch.get("skills").and_then(Value::as_object) {
            if let Some(paths) = skills.get("paths") {
                self.config.skills.paths = serde_json::from_value(paths.clone())
                    .map_err(|error| ConfigError::Parse(format!("skills.paths: {error}")))?;
            }
            if let Some(enable) = skills.get("enable") {
                self.config.skills.enable = serde_json::from_value(enable.clone())
                    .map_err(|error| ConfigError::Parse(format!("skills.enable: {error}")))?;
            }
            if let Some(disable) = skills.get("disable") {
                self.config.skills.disable = serde_json::from_value(disable.clone())
                    .map_err(|error| ConfigError::Parse(format!("skills.disable: {error}")))?;
            }
            if let Some(auto_load) = skills.get("auto_load").or_else(|| skills.get("autoLoad")) {
                self.config.skills.auto_load = serde_json::from_value(auto_load.clone())
                    .map_err(|error| ConfigError::Parse(format!("skills.auto_load: {error}")))?;
            }
        }
        if let Some(servers) = patch
            .get("mcp")
            .and_then(|mcp| mcp.get("servers"))
            .and_then(Value::as_object)
        {
            for (name, value) in servers {
                if value.is_null() {
                    self.config.mcp.servers.remove(name);
                    continue;
                }
                let server: apatracode_config::McpServerConfig =
                    serde_json::from_value(value.clone()).map_err(|error| {
                        ConfigError::Parse(format!("mcp server `{name}`: {error}"))
                    })?;
                self.config.mcp.servers.insert(name.clone(), server);
            }
        }
        self.config.validate().map_err(ConfigError::Parse)?;
        self.persist()
    }

    /// Reloads global + workspace + env config layers for a workspace before a run.
    /// Skips when no config files or env overrides exist so in-memory test configs survive.
    pub fn reload_workspace_config(&mut self, workspace: &Path) -> Result<(), ConfigError> {
        let Some(data_dir) = self.data_dir() else {
            return Ok(());
        };
        let workspace_file = workspace.join(".apatracode").join("config.jsonc");
        let has_env = std::env::var("APATRACODE_CONFIG").is_ok_and(|value| !value.is_empty())
            || std::env::var("APATRACODE_CONFIG_CONTENT").is_ok_and(|value| !value.is_empty());
        if !self.config_path.exists() && !workspace_file.exists() && !has_env {
            return Ok(());
        }
        let loaded =
            apatracode_config::load_layered_with_env(&data_dir, Some(workspace), |name| {
                std::env::var(name).ok()
            })?;
        self.config = loaded.config;
        self.credentials = loaded.credentials;
        self.config_path = loaded.config_path;
        Ok(())
    }

    /// All configured secrets (credentials, pools and provider env keys), for redaction.
    pub fn secrets(&self) -> Vec<String> {
        let mut secrets: Vec<String> = Vec::new();
        let mut push = |value: &str| {
            if !value.is_empty() && !secrets.iter().any(|existing| existing == value) {
                secrets.push(value.to_string());
            }
        };
        for key in self.credentials.keys.values() {
            push(key);
        }
        for pool in self.credentials.pools.values() {
            for entry in pool {
                push(&entry.key);
            }
        }
        for token in self.credentials.mcp_tokens.values() {
            push(&token.access_token);
            if let Some(refresh) = &token.refresh_token {
                push(refresh);
            }
        }
        for id in self.config.providers.keys() {
            if let Some(key) = apatracode_config::env_api_key(id) {
                push(&key);
            }
        }
        if let Ok(key) = std::env::var("APATRACODE_API_KEY") {
            push(&key);
        }
        secrets
    }

    pub fn persist(&self) -> Result<(), ConfigError> {
        let Some(dir) = self.data_dir() else {
            return Ok(());
        };
        save_config(&dir, &self.config)?;
        save_credentials(&dir, &self.credentials)?;
        Ok(())
    }
}

/// Parses a named-key list patch. Entries without a key keep the stored key of the
/// same name; a new name must carry its key. Removed names are dropped.
fn parse_named_keys(
    provider_id: &str,
    keys: &Value,
    existing: &[apatracode_config::NamedKey],
) -> Result<Vec<apatracode_config::NamedKey>, ConfigError> {
    let items = keys.as_array().ok_or_else(|| {
        ConfigError::Parse(format!("provider `{provider_id}` apiKeys must be a list"))
    })?;
    let mut parsed: Vec<apatracode_config::NamedKey> = Vec::new();
    for item in items {
        let name = item["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                ConfigError::Parse(format!(
                    "provider `{provider_id}` apiKeys entries need a name"
                ))
            })?
            .to_string();
        if parsed.iter().any(|entry| entry.name == name) {
            return Err(ConfigError::Parse(format!(
                "provider `{provider_id}` apiKeys has duplicate name `{name}`"
            )));
        }
        let enabled = match item.get("enabled") {
            None | Some(Value::Null) => true,
            Some(value) => value.as_bool().ok_or_else(|| {
                ConfigError::Parse(format!(
                    "provider `{provider_id}` key `{name}` enabled must be true or false"
                ))
            })?,
        };
        let key = match item.get("key") {
            Some(Value::String(key)) if !key.is_empty() => key.clone(),
            _ => existing
                .iter()
                .find(|entry| entry.name == name)
                .map(|entry| entry.key.clone())
                .filter(|key| !key.is_empty())
                .ok_or_else(|| {
                    ConfigError::Parse(format!(
                        "provider `{provider_id}` key `{name}` needs a key value"
                    ))
                })?,
        };
        parsed.push(apatracode_config::NamedKey { name, key, enabled });
    }
    Ok(parsed)
}

pub async fn list_models_catalog(
    state: &ConfigState,
    provider_id: &str,
) -> Result<Vec<apatracode_providers::catalog::ModelInfo>, String> {
    let Some(provider) = state.config.providers.get(provider_id) else {
        return Err(format!("unknown provider `{provider_id}`"));
    };
    if !provider.enabled {
        return Err(format!("provider `{provider_id}` is disabled"));
    }
    let resolved = state
        .resolved_for(provider_id, "")
        .ok_or_else(|| format!("unknown provider `{provider_id}`"))?;
    let models = apatracode_providers::catalog::catalog_for_provider(
        provider_id,
        provider,
        resolved.api_key.as_deref(),
        state.data_dir().as_deref(),
        true,
    )
    .await;
    if models.is_empty() {
        Err(format!("provider `{provider_id}` returned no models"))
    } else {
        Ok(models)
    }
}

pub async fn list_models(state: &ConfigState, provider_id: &str) -> Result<Vec<String>, String> {
    Ok(list_models_catalog(state, provider_id)
        .await?
        .into_iter()
        .map(|model| model.id)
        .collect())
}

pub async fn test_provider(
    state: &ConfigState,
    provider_id: &str,
    model: &str,
    key_name: Option<&str>,
) -> Result<Vec<String>, String> {
    let Some(provider) = state.config.providers.get(provider_id) else {
        return Err(format!("unknown provider `{provider_id}`"));
    };
    if !provider.enabled {
        return Err(format!("provider `{provider_id}` is disabled"));
    }
    let mut resolved = state
        .resolved_for(provider_id, model)
        .ok_or_else(|| format!("unknown provider `{provider_id}`"))?;
    if let Some(name) = key_name {
        let entry = state
            .credentials
            .pools
            .get(provider_id)
            .and_then(|pool| pool.iter().find(|entry| entry.name == name))
            .ok_or_else(|| format!("unknown key `{name}`"))?;
        resolved.api_key = Some(entry.key.clone());
        resolved.api_keys = vec![entry.key.clone()];
    }
    let provider =
        apatracode_providers::try_from_resolved(&resolved).map_err(|error| error.to_string())?;
    let request = ProviderRequest {
        model: model.to_string(),
        messages: vec![Message::user("ping")],
        tools: Vec::new(),
        system: None,
    };
    let mut stream = provider.stream(request);
    use futures_util::StreamExt;
    let mut answered = false;
    while let Some(item) = stream.next().await {
        match item {
            Ok(ProviderEvent::Finished { .. }) => {
                answered = true;
                break;
            }
            Ok(ProviderEvent::Usage { .. }) => {}
            Ok(_) => answered = true,
            Err(error) => return Err(error.to_string()),
        }
    }
    if !answered {
        return Err("provider returned no response".to_string());
    }
    Ok(list_models(state, provider_id).await.unwrap_or_default())
}
