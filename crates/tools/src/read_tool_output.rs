//! `read_tool_output`: pages a saved long tool output from the data directory.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

pub struct ReadToolOutputTool {
    pub root: PathBuf,
}

fn sanitize(id: &str) -> String {
    id.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

#[async_trait::async_trait]
impl Tool for ReadToolOutputTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "read_tool_output",
            description: "Read a saved long tool output by call id, with line paging.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "call_id": { "type": "string" },
                    "offset": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500 }
                },
                "required": ["call_id"]
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!(
            "read tool output {}",
            args["call_id"].as_str().unwrap_or("")
        )
    }

    async fn execute(&self, args: Value, _cwd: &Path) -> Result<ToolOutput, ToolError> {
        let call_id = args["call_id"]
            .as_str()
            .ok_or_else(|| ToolError("read_tool_output needs `call_id`".into()))?;
        if call_id.is_empty() {
            return Err(ToolError("`call_id` must not be empty".into()));
        }
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = args["limit"].as_u64().map_or(200, |n| n.clamp(1, 500)) as usize;
        let path = self.root.join(format!("{}.txt", sanitize(call_id)));
        let content = std::fs::read_to_string(&path)
            .map_err(|error| ToolError(format!("cannot read saved output `{call_id}`: {error}")))?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let from = offset.min(total);
        let to = from.saturating_add(limit).min(total);
        let mut out = lines[from..to].join("\n");
        if to < total {
            out.push_str(&format!(
                "\n… truncated (showing {}-{} of {total} lines; next_offset={to})",
                from + 1,
                to
            ));
        }
        Ok(ToolOutput { content: out })
    }
}
