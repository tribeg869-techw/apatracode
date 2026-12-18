//! Environment and configuration diagnostics behind `/doctor`.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::config_state::ConfigState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

impl DoctorCheck {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "ok": self.ok,
            "detail": self.detail,
        })
    }
}

fn push(checks: &mut Vec<DoctorCheck>, name: &str, ok: bool, detail: String) {
    checks.push(DoctorCheck {
        name: name.to_string(),
        ok,
        detail,
    });
}

fn credentials_file_note(data_dir: Option<&Path>) -> Option<(bool, String)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = data_dir?;
        let metadata = fs::metadata(dir.join("credentials.json")).ok()?;
        let mode = metadata.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            Some((
                false,
                format!("credentials file mode {mode:04o} is too open (expected 0600)"),
            ))
        } else {
            Some((true, "credentials file mode 0600".to_string()))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        None
    }
}

/// Runs local checks. Paths are included only when `include_paths` is true so an
/// exported report can be shared without revealing the machine layout.
pub fn run(
    state: &ConfigState,
    tool_count: usize,
    mcp: &[(String, bool)],
    cwd: Option<&Path>,
    include_paths: bool,
) -> Vec<DoctorCheck> {
    let mut checks = Vec::new();
    let data_dir = state.data_dir();
    let config_path = if state.config_path.as_os_str().is_empty() {
        None
    } else if include_paths {
        Some(state.config_path.display().to_string())
    } else {
        Some("config.jsonc".to_string())
    };

    let config_ok = state.config_path.as_os_str().is_empty() || state.config_path.exists();
    let config_detail = if state.config_path.as_os_str().is_empty() {
        "using defaults".to_string()
    } else {
        let shown = config_path.as_deref().unwrap_or("config.jsonc");
        if config_ok {
            format!("loaded {shown}")
        } else {
            format!("missing {shown}")
        }
    };
    push(&mut checks, "config", config_ok, config_detail);

    let key_count = state.credentials.keys.len();
    let pool_count: usize = state.credentials.pools.values().map(Vec::len).sum();
    let token_count = state.credentials.mcp_tokens.len();
    let credentials_base =
        format!("{key_count} stored key(s), {pool_count} pool key(s), {token_count} MCP token(s)");
    let (credentials_ok, credentials_detail) = match credentials_file_note(data_dir.as_deref()) {
        Some((file_ok, note)) => (file_ok, format!("{credentials_base}; {note}")),
        None => (true, credentials_base),
    };
    push(
        &mut checks,
        "credentials",
        credentials_ok,
        credentials_detail,
    );

    let resolved = apatracode_config::resolve_model(&state.config, &state.credentials);
    push(
        &mut checks,
        "default model",
        resolved.is_some(),
        resolved
            .as_ref()
            .map(|model| format!("{}:{}", model.provider_id, model.model))
            .unwrap_or_else(|| "no model configured".to_string()),
    );

    let enabled_providers = state
        .config
        .providers
        .values()
        .filter(|provider| provider.enabled)
        .count();
    push(
        &mut checks,
        "providers",
        enabled_providers > 0,
        format!("{enabled_providers} enabled provider(s)"),
    );

    let mut bad_endpoints: Vec<String> = Vec::new();
    for (id, provider) in &state.config.providers {
        if !provider.enabled {
            continue;
        }
        let base = if provider.base_url.trim().is_empty() {
            provider.service.default_base_url()
        } else {
            provider.base_url.trim()
        };
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            bad_endpoints.push(format!("{id} ({base})"));
        }
    }
    push(
        &mut checks,
        "provider endpoints",
        bad_endpoints.is_empty(),
        if bad_endpoints.is_empty() {
            "all enabled endpoints use http(s)".to_string()
        } else {
            format!("invalid endpoint for: {}", bad_endpoints.join(", "))
        },
    );

    push(
        &mut checks,
        "tools",
        tool_count > 0,
        format!("{tool_count} tool(s)"),
    );

    let total = mcp.len();
    let connected = mcp.iter().filter(|(_, connected)| *connected).count();
    push(
        &mut checks,
        "MCP",
        connected == total,
        format!("{connected}/{total} server(s) connected"),
    );

    if let Some(cwd) = cwd {
        let exists = cwd.is_dir();
        let detail = if exists {
            match crate::skills::discover(cwd, data_dir.as_deref(), &state.config.skills) {
                Ok(skills) => format!("{} skill(s) available", skills.len()),
                Err(err) => format!("skills error: {err}"),
            }
        } else {
            "workspace is not a directory".to_string()
        };
        let skills_ok = exists
            && crate::skills::discover(cwd, data_dir.as_deref(), &state.config.skills).is_ok();
        push(&mut checks, "workspace", exists && skills_ok, detail);
    }

    match data_dir {
        None => push(
            &mut checks,
            "storage",
            true,
            "no data directory configured (in-memory config)".to_string(),
        ),
        Some(dir) => {
            let probe = dir.join(".doctor-probe");
            let result = fs::create_dir_all(&dir)
                .and_then(|_| fs::write(&probe, b"ok"))
                .and_then(|_| fs::read(&probe));
            let _ = fs::remove_file(&probe);
            let ok = result.is_ok();
            let mut detail = if ok {
                "data directory is writable".to_string()
            } else {
                format!(
                    "data directory is not writable: {}",
                    result.err().map(|err| err.to_string()).unwrap_or_default()
                )
            };
            if include_paths {
                detail.push_str(&format!(" ({})", dir.display()));
            }
            push(&mut checks, "storage", ok, detail);
        }
    }

    let compaction = &state.config.compaction;
    let window = resolved
        .as_ref()
        .map(|model| state.config.context_window(&model.model))
        .unwrap_or(apatracode_config::DEFAULT_CONTEXT_WINDOW);
    let compactor_ok = !compaction.auto
        || ((1..=99).contains(&compaction.trigger_percent) && compaction.keep_tokens < window);
    let compactor_detail = format!(
        "auto {}, trigger {}%, keep {} tokens (window {})",
        if compaction.auto { "on" } else { "off" },
        compaction.trigger_percent,
        compaction.keep_tokens,
        window
    );
    push(&mut checks, "compactor", compactor_ok, compactor_detail);

    checks
}

/// Plain-text report with configured secrets redacted.
pub fn report(checks: &[DoctorCheck], secrets: &[String]) -> String {
    checks
        .iter()
        .map(|check| {
            let detail = apatracode_providers::debug_log::redact_text(&check.detail, secrets);
            format!(
                "[{}] {}: {detail}",
                if check.ok { "ok" } else { "FAIL" },
                check.name
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
