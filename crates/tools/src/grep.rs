//! `grep`: literal case-insensitive text search under the session working directory.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec, resolve_in_cwd};

const MAX_MATCHES: usize = 100;
const MAX_FILES: usize = 2000;
const MAX_FILE_BYTES: u64 = 1_048_576;

pub struct Grep;

fn search_dir(dir: &Path, root: &Path, needle: &str, matches: &mut Vec<String>, scanned: &mut usize) {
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
        if name == ".git" || name == "target" {
            continue;
        }
        if path.is_dir() {
            search_dir(&path, root, needle, matches, scanned);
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
                    "path": {"type": "string"}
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
        let cwd = cwd.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let root = std::fs::canonicalize(&cwd)
                .map_err(|e| ToolError(format!("cannot resolve working directory: {e}")))?;
            let base = std::fs::canonicalize(&base)
                .map_err(|e| ToolError(format!("cannot resolve search path: {e}")))?;
            let mut matches = Vec::new();
            let mut scanned = 0;
            search_dir(&base, &root, &needle, &mut matches, &mut scanned);
            let mut content = matches.join("\n");
            if matches.len() >= MAX_MATCHES {
                content.push_str(&format!(
                    "\n… truncated (showing first {MAX_MATCHES} matches)"
                ));
            }
            Ok(ToolOutput { content })
        })
        .await
        .map_err(|e| ToolError(format!("search task failed: {e}")))?
    }
}
