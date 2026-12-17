//! `edit_file`: replaces an exact string inside a file in the session working directory.

use std::path::Path;

use serde_json::{Value, json};

use crate::diff::unified_diff;
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec, resolve_in_cwd};

pub struct EditFile;

fn apply_edit(
    old: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<String, ToolError> {
    if old_string.is_empty() {
        return Err(ToolError("`old_string` must not be empty".into()));
    }
    let count = old.matches(old_string).count();
    if count == 0 {
        return Err(ToolError("`old_string` was not found in the file".into()));
    }
    if count > 1 && !replace_all {
        return Err(ToolError(format!(
            "`old_string` matches {count} places; pass replace_all or give more context"
        )));
    }
    Ok(if replace_all {
        old.replace(old_string, new_string)
    } else {
        old.replacen(old_string, new_string, 1)
    })
}

#[async_trait::async_trait]
impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "edit_file",
            description: "Replace an exact string inside a file in the session working directory.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                },
                "required": ["path", "old_string", "new_string"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("edit {}", args["path"].as_str().unwrap_or("?"))
    }

    fn preview(&self, args: &Value, cwd: &Path) -> Option<String> {
        let path = args["path"].as_str()?;
        let old_string = args["old_string"].as_str()?;
        let new_string = args["new_string"].as_str()?;
        let replace_all = args["replace_all"].as_bool().unwrap_or(false);
        let target = resolve_in_cwd(cwd, path).ok()?;
        let old = std::fs::read_to_string(&target).ok()?;
        let new = apply_edit(&old, old_string, new_string, replace_all).ok()?;
        Some(unified_diff(path, &old, &new))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let path = args["path"]
            .as_str()
            .ok_or_else(|| ToolError("edit_file needs a string `path`".into()))?;
        let old_string = args["old_string"]
            .as_str()
            .ok_or_else(|| ToolError("edit_file needs a string `old_string`".into()))?;
        let new_string = args["new_string"]
            .as_str()
            .ok_or_else(|| ToolError("edit_file needs a string `new_string`".into()))?;
        let replace_all = args["replace_all"].as_bool().unwrap_or(false);
        let target = resolve_in_cwd(cwd, path)?;

        let old = tokio::fs::read_to_string(&target)
            .await
            .map_err(|e| ToolError(format!("cannot read `{path}`: {e}")))?;
        let new = apply_edit(&old, old_string, new_string, replace_all)?;
        tokio::fs::write(&target, &new)
            .await
            .map_err(|e| ToolError(format!("cannot write `{path}`: {e}")))?;
        Ok(ToolOutput {
            content: format!("edited {path}"),
        })
    }
}
