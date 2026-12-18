//! Engine-owned configuration state and provider checks.

use std::path::{Path, PathBuf};

use apatracode_config::{
    Config, ConfigError, Credentials, ProviderConfig, ProviderService, ResolvedModel, save_config,
    save_credentials,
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

    /// Config plus `hasKey` flags. Credentials are never included.
    pub fn sanitized(&self) -> Value {
        let mut value = serde_json::to_value(&self.config).unwrap_or(Value::Null);
        let mut has_key = Map::new();
        for id in self.config.providers.keys() {
            let present = apatracode_config::env_api_key(id).is_some()
                || self
                    .credentials
                    .keys
                    .get(id)
                    .is_some_and(|key| !key.is_empty());
            has_key.insert(id.clone(), Value::Bool(present));
        }
        value["hasKey"] = Value::Object(has_key);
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
        Some(ResolvedModel {
            provider_id: provider_id.to_string(),
            service: provider.service,
            model: model.to_string(),
            base_url,
            api_key,
        })
    }

    pub fn apply_patch(&mut self, patch: &Value) -> Result<(), ConfigError> {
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
                let provider: ProviderConfig = serde_json::from_value(value.clone())
                    .map_err(|error| ConfigError::Parse(format!("provider `{id}`: {error}")))?;
                self.config.providers.insert(id.clone(), provider);
                if let Some(key) = api_key {
                    if key.is_empty() {
                        self.credentials.keys.remove(id);
                    } else {
                        self.credentials.keys.insert(id.clone(), key);
                    }
                }
            }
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
        self.persist()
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

fn endpoint_models_url(service: ProviderService, base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    match service {
        ProviderService::Anthropic => {
            if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            }
        }
        ProviderService::Gemini => {
            if base.ends_with("/v1beta") {
                format!("{base}/models")
            } else {
                format!("{base}/v1beta/models")
            }
        }
        ProviderService::OpenRouter | ProviderService::OpenAiCompatible => {
            format!("{base}/models")
        }
    }
}

async fn fetch_models(resolved: &ResolvedModel) -> Result<Vec<String>, String> {
    let client = reqwest::Client::new();
    let url = endpoint_models_url(resolved.service, &resolved.base_url);
    let mut builder = client.get(&url);
    match resolved.service {
        ProviderService::Anthropic => {
            builder = builder.header("anthropic-version", "2023-06-01");
            if let Some(key) = &resolved.api_key {
                builder = builder.header("x-api-key", key);
            }
        }
        ProviderService::Gemini => {
            if let Some(key) = &resolved.api_key {
                builder = builder.header("x-goog-api-key", key);
            }
        }
        ProviderService::OpenRouter | ProviderService::OpenAiCompatible => {
            if let Some(key) = &resolved.api_key {
                builder = builder.bearer_auth(key);
            }
        }
    }
    let response = builder
        .send()
        .await
        .map_err(|error| format!("request failed: {error}"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "{status}: {}",
            text.chars().take(200).collect::<String>()
        ));
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("invalid model list: {error}"))?;
    let mut ids = Vec::new();
    match resolved.service {
        ProviderService::Gemini => {
            if let Some(models) = value["models"].as_array() {
                for model in models {
                    if let Some(name) = model["name"].as_str() {
                        ids.push(name.trim_start_matches("models/").to_string());
                    }
                }
            }
        }
        _ => {
            if let Some(data) = value["data"].as_array() {
                for model in data {
                    if let Some(id) = model["id"].as_str() {
                        ids.push(id.to_string());
                    }
                }
            }
        }
    }
    Ok(ids)
}

pub async fn list_models(state: &ConfigState, provider_id: &str) -> Result<Vec<String>, String> {
    let Some(provider) = state.config.providers.get(provider_id) else {
        return Err(format!("unknown provider `{provider_id}`"));
    };
    let static_models: Vec<String> = provider.models.iter().map(|m| m.id.clone()).collect();
    let Some(resolved) = state.resolved_for(provider_id, "") else {
        return Err(format!("unknown provider `{provider_id}`"));
    };
    match fetch_models(&resolved).await {
        Ok(models) if !models.is_empty() => Ok(models),
        Ok(_) => {
            if static_models.is_empty() {
                Err("provider returned no models".to_string())
            } else {
                Ok(static_models)
            }
        }
        Err(error) => {
            if static_models.is_empty() {
                Err(error)
            } else {
                Ok(static_models)
            }
        }
    }
}

pub async fn test_provider(
    state: &ConfigState,
    provider_id: &str,
    model: &str,
) -> Result<Vec<String>, String> {
    if !state.config.providers.contains_key(provider_id) {
        return Err(format!("unknown provider `{provider_id}`"));
    }
    let Some(resolved) = state.resolved_for(provider_id, model) else {
        return Err(format!("unknown provider `{provider_id}`"));
    };
    let provider =
        apatracode_providers::try_from_resolved(&resolved).map_err(|error| error.to_string())?;
    let request = ProviderRequest {
        model: model.to_string(),
        messages: vec![Message::user("ping")],
        tools: Vec::new(),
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
            Ok(_) => answered = true,
            Err(error) => return Err(error.to_string()),
        }
    }
    if !answered {
        return Err("provider returned no response".to_string());
    }
    Ok(list_models(state, provider_id).await.unwrap_or_default())
}
