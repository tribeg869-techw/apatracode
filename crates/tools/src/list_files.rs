//! `list_files`: sorted relative file paths under the session working directory.

use std::path::Path;

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

const DEFAULT_DEPTH: usize = 3;
const MAX_ENTRIES: usize = 500;
const MAX_WALK_ENTRIES: usize = 5000;

pub struct ListFiles;

fn walk(
    dir: &Path,
    root: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
    rules: &crate::file_util::IgnoreRules,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    names.sort();
    for path in names {
        if out.len() >= MAX_WALK_ENTRIES {
            return;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if crate::file_util::is_ignored_name(name) {
            continue;
        }
        let Ok(file_type) = std::fs::symlink_metadata(&path).map(|meta| meta.file_type())
        else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !relative.is_empty() && rules.is_ignored(&relative, file_type.is_dir()) {
            continue;
        }
        if file_type.is_dir() {
            if depth < max_depth {
                walk(&path, root, depth + 1, max_depth, out, rules);
            }
        } else if file_type.is_file() && !relative.is_empty() {
            out.push(relative);
        }
    }
}

#[async_trait::async_trait]
impl Tool for ListFiles {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "list_files",
            description: "List files under the session working directory.",
            parameters: json!({
                "type": "object",
                    "properties": {
                    "depth": {"type": "integer", "minimum": 1, "maximum": 6},
                    "offset": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 5000}
                }
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, _args: &Value) -> String {
        "list files".to_string()
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let max_depth = args["depth"]
            .as_u64()
            .map_or(DEFAULT_DEPTH, |depth| depth.clamp(1, 6) as usize);
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = args["limit"]
            .as_u64()
            .map_or(MAX_ENTRIES, |n| n.clamp(1, 5000) as usize);
        let cwd = cwd.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let root = std::fs::canonicalize(&cwd)
                .map_err(|e| ToolError(format!("cannot resolve working directory: {e}")))?;
            let mut out = Vec::new();
            let rules = crate::file_util::IgnoreRules::load(&root);
            walk(&root, &root, 1, max_depth, &mut out, &rules);
            let total = out.len();
            let start = offset.min(total);
            let end = start.saturating_add(limit).min(total);
            let mut content = out[start..end].join("\n");
            if end < total {
                content.push_str(&format!(
                    "\n… truncated (showing {}-{} of {total} files; next_offset={end})",
                    start + 1,
                    end
                ));
            }
            Ok(ToolOutput { content })
        })
        .await
        .map_err(|e| ToolError(format!("listing task failed: {e}")))?
    }
}
