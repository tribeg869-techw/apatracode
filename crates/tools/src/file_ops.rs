//! `move_file` and `delete_file` with workspace-root protection.

use std::path::Path;

use serde_json::{Value, json};

use crate::file_util::resolve_in_workspace;
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

pub struct MoveFile;
pub struct DeleteFile;

fn safe_relative(path: &str) -> Result<(), ToolError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(ToolError("workspace root cannot be changed".into()));
    }
    let has_normal = Path::new(trimmed)
        .components()
        .any(|part| matches!(part, std::path::Component::Normal(_)));
    if !has_normal {
        return Err(ToolError("workspace root cannot be changed".into()));
    }
    Ok(())
}

#[async_trait::async_trait]
impl Tool for MoveFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "move_file",
            description: "Move or rename a file or directory inside the workspace.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "destination": { "type": "string" },
                    "overwrite": { "type": "boolean" }
                },
                "required": ["path", "destination"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!(
            "move {} to {}",
            args["path"].as_str().unwrap_or("?"),
            args["destination"].as_str().unwrap_or("?")
        )
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let path = args["path"]
            .as_str()
            .ok_or_else(|| ToolError("move_file needs `path`".into()))?;
        let destination = args["destination"]
            .as_str()
            .ok_or_else(|| ToolError("move_file needs `destination`".into()))?;
        safe_relative(path)?;
        safe_relative(destination)?;
        let overwrite = args["overwrite"].as_bool().unwrap_or(false);
        let source = resolve_in_workspace(cwd, path)?;
        let target = resolve_in_workspace(cwd, destination)?;
        if !source.exists() {
            return Err(ToolError(format!("`{path}` does not exist")));
        }
        if target.exists() && !overwrite {
            return Err(ToolError(format!(
                "`{destination}` already exists; pass overwrite=true to replace it"
            )));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ToolError(format!("cannot create parent of `{destination}`: {error}"))
            })?;
        }
        if target.is_dir() {
            return Err(ToolError(format!("`{destination}` is a directory")));
        }
        std::fs::rename(&source, &target)
            .map_err(|error| ToolError(format!("cannot move `{path}`: {error}")))?;
        Ok(ToolOutput {
            content: format!("moved {path} to {destination}"),
        })
    }
}

#[async_trait::async_trait]
impl Tool for DeleteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "delete_file",
            description: "Delete a file or directory inside the workspace. Directories need recursive=true.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "recursive": { "type": "boolean" }
                },
                "required": ["path"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("delete {}", args["path"].as_str().unwrap_or("?"))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let path = args["path"]
            .as_str()
            .ok_or_else(|| ToolError("delete_file needs `path`".into()))?;
        safe_relative(path)?;
        let recursive = args["recursive"].as_bool().unwrap_or(false);
        let target = resolve_in_workspace(cwd, path)?;
        let meta = std::fs::symlink_metadata(&target)
            .map_err(|error| ToolError(format!("cannot inspect `{path}`: {error}")))?;
        if meta.is_dir() {
            if !recursive {
                return Err(ToolError(format!(
                    "`{path}` is a directory; pass recursive=true to delete it"
                )));
            }
            std::fs::remove_dir_all(&target)
                .map_err(|error| ToolError(format!("cannot delete `{path}`: {error}")))?;
        } else {
            std::fs::remove_file(&target)
                .map_err(|error| ToolError(format!("cannot delete `{path}`: {error}")))?;
        }
        Ok(ToolOutput {
            content: format!("deleted {path}"),
        })
    }
}
