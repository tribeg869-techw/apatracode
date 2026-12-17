//! `list_files`: sorted relative file paths under the session working directory.

use std::path::Path;

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

const DEFAULT_DEPTH: usize = 3;
const MAX_ENTRIES: usize = 500;

pub struct ListFiles;

fn walk(dir: &Path, root: &Path, depth: usize, max_depth: usize, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    names.sort();
    for path in names {
        if out.len() > MAX_ENTRIES {
            return;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name == ".git" || name == "target" {
            continue;
        }
        if path.is_dir() {
            if depth < max_depth {
                walk(&path, root, depth + 1, max_depth, out);
            }
        } else if let Ok(relative) = path.strip_prefix(root) {
            out.push(relative.to_string_lossy().replace('\\', "/"));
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
                    "depth": {"type": "integer", "minimum": 1, "maximum": 6}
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
        let cwd = cwd.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let root = std::fs::canonicalize(&cwd)
                .map_err(|e| ToolError(format!("cannot resolve working directory: {e}")))?;
            let mut out = Vec::new();
            walk(&root, &root, 1, max_depth, &mut out);
            let total = out.len();
            out.truncate(MAX_ENTRIES);
            let mut content = out.join("\n");
            if total > MAX_ENTRIES {
                content.push_str(&format!(
                    "\n… truncated (showing {MAX_ENTRIES} of {total} files)"
                ));
            }
            Ok(ToolOutput { content })
        })
        .await
        .map_err(|e| ToolError(format!("listing task failed: {e}")))?
    }
}
