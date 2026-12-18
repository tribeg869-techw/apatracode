//! `read_file`: reads a text file inside the session working directory.

use std::path::Path;

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

const DEFAULT_LIMIT: usize = 2000;

pub struct ReadFile;

#[async_trait::async_trait]
impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "read_file",
            description: "Read a text file inside the session working directory.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start_line": {"type": "integer", "minimum": 1},
                    "limit": {"type": "integer", "minimum": 1}
                },
                "required": ["path"]
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("read {}", args["path"].as_str().unwrap_or("?"))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let path = args["path"]
            .as_str()
            .ok_or_else(|| ToolError("read_file needs a string `path`".into()))?;
        let start_line = args["start_line"].as_u64().map_or(1, |n| n.max(1)) as usize;
        let limit = args["limit"]
            .as_u64()
            .map_or(DEFAULT_LIMIT, |n| n as usize)
            .max(1);

        let cwd_path = cwd.to_path_buf();
        let original = cwd_path.join(path);
        if tokio::fs::symlink_metadata(&original)
            .await
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(ToolError(format!("refusing to follow symlink `{path}`")));
        }
        let cwd = tokio::fs::canonicalize(cwd)
            .await
            .map_err(|e| ToolError(format!("cannot resolve working directory: {e}")))?;
        let target = tokio::fs::canonicalize(cwd.join(path))
            .await
            .map_err(|e| ToolError(format!("cannot read `{path}`: {e}")))?;
        if !target.starts_with(&cwd) {
            return Err(ToolError(format!("path `{path}` is outside the workspace")));
        }
        if !tokio::fs::metadata(&target)
            .await
            .map_err(|e| ToolError(format!("cannot read `{path}`: {e}")))?
            .is_file()
        {
            return Err(ToolError(format!("`{path}` is not a file")));
        }

        let bytes = tokio::fs::read(&target)
            .await
            .map_err(|e| ToolError(format!("cannot read `{path}`: {e}")))?;
        let content = String::from_utf8(bytes)
            .map_err(|_| ToolError(format!("`{path}` is not UTF-8 text")))?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let from = (start_line - 1).min(total);
        let to = from.saturating_add(limit).min(total);
        let slice = &lines[from..to];
        let mut out = slice.join("\n");
        if to < total {
            out.push_str(&format!(
                "\n… truncated (showing {} of {total} lines)",
                slice.len()
            ));
        }
        Ok(ToolOutput { content: out })
    }
}
