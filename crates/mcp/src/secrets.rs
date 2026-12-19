//! MCP secret placeholders: `{env:NAME}`, `{secret:NAME}`, `{file:path}`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use apatracode_config::{Credentials, McpServerConfig};

use crate::McpError;

#[derive(Debug, Clone, Default)]
pub struct SecretContext {
    pub credentials: Credentials,
    pub workspace: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
}

impl SecretContext {
    pub fn new(
        credentials: Credentials,
        workspace: Option<PathBuf>,
        data_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            credentials,
            workspace,
            data_dir,
        }
    }

    fn file_base(&self) -> Option<&Path> {
        self.workspace.as_deref().or(self.data_dir.as_deref())
    }

    pub fn expand_text(&self, text: &str) -> Result<(String, Vec<String>), McpError> {
        let mut out = String::with_capacity(text.len());
        let mut secrets = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let Some(end) = after.find('}') else {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            };
            let placeholder = &after[..end];
            let replacement = if let Some(name) = placeholder.strip_prefix("env:") {
                let name = name.trim();
                std::env::var(name)
                    .ok()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        McpError::Config(format!("missing environment variable `{name}`"))
                    })?
            } else if let Some(name) = placeholder.strip_prefix("secret:") {
                let name = name.trim();
                self.credentials
                    .keys
                    .get(name)
                    .filter(|value| !value.is_empty())
                    .cloned()
                    .ok_or_else(|| McpError::Config(format!("missing secret `{name}`")))?
            } else if let Some(path) = placeholder.strip_prefix("file:") {
                let path = path.trim();
                let relative = Path::new(path);
                if path.is_empty()
                    || relative.is_absolute()
                    || relative.components().any(|part| {
                        matches!(
                            part,
                            std::path::Component::ParentDir
                                | std::path::Component::RootDir
                                | std::path::Component::Prefix(_)
                        )
                    })
                {
                    return Err(McpError::Config(format!(
                        "invalid secret file path `{path}`"
                    )));
                }
                let base = self.file_base().ok_or_else(|| {
                    McpError::Config("secret file path needs a workspace or data directory".into())
                })?;
                let target = base.join(relative);
                let base_canon = std::fs::canonicalize(base)
                    .map_err(|_| McpError::Config("secret file base is missing".into()))?;
                let target_canon = std::fs::canonicalize(&target)
                    .map_err(|_| McpError::Config(format!("missing secret file `{path}`")))?;
                if !target_canon.starts_with(&base_canon) {
                    return Err(McpError::Config(format!(
                        "secret file `{path}` is outside the workspace"
                    )));
                }
                let metadata = std::fs::metadata(&target_canon)
                    .map_err(|_| McpError::Config(format!("missing secret file `{path}`")))?;
                if metadata.len() > 1024 * 1024 {
                    return Err(McpError::Config(format!(
                        "secret file `{path}` is too large"
                    )));
                }
                std::fs::read_to_string(&target_canon)
                    .map_err(|error| {
                        McpError::Config(format!("cannot read secret file `{path}`: {error}"))
                    })?
                    .trim_end()
                    .to_string()
            } else {
                out.push_str(&rest[start..start + end + 2]);
                rest = &after[end + 1..];
                continue;
            };
            if !replacement.is_empty() && !secrets.contains(&replacement) {
                secrets.push(replacement.clone());
            }
            out.push_str(&replacement);
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Ok((out, secrets))
    }

    /// Expands placeholders in command/env/url/headers and returns the resolved
    /// config plus the secret values that must be redacted.
    pub fn expand_config(
        &self,
        config: &McpServerConfig,
    ) -> Result<(McpServerConfig, Vec<String>), McpError> {
        let mut secrets = Vec::new();
        let mut collect = |result: (String, Vec<String>)| -> String {
            for secret in result.1 {
                if !secret.is_empty() && !secrets.contains(&secret) {
                    secrets.push(secret);
                }
            }
            result.0
        };
        let resolved = match config {
            McpServerConfig::Local {
                command,
                environment,
                disabled,
            } => {
                let mut new_command = Vec::new();
                for arg in command {
                    new_command.push(collect(self.expand_text(arg)?));
                }
                let mut new_env = HashMap::new();
                for (key, value) in environment {
                    new_env.insert(key.clone(), collect(self.expand_text(value)?));
                }
                McpServerConfig::Local {
                    command: new_command,
                    environment: new_env,
                    disabled: *disabled,
                }
            }
            McpServerConfig::Remote {
                url,
                headers,
                disabled,
                transport,
                oauth,
            } => {
                let mut new_headers = HashMap::new();
                for (key, value) in headers {
                    new_headers.insert(key.clone(), collect(self.expand_text(value)?));
                }
                McpServerConfig::Remote {
                    url: collect(self.expand_text(url)?),
                    headers: new_headers,
                    disabled: *disabled,
                    transport: transport.clone(),
                    oauth: oauth.clone(),
                }
            }
        };
        Ok((resolved, secrets))
    }
}

pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "***");
        }
    }
    out
}
