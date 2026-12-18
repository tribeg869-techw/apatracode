//! Model catalog fetching, caching and capability parsing.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_config::{ModelConfig, ProviderConfig, ProviderService};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const CACHE_MAX_AGE_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub input_price: Option<f64>,
    #[serde(default)]
    pub output_price: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheFile {
    fetched_at: u64,
    models: Vec<ModelInfo>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn cache_path(data_dir: &Path, provider_id: &str) -> PathBuf {
    let safe: String = provider_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    data_dir.join("model-catalogs").join(format!("{safe}.json"))
}

pub fn read_cache(
    data_dir: &Path,
    provider_id: &str,
    max_age_secs: Option<u64>,
) -> Option<Vec<ModelInfo>> {
    let text = fs::read_to_string(cache_path(data_dir, provider_id)).ok()?;
    let cache: CacheFile = serde_json::from_str(&text).ok()?;
    if let Some(max_age) = max_age_secs
        && now_secs().saturating_sub(cache.fetched_at) > max_age
    {
        return None;
    }
    Some(cache.models)
}

pub fn write_cache(data_dir: &Path, provider_id: &str, models: &[ModelInfo]) {
    let path = cache_path(data_dir, provider_id);
    if let Some(parent) = path.parent()
        && fs::create_dir_all(parent).is_err()
    {
        return;
    }
    let cache = CacheFile {
        fetched_at: now_secs(),
        models: models.to_vec(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&cache) {
        let _ = fs::write(path, text);
    }
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .filter(|value| value.is_finite())
}

pub fn parse_openai_models(value: &Value) -> Vec<ModelInfo> {
    let mut models = Vec::new();
    if let Some(items) = value["data"].as_array() {
        for item in items {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let context_window = item["context_length"]
                .as_u64()
                .or_else(|| item["context_window"].as_u64())
                .or_else(|| item["max_context_length"].as_u64())
                .or_else(|| item["top_provider"]["context_length"].as_u64())
                .map(|value| value as u32);
            let mut reasoning = item["reasoning"].as_bool().unwrap_or(false);
            if let Some(params) = item["supported_parameters"].as_array() {
                reasoning |= params.iter().any(|param| {
                    param.as_str() == Some("reasoning")
                        || param.as_str() == Some("include_reasoning")
                });
            }
            let mut vision = item["vision"].as_bool().unwrap_or(false);
            if let Some(modalities) = item["architecture"]["input_modalities"].as_array() {
                vision |= modalities
                    .iter()
                    .any(|modality| matches!(modality.as_str(), Some("image") | Some("vision")));
            }
            let input_price = number(&item["pricing"]["prompt"])
                .or_else(|| number(&item["input_price"]))
                .map(|price| {
                    if item["pricing"]["prompt"].is_string() {
                        price * 1_000_000.0
                    } else {
                        price
                    }
                });
            let output_price = number(&item["pricing"]["completion"])
                .or_else(|| number(&item["output_price"]))
                .map(|price| {
                    if item["pricing"]["completion"].is_string() {
                        price * 1_000_000.0
                    } else {
                        price
                    }
                });
            models.push(ModelInfo {
                id: id.to_string(),
                context_window,
                reasoning,
                vision,
                input_price,
                output_price,
            });
        }
    }
    models
}

pub fn parse_anthropic_models(value: &Value) -> Vec<ModelInfo> {
    let mut models = Vec::new();
    if let Some(items) = value["data"].as_array() {
        for item in items {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let context_window = item["max_input_tokens"]
                .as_u64()
                .or_else(|| item["context_window"].as_u64())
                .or_else(|| item["max_tokens"].as_u64())
                .map(|value| value as u32);
            models.push(ModelInfo {
                id: id.to_string(),
                context_window,
                reasoning: item["reasoning"].as_bool().unwrap_or(false)
                    || item["capabilities"]["thinking"].as_bool().unwrap_or(false),
                vision: item["vision"].as_bool().unwrap_or(false)
                    || item["capabilities"]["vision"].as_bool().unwrap_or(false),
                input_price: number(&item["input_price"]),
                output_price: number(&item["output_price"]),
            });
        }
    }
    models
}

pub fn parse_gemini_models(value: &Value) -> Vec<ModelInfo> {
    let mut models = Vec::new();
    if let Some(items) = value["models"].as_array() {
        for item in items {
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            let id = name.trim_start_matches("models/");
            let context_window = item["inputTokenLimit"].as_u64().map(|value| value as u32);
            let reasoning = item["thinking"].as_bool().unwrap_or(false)
                || id.contains("gemini-2.5")
                || id.contains("thinking");
            models.push(ModelInfo {
                id: id.to_string(),
                context_window,
                reasoning,
                vision: id.contains("vision") || id.starts_with("gemini"),
                input_price: number(&item["input_price"]),
                output_price: number(&item["output_price"]),
            });
        }
    }
    models
}

fn models_dev_provider_keys(service: ProviderService) -> &'static [&'static str] {
    match service {
        ProviderService::Anthropic => &["anthropic"],
        ProviderService::Gemini => &["google", "gemini"],
        ProviderService::OpenRouter => &["openrouter"],
        ProviderService::OpenAiCompatible => &["openai"],
    }
}

pub fn parse_models_dev(value: &Value, service: ProviderService) -> Vec<ModelInfo> {
    let root = value.get("providers").unwrap_or(value);
    for key in models_dev_provider_keys(service) {
        let Some(provider) = root.get(*key) else {
            continue;
        };
        let Some(models) = provider["models"].as_object() else {
            continue;
        };
        let mut out = Vec::new();
        for (id, model) in models {
            let context_window = model["limit"]["context"].as_u64().map(|v| v as u32);
            let reasoning = model["reasoning"].as_bool().unwrap_or(false);
            let vision = model["modalities"]["input"]
                .as_array()
                .map(|items| items.iter().any(|item| item.as_str() == Some("image")))
                .unwrap_or(false);
            out.push(ModelInfo {
                id: id.clone(),
                context_window,
                reasoning,
                vision,
                input_price: number(&model["cost"]["input"]),
                output_price: number(&model["cost"]["output"]),
            });
        }
        if !out.is_empty() {
            out.sort_by(|a, b| a.id.cmp(&b.id));
            return out;
        }
    }
    Vec::new()
}

async fn fetch_json(
    client: &reqwest::Client,
    url: &str,
    service: ProviderService,
    api_key: Option<&str>,
) -> Result<Value, String> {
    let mut builder = client
        .get(url)
        .header("Accept", "application/json")
        .timeout(std::time::Duration::from_secs(5));
    match service {
        ProviderService::Anthropic => {
            builder = builder.header("anthropic-version", "2023-06-01");
            if let Some(key) = api_key {
                builder = builder.header("x-api-key", key);
            }
        }
        ProviderService::Gemini => {
            if let Some(key) = api_key {
                builder = builder.header("x-goog-api-key", key);
            }
        }
        ProviderService::OpenRouter | ProviderService::OpenAiCompatible => {
            if let Some(key) = api_key {
                builder = builder.bearer_auth(key);
            }
        }
    }
    let response = builder.send().await.map_err(|error| error.to_string())?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "{status}: {}",
            text.chars().take(200).collect::<String>()
        ));
    }
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

pub async fn fetch_catalog(
    service: ProviderService,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ModelInfo>, String> {
    let client = crate::build_client(None);
    let base = base_url.trim_end_matches('/');
    let (url, parser): (String, fn(&Value) -> Vec<ModelInfo>) = match service {
        ProviderService::Anthropic => (
            if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            },
            parse_anthropic_models,
        ),
        ProviderService::Gemini => (
            if base.ends_with("/v1beta") {
                format!("{base}/models")
            } else {
                format!("{base}/v1beta/models")
            },
            parse_gemini_models,
        ),
        ProviderService::OpenRouter | ProviderService::OpenAiCompatible => {
            (format!("{base}/models"), parse_openai_models)
        }
    };
    let value = fetch_json(&client, &url, service, api_key).await?;
    let models = parser(&value);
    if models.is_empty() {
        Err("model endpoint returned no models".into())
    } else {
        Ok(models)
    }
}

pub async fn fetch_models_dev(service: ProviderService) -> Result<Vec<ModelInfo>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|error| error.to_string())?;
    let value = fetch_json(&client, "https://models.dev/api.json", service, None).await?;
    let models = parse_models_dev(&value, service);
    if models.is_empty() {
        Err("models.dev had no matching provider".into())
    } else {
        Ok(models)
    }
}

fn static_models(provider: &ProviderConfig) -> Vec<ModelInfo> {
    provider
        .models
        .iter()
        .map(|model| ModelInfo {
            id: model.id.clone(),
            context_window: model.context_window,
            reasoning: model.reasoning,
            vision: model.vision,
            input_price: model.input_price,
            output_price: model.output_price,
        })
        .collect()
}

fn merge_config(models: &mut Vec<ModelInfo>, config_models: &[ModelConfig]) {
    for configured in config_models {
        match models.iter_mut().find(|model| model.id == configured.id) {
            Some(entry) => {
                if configured.context_window.is_some() {
                    entry.context_window = configured.context_window;
                }
                entry.reasoning |= configured.reasoning;
                entry.vision |= configured.vision;
                if configured.input_price.is_some() {
                    entry.input_price = configured.input_price;
                }
                if configured.output_price.is_some() {
                    entry.output_price = configured.output_price;
                }
            }
            None => models.push(ModelInfo {
                id: configured.id.clone(),
                context_window: configured.context_window,
                reasoning: configured.reasoning,
                vision: configured.vision,
                input_price: configured.input_price,
                output_price: configured.output_price,
            }),
        }
    }
}

/// Live catalog with cache and models.dev/static fallbacks. When `fetch` is false
/// only cache and configured models are used.
pub async fn catalog_for_provider(
    provider_id: &str,
    provider: &ProviderConfig,
    api_key: Option<&str>,
    data_dir: Option<&Path>,
    fetch: bool,
) -> Vec<ModelInfo> {
    if let Some(data_dir) = data_dir
        && let Some(mut models) = read_cache(data_dir, provider_id, Some(CACHE_MAX_AGE_SECS))
    {
        merge_config(&mut models, &provider.models);
        return models;
    }
    let mut base_url = provider.base_url.clone();
    if base_url.is_empty() {
        base_url = provider.service.default_base_url().to_string();
    }
    if fetch {
        if let Ok(mut models) = fetch_catalog(provider.service, &base_url, api_key).await {
            merge_config(&mut models, &provider.models);
            if let Some(data_dir) = data_dir {
                write_cache(data_dir, provider_id, &models);
            }
            return models;
        }
        if let Ok(mut models) = fetch_models_dev(provider.service).await {
            merge_config(&mut models, &provider.models);
            if let Some(data_dir) = data_dir {
                write_cache(data_dir, provider_id, &models);
            }
            return models;
        }
    }
    if let Some(data_dir) = data_dir
        && let Some(mut models) = read_cache(data_dir, provider_id, None)
    {
        merge_config(&mut models, &provider.models);
        return models;
    }
    let mut models = static_models(provider);
    merge_config(&mut models, &provider.models);
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models
}
