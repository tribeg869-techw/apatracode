//! `grep`: literal case-insensitive text search under the session working directory.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec, resolve_in_cwd};

const MAX_MATCHES: usize = 2000;
const MAX_FILES: usize = 2000;
const MAX_FILE_BYTES: u64 = 1_048_576;

pub struct Grep;

fn search_dir(
    dir: &Path,
    root: &Path,
    needle: &str,
    matches: &mut Vec<String>,
    scanned: &mut usize,
    rules: &crate::file_util::IgnoreRules,
) {
    if *scanned >= MAX_FILES || matches.len() >= MAX_MATCHES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if *scanned >= MAX_FILES || matches.len() >= MAX_MATCHES {
            return;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if crate::file_util::is_ignored_name(name) {
            continue;
        }
        let relative_for_rules = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !relative_for_rules.is_empty() && rules.is_ignored(&relative_for_rules, path.is_dir()) {
            continue;
        }
        if std::fs::symlink_metadata(&path)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            continue;
        }
        if path.is_dir() {
            search_dir(&path, root, needle, matches, scanned, rules);
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        *scanned += 1;
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let relative = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.display().to_string());
        for (index, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(needle) {
                matches.push(format!("{relative}:{}: {}", index + 1, line.trim_end()));
                if matches.len() >= MAX_MATCHES {
                    return;
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl Tool for Grep {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "grep",
            description: "Search text files under the session working directory (case-insensitive).",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "path": {"type": "string"},
                    "offset": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500}
                },
                "required": ["query"]
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("grep {}", args["query"].as_str().unwrap_or("?"))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let query = args["query"]
            .as_str()
            .ok_or_else(|| ToolError("grep needs a string `query`".into()))?;
        if query.is_empty() {
            return Err(ToolError("`query` must not be empty".into()));
        }
        let base = match args["path"].as_str() {
            Some(path) => resolve_in_cwd(cwd, path)?,
            None => cwd.to_path_buf(),
        };
        let needle = query.to_lowercase();
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = args["limit"]
            .as_u64()
            .map_or(100, |n| n.clamp(1, 500) as usize);
        let cwd = cwd.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let root = std::fs::canonicalize(&cwd)
                .map_err(|e| ToolError(format!("cannot resolve working directory: {e}")))?;
            let base = std::fs::canonicalize(&base)
                .map_err(|e| ToolError(format!("cannot resolve search path: {e}")))?;
            if !base.starts_with(&root) {
                return Err(ToolError("search path is outside the workspace".into()));
            }
            let mut matches = Vec::new();
            let mut scanned = 0;
            let rules = crate::file_util::IgnoreRules::load(&root);
            search_dir(&base, &root, &needle, &mut matches, &mut scanned, &rules);
            let total = matches.len();
            let start = offset.min(total);
            let end = start.saturating_add(limit).min(total);
            let mut content = matches[start..end].join("\n");
            if end < total {
                content.push_str(&format!(
                    "\n… truncated (showing {}-{} of {total} matches; next_offset={end})",
                    start + 1,
                    end
                ));
            }
            Ok(ToolOutput { content })
        })
        .await
        .map_err(|e| ToolError(format!("search task failed: {e}")))?
    }
}
