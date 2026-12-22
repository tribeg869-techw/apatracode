//! Config (`config.jsonc`) and credentials (`credentials.json`, mode 0600).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub mod jsonc;
pub mod merge;
pub mod plugins;

pub const DEFAULT_CONTEXT_WINDOW: u32 = 128_000;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid config: {0}")]
    Parse(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderService {
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "openrouter")]
    OpenRouter,
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
}

impl ProviderService {
    pub fn default_base_url(self) -> &'static str {
        match self {
            ProviderService::Anthropic => "https://api.anthropic.com",
            ProviderService::Gemini => "https://generativelanguage.googleapis.com",
            ProviderService::OpenRouter => "https://openrouter.ai/api/v1",
            ProviderService::OpenAiCompatible => "https://api.openai.com/v1",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelConfig {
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
    #[serde(default)]
    pub cache_input_price: Option<f64>,
    #[serde(default)]
    pub thinking: Option<String>,
    #[serde(default)]
    pub tools: ToolFilter,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderConfig {
    pub name: String,
    pub service: ProviderService,
    #[serde(default)]
    pub base_url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub proxy: Option<String>,
    #[serde(default)]
    pub models: Vec<ModelConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FallbackTarget {
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RetryConfig {
    pub max_retries: u8,
    pub base_delay_ms: u64,
    pub stream_stall_timeout_ms: u64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 2,
            base_delay_ms: 500,
            stream_stall_timeout_ms: 60_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RequestLogConfig {
    pub enabled: bool,
    pub include_bodies: bool,
    pub include_headers: bool,
    pub keep_on_device: bool,
    pub paused: bool,
    pub max_entries: usize,
}

impl Default for RequestLogConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            include_bodies: false,
            include_headers: false,
            keep_on_device: true,
            paused: false,
            max_entries: 200,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedKey {
    pub name: String,
    pub key: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// Masked form of a stored key for display. Short keys never show any characters.
pub fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < 12 {
        return "••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PermissionPreset {
    Guard,
    #[default]
    Forge,
    Blaze,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionEffect {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub action: String,
    pub resource: String,
    pub effect: PermissionEffect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionConfig {
    pub auto: bool,
    pub trigger_percent: u8,
    pub keep_tokens: u32,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            auto: true,
            trigger_percent: 80,
            keep_tokens: 15_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpServerConfig {
    Local {
        command: Vec<String>,
        #[serde(default)]
        environment: HashMap<String, String>,
        #[serde(default)]
        disabled: bool,
    },
    Remote {
        url: String,
        #[serde(default)]
        headers: HashMap<String, String>,
        #[serde(default)]
        disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transport: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth: Option<McpOAuthConfig>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OAuthConfig {
    /// Fixed loopback port for the MCP OAuth sign-in callback; none picks a random port.
    #[serde(default)]
    pub redirect_port: Option<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpOAuthConfig {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
}

impl McpServerConfig {
    pub fn is_disabled(&self) -> bool {
        match self {
            McpServerConfig::Local { disabled, .. } | McpServerConfig::Remote { disabled, .. } => {
                *disabled
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfig {
    #[serde(default)]
    pub servers: HashMap<String, McpServerConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WebSearchKind {
    #[default]
    Tavily,
    Brave,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchProvider {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub kind: WebSearchKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebSearchConfig {
    #[serde(default)]
    pub providers: Vec<WebSearchProvider>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillsConfig {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub enable: Vec<String>,
    #[serde(default)]
    pub disable: Vec<String>,
    #[serde(rename = "auto_load", alias = "autoLoad", default)]
    pub auto_load: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LspServerConfig {
    pub name: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LspConfig {
    #[serde(default)]
    pub servers: Vec<LspServerConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginsConfig {
    #[serde(default)]
    pub paths: Vec<String>,
    /// Hooks only run when explicitly enabled here (they execute plugin commands).
    #[serde(default)]
    pub hooks_enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PermissionSettings {
    #[serde(default)]
    pub read: Option<PermissionEffect>,
    #[serde(default)]
    pub edit: Option<PermissionEffect>,
    #[serde(default)]
    pub delete: Option<PermissionEffect>,
    #[serde(default)]
    pub shell: Option<PermissionEffect>,
    #[serde(default)]
    pub network: Option<PermissionEffect>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReferenceConfig {
    pub path: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderPolicyConfig {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolFilter {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentConfig {
    pub description: String,
    pub instructions: String,
    pub tools: ToolFilter,
    pub model: Option<String>,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryConfig {
    pub enabled: bool,
    pub max_core_lines: usize,
    pub max_core_chars: usize,
    pub max_topic_chars: usize,
    pub max_entries_per_folder: usize,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_core_lines: 200,
            max_core_chars: 4000,
            max_topic_chars: 4000,
            max_entries_per_folder: 100,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubagentConfig {
    pub enabled: bool,
    pub allow_action_tools: bool,
    pub model: Option<String>,
    pub max_steps: usize,
}

impl Default for SubagentConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_action_tools: false,
            model: None,
            max_steps: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoContinueConfig {
    pub enabled: bool,
    pub max_retries: u8,
}

impl Default for AutoContinueConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_retries: 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SteeringMode {
    #[default]
    Steer,
    AfterTask,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Config {
    pub default_model: Option<String>,
    pub default_agent: Option<String>,
    pub agents: HashMap<String, AgentConfig>,
    pub instructions: Vec<String>,
    pub references: Vec<ReferenceConfig>,
    pub permissions: PermissionSettings,
    pub memory: MemoryConfig,
    pub steering: SteeringMode,
    pub subagents: SubagentConfig,
    pub auto_continue: AutoContinueConfig,
    pub permission: PermissionPreset,
    pub permission_rules: Vec<PermissionRule>,
    pub provider_policy: ProviderPolicyConfig,
    pub language: Language,
    pub theme: Theme,
    pub thinking: Option<String>,
    pub context_windows: HashMap<String, u32>,
    pub learned_context_windows: HashMap<String, u32>,
    pub compaction: CompactionConfig,
    pub fallback: Vec<FallbackTarget>,
    pub retry: RetryConfig,
    pub ask_user_timeout_secs: u64,
    pub proxy: Option<String>,
    pub oauth: OAuthConfig,
    pub request_log: RequestLogConfig,
    pub providers: HashMap<String, ProviderConfig>,
    pub mcp: McpConfig,
    pub skills: SkillsConfig,
    pub plugins: PluginsConfig,
    pub lsp: LspConfig,
    pub web_search: WebSearchConfig,
}

impl Default for Config {
    fn default() -> Self {
        let mut providers = HashMap::new();
        providers.insert(
            "anthropic".to_string(),
            ProviderConfig {
                name: "Anthropic".to_string(),
                service: ProviderService::Anthropic,
                base_url: ProviderService::Anthropic.default_base_url().to_string(),
                enabled: true,
                headers: HashMap::new(),
                proxy: None,
                models: Vec::new(),
            },
        );
        providers.insert(
            "gemini".to_string(),
            ProviderConfig {
                name: "Gemini".to_string(),
                service: ProviderService::Gemini,
                base_url: ProviderService::Gemini.default_base_url().to_string(),
                enabled: true,
                headers: HashMap::new(),
                proxy: None,
                models: Vec::new(),
            },
        );
        providers.insert(
            "openrouter".to_string(),
            ProviderConfig {
                name: "OpenRouter".to_string(),
                service: ProviderService::OpenRouter,
                base_url: ProviderService::OpenRouter.default_base_url().to_string(),
                enabled: true,
                headers: HashMap::new(),
                proxy: None,
                models: Vec::new(),
            },
        );
        providers.insert(
            "openai".to_string(),
            ProviderConfig {
                name: "OpenAI".to_string(),
                service: ProviderService::OpenAiCompatible,
                base_url: ProviderService::OpenAiCompatible
                    .default_base_url()
                    .to_string(),
                enabled: true,
                headers: HashMap::new(),
                proxy: None,
                models: Vec::new(),
            },
        );
        Self {
            default_model: None,
            default_agent: None,
            agents: HashMap::new(),
            instructions: Vec::new(),
            references: Vec::new(),
            permissions: PermissionSettings::default(),
            memory: MemoryConfig::default(),
            steering: SteeringMode::default(),
            subagents: SubagentConfig::default(),
            auto_continue: AutoContinueConfig::default(),
            permission: PermissionPreset::Forge,
            permission_rules: Vec::new(),
            provider_policy: ProviderPolicyConfig::default(),
            language: Language::En,
            theme: Theme::Dark,
            thinking: None,
            context_windows: HashMap::new(),
            learned_context_windows: HashMap::new(),
            compaction: CompactionConfig::default(),
            fallback: Vec::new(),
            retry: RetryConfig::default(),
            oauth: OAuthConfig::default(),
            ask_user_timeout_secs: 300,
            proxy: None,
            request_log: RequestLogConfig::default(),
            providers,
            mcp: McpConfig::default(),
            skills: SkillsConfig::default(),
            plugins: PluginsConfig::default(),
            lsp: LspConfig::default(),
            web_search: WebSearchConfig::default(),
        }
    }
}

impl Config {
    pub fn model_entry(&self, model: &str) -> Option<&ModelConfig> {
        for provider in self.providers.values() {
            if let Some(entry) = provider.models.iter().find(|entry| entry.id == model) {
                return Some(entry);
            }
        }
        None
    }

    pub fn context_window_with(&self, model: &str, catalog_window: Option<u32>) -> u32 {
        if let Some(tokens) = self.context_windows.get(model) {
            return *tokens;
        }
        if let Some(tokens) = self.learned_context_windows.get(model) {
            return *tokens;
        }
        if let Some(tokens) = self
            .model_entry(model)
            .and_then(|entry| entry.context_window)
        {
            return tokens;
        }
        catalog_window.unwrap_or(DEFAULT_CONTEXT_WINDOW)
    }

    pub fn context_window(&self, model: &str) -> u32 {
        self.context_window_with(model, None)
    }

    pub fn thinking_for(&self, provider_id: &str, model: &str) -> Option<String> {
        self.providers
            .get(provider_id)
            .and_then(|provider| provider.models.iter().find(|entry| entry.id == model))
            .and_then(|entry| entry.thinking.clone())
            .or_else(|| self.thinking.clone())
    }

    pub fn model_prices(&self, model: &str) -> Option<(f64, f64)> {
        let entry = self.model_entry(model)?;
        match (entry.input_price, entry.output_price) {
            (Some(input), Some(output)) => Some((input, output)),
            _ => None,
        }
    }

    pub fn model_tool_filter(&self, model: &str) -> Option<&ToolFilter> {
        self.model_entry(model).map(|entry| &entry.tools)
    }

    pub fn provider_allowed(&self, provider_id: &str, model: &str) -> bool {
        let matches = |entry: &str| {
            let entry = entry.trim();
            entry == provider_id
                || (!model.is_empty()
                    && (entry == format!("{provider_id}:{model}")
                        || entry == format!("{provider_id}/{model}")))
        };
        if self.provider_policy.deny.iter().any(|entry| matches(entry)) {
            return false;
        }
        self.provider_policy.allow.is_empty()
            || self
                .provider_policy
                .allow
                .iter()
                .any(|entry| matches(entry))
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.fallback.len() > 4 {
            return Err("fallback accepts at most 4 targets".into());
        }
        for target in &self.fallback {
            if target.provider.trim().is_empty() || target.model.trim().is_empty() {
                return Err("fallback targets need provider and model".into());
            }
            let Some(provider) = self.providers.get(&target.provider) else {
                return Err(format!(
                    "fallback provider `{}` is not configured",
                    target.provider
                ));
            };
            if !provider.enabled {
                return Err(format!(
                    "fallback provider `{}` is disabled",
                    target.provider
                ));
            }
        }
        if self.retry.max_retries > 5 {
            return Err("retry.maxRetries must be between 0 and 5".into());
        }
        if self.retry.stream_stall_timeout_ms == 0 {
            return Err("retry.streamStallTimeoutMs must be positive".into());
        }
        if self.ask_user_timeout_secs == 0 {
            return Err("askUserTimeoutSecs must be positive".into());
        }
        if self.request_log.max_entries == 0 {
            return Err("requestLog.maxEntries must be positive".into());
        }
        if let Some(level) = &self.thinking {
            validate_thinking(level)?;
        }
        if self.oauth.redirect_port == Some(0) {
            return Err("oauth.redirectPort must be between 1 and 65535".into());
        }
        for entry in self
            .provider_policy
            .allow
            .iter()
            .chain(self.provider_policy.deny.iter())
        {
            if entry.trim().is_empty() {
                return Err("providerPolicy entries must not be empty".into());
            }
        }
        for path in &self.plugins.paths {
            if path.trim().is_empty() {
                return Err("plugins.paths entries must not be empty".into());
            }
        }
        for proxy in std::iter::once(self.proxy.as_deref())
            .chain(
                self.providers
                    .values()
                    .map(|provider| provider.proxy.as_deref()),
            )
            .flatten()
        {
            let trimmed = proxy.trim();
            let valid_scheme = ["http://", "https://", "socks5://", "socks5h://"]
                .iter()
                .any(|prefix| trimmed.starts_with(prefix));
            let host = trimmed
                .split_once("://")
                .map(|(_, rest)| !rest.is_empty())
                .unwrap_or(false);
            if !valid_scheme || !host || trimmed.contains(char::is_whitespace) {
                return Err(format!("invalid proxy URL `{proxy}`"));
            }
        }
        for (index, server) in self.lsp.servers.iter().enumerate() {
            if server.name.trim().is_empty() {
                return Err(format!("lsp server #{} needs a name", index + 1));
            }
            if self
                .lsp
                .servers
                .iter()
                .filter(|other| other.name == server.name)
                .count()
                > 1
            {
                return Err(format!("duplicate lsp server name `{}`", server.name));
            }
            if server.command.is_empty() || server.command[0].trim().is_empty() {
                return Err(format!("lsp server `{}` needs a command", server.name));
            }
            if server.extensions.is_empty() {
                return Err(format!(
                    "lsp server `{}` needs at least one file extension",
                    server.name
                ));
            }
        }
        for provider in &self.web_search.providers {
            if provider.name.trim().is_empty() || provider.url.trim().is_empty() {
                return Err("webSearch providers need name and url".into());
            }
        }
        if let Some(default_agent) = &self.default_agent
            && !self.agents.contains_key(default_agent)
        {
            return Err(format!(
                "defaultAgent `{default_agent}` is not defined in agents"
            ));
        }
        for (name, agent) in &self.agents {
            if name.trim().is_empty() {
                return Err("agent names must not be empty".into());
            }
            if let Some(model) = &agent.model
                && !model.contains(':')
            {
                return Err(format!("agent `{name}` model must be `provider:model`"));
            }
            if agent
                .tools
                .allow
                .iter()
                .chain(agent.tools.deny.iter())
                .any(|p| p.trim().is_empty())
            {
                return Err(format!("agent `{name}` has an empty tool pattern"));
            }
        }
        for pattern in &self.instructions {
            let trimmed = pattern.trim_start_matches('!').trim();
            if trimmed.is_empty() {
                return Err("instruction patterns must not be empty".into());
            }
            if trimmed.split('/').any(|part| part == "..") {
                return Err(format!(
                    "instruction pattern `{pattern}` must not contain `..`"
                ));
            }
        }
        for reference in &self.references {
            let path = reference.path.trim();
            if path.is_empty() || path.split('/').any(|part| part == "..") {
                return Err(format!(
                    "reference `{}` must not contain `..`",
                    reference.path
                ));
            }
        }
        if self.memory.max_core_lines == 0
            || self.memory.max_core_chars == 0
            || self.memory.max_topic_chars == 0
            || self.memory.max_entries_per_folder == 0
        {
            return Err("memory limits must be positive".into());
        }
        if self.subagents.max_steps == 0 || self.subagents.max_steps > 30 {
            return Err("subagents.maxSteps must be between 1 and 30".into());
        }
        if let Some(model) = &self.subagents.model
            && !model.contains(':')
        {
            return Err("subagents.model must be `provider:model`".into());
        }
        if self.auto_continue.max_retries > 5 {
            return Err("autoContinue.maxRetries must be between 0 and 5".into());
        }
        for provider in self.providers.values() {
            for model in &provider.models {
                if let Some(level) = &model.thinking {
                    validate_thinking(level)?;
                }
            }
        }
        Ok(())
    }
}

fn validate_thinking(level: &str) -> Result<(), String> {
    match level {
        "off" | "low" | "medium" | "high" => Ok(()),
        other => Err(format!(
            "thinking level `{other}` must be off, low, medium or high"
        )),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpToken {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub token_endpoint: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub expires_at: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    #[serde(default)]
    pub keys: HashMap<String, String>,
    #[serde(default)]
    pub pools: HashMap<String, Vec<NamedKey>>,
    #[serde(default)]
    pub mcp_tokens: HashMap<String, McpToken>,
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub config: Config,
    pub credentials: Credentials,
    pub config_path: PathBuf,
    pub credentials_path: PathBuf,
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config.jsonc")
}

pub fn credentials_path(data_dir: &Path) -> PathBuf {
    data_dir.join("credentials.json")
}

pub fn load(data_dir: &Path) -> Result<Loaded, ConfigError> {
    load_layered_with_env(data_dir, None, |name| std::env::var(name).ok())
}

/// Layered load: global config -> workspace `.apatracode/config.jsonc` ->
/// `APATRACODE_CONFIG` -> `APATRACODE_CONFIG_CONTENT`. Objects merge recursively,
/// arrays concatenate, scalars replace and `null` clears an inherited value.
pub fn load_layered_with_env(
    data_dir: &Path,
    workspace: Option<&Path>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Loaded, ConfigError> {
    let layers = merge::layer_values(data_dir, workspace, &env)?;
    let merged = merge::merge_layers(&layers);
    let mut config: Config =
        serde_json::from_value(merged).map_err(|error| ConfigError::Parse(error.to_string()))?;
    plugins::apply_plugins(&mut config, Some(data_dir), workspace)?;
    config.validate().map_err(ConfigError::Parse)?;
    let credentials_file = credentials_path(data_dir);
    let credentials = if credentials_file.exists() {
        let text = fs::read_to_string(&credentials_file)?;
        serde_json::from_str(&text).map_err(|err| ConfigError::Parse(err.to_string()))?
    } else {
        Credentials::default()
    };
    Ok(Loaded {
        config,
        credentials,
        config_path: config_path(data_dir),
        credentials_path: credentials_file,
    })
}

pub fn save_config(data_dir: &Path, config: &Config) -> Result<(), ConfigError> {
    fs::create_dir_all(data_dir)?;
    let text =
        serde_json::to_string_pretty(config).map_err(|err| ConfigError::Parse(err.to_string()))?;
    fs::write(config_path(data_dir), format!("{text}\n"))?;
    Ok(())
}

pub fn save_credentials(data_dir: &Path, credentials: &Credentials) -> Result<(), ConfigError> {
    fs::create_dir_all(data_dir)?;
    let path = credentials_path(data_dir);
    let text = serde_json::to_string_pretty(credentials)
        .map_err(|err| ConfigError::Parse(err.to_string()))?;
    fs::write(&path, format!("{text}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModel {
    pub provider_id: String,
    pub service: ProviderService,
    pub model: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub api_keys: Vec<String>,
    pub headers: HashMap<String, String>,
    pub proxy: Option<String>,
    pub thinking: Option<String>,
}

/// Looks up the provider-specific API key from the environment, then the
/// generic `APATRACODE_API_KEY`.
pub fn env_api_key(provider_id: &str) -> Option<String> {
    provider_env_name(provider_id)
        .and_then(|name| std::env::var(name).ok())
        .filter(|key| !key.is_empty())
        .or_else(|| {
            std::env::var("APATRACODE_API_KEY")
                .ok()
                .filter(|key| !key.is_empty())
        })
}

fn provider_env_name(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "gemini" => Some("GEMINI_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "openai" => Some("OPENAI_API_KEY"),
        _ => None,
    }
}

/// Resolves the provider, model, base URL and API key. Environment variables
/// (`APATRACODE_MODEL`, `APATRACODE_BASE_URL`, `APATRACODE_API_KEY` and the
/// provider-specific key names) win over the config and credentials files.
pub fn resolve_model(config: &Config, credentials: &Credentials) -> Option<ResolvedModel> {
    resolve_model_with_env(config, credentials, |name| std::env::var(name).ok())
}

pub fn resolve_model_with_env(
    config: &Config,
    credentials: &Credentials,
    env: impl Fn(&str) -> Option<String>,
) -> Option<ResolvedModel> {
    let env_value = |name: &str| env(name).filter(|value| !value.is_empty());
    let env_model = env_value("APATRACODE_MODEL");

    let (provider_id, model) = if let Some(model_value) = env_model {
        if let Some((prefix, rest)) = model_value.split_once(':')
            && config.providers.contains_key(prefix)
        {
            (prefix.to_string(), rest.to_string())
        } else {
            let provider_id = config
                .default_model
                .as_deref()
                .and_then(|value| value.split_once(':'))
                .map(|(provider, _)| provider.to_string())
                .unwrap_or_else(|| "openai".to_string());
            (provider_id, model_value)
        }
    } else {
        let default = config.default_model.as_deref()?;
        let (provider_id, model) = default.split_once(':')?;
        (provider_id.to_string(), model.to_string())
    };

    let configured_provider = config.providers.get(&provider_id);
    if configured_provider.is_some_and(|provider| !provider.enabled) {
        return None;
    }
    let provider = configured_provider;
    let base_url = env_value("APATRACODE_BASE_URL")
        .or_else(|| {
            provider
                .map(|p| p.base_url.clone())
                .filter(|url| !url.is_empty())
        })
        .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
    let api_key = provider_env_name(&provider_id)
        .and_then(&env_value)
        .or_else(|| env_value("APATRACODE_API_KEY"))
        .or_else(|| {
            credentials
                .keys
                .get(&provider_id)
                .filter(|key| !key.is_empty())
                .cloned()
        });

    let service = provider
        .map(|p| p.service)
        .unwrap_or(ProviderService::OpenAiCompatible);
    let mut api_keys: Vec<String> = Vec::new();
    if let Some(key) = &api_key {
        api_keys.push(key.clone());
    }
    if let Some(pool) = credentials.pools.get(&provider_id) {
        for entry in pool {
            if entry.enabled && !entry.key.is_empty() && !api_keys.contains(&entry.key) {
                api_keys.push(entry.key.clone());
            }
        }
    }
    let headers = provider.map(|p| p.headers.clone()).unwrap_or_default();
    let proxy = provider
        .and_then(|p| p.proxy.clone())
        .or_else(|| config.proxy.clone());
    let thinking = config.thinking_for(&provider_id, &model);
    Some(ResolvedModel {
        provider_id,
        service,
        model,
        base_url,
        api_key,
        api_keys,
        headers,
        proxy,
        thinking,
    })
}

/// Names of MCP servers declared in a workspace `.apatracode/config.jsonc`, if any.
pub fn workspace_mcp_servers(workspace: &Path) -> Vec<String> {
    let path = workspace.join(".apatracode").join("config.jsonc");
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let cleaned = jsonc::strip(&text);
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&cleaned) else {
        return Vec::new();
    };
    value["mcp"]["servers"]
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}
