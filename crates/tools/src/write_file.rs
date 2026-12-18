//! `write_file`: creates or replaces a text file inside the session working directory.

use std::path::Path;

use serde_json::{Value, json};

use crate::diff::unified_diff;
use crate::file_util::{atomic_write, ensure_not_symlink, read_utf8};
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec, resolve_in_cwd};

pub struct WriteFile;

#[async_trait::async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "write_file",
            description: "Create or replace a text file inside the session working directory.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["path", "content"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("write {}", args["path"].as_str().unwrap_or("?"))
    }

    fn preview(&self, args: &Value, cwd: &Path) -> Option<String> {
        let path = args["path"].as_str()?;
        let content = args["content"].as_str()?;
        let target = resolve_in_cwd(cwd, path).ok()?;
        let old = std::fs::read_to_string(&target).unwrap_or_default();
        Some(unified_diff(path, &old, content))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let path = args["path"]
            .as_str()
            .ok_or_else(|| ToolError("write_file needs a string `path`".into()))?;
        let content = args["content"]
            .as_str()
            .ok_or_else(|| ToolError("write_file needs a string `content`".into()))?;
        let target = resolve_in_cwd(cwd, path)?;
        ensure_not_symlink(&target, path)?;
        if target.exists() {
            read_utf8(&target, path)?;
        }

        let cwd_canon = tokio::fs::canonicalize(cwd)
            .await
            .map_err(|e| ToolError(format!("cannot resolve working directory: {e}")))?;
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ToolError(format!("cannot create directory for `{path}`: {e}")))?;
            let parent_canon = tokio::fs::canonicalize(parent)
                .await
                .map_err(|e| ToolError(format!("cannot resolve `{path}`: {e}")))?;
            if !parent_canon.starts_with(&cwd_canon) {
                return Err(ToolError(format!("path `{path}` is outside the workspace")));
            }
        }

        atomic_write(&target, content.as_bytes())
            .map_err(|e| ToolError(format!("cannot write `{path}`: {e}")))?;
        Ok(ToolOutput {
            content: format!("wrote {} bytes to {path}", content.len()),
        })
    }
}
