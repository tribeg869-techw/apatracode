//! Session-scoped todo list tool.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoItem {
    pub content: String,
    pub status: String,
}

fn store() -> &'static Mutex<HashMap<String, Vec<TodoItem>>> {
    static STORE: OnceLock<Mutex<HashMap<String, Vec<TodoItem>>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(cwd: &Path) -> String {
    std::fs::canonicalize(cwd)
        .unwrap_or_else(|_| cwd.to_path_buf())
        .to_string_lossy()
        .to_string()
}

pub fn snapshot(cwd: &Path) -> Vec<TodoItem> {
    store()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key(cwd))
        .cloned()
        .unwrap_or_default()
}

pub struct TodoWriteTool;

#[async_trait::async_trait]
impl Tool for TodoWriteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "todo_write",
            description: "Replace the session todo list. Each todo has content and status pending|in_progress|completed.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        let count = args["todos"].as_array().map_or(0, Vec::len);
        format!("update todo list ({count} items)")
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let items = args["todos"]
            .as_array()
            .ok_or_else(|| ToolError("todo_write needs a `todos` array".into()))?;
        if items.len() > 50 {
            return Err(ToolError("todo list is limited to 50 items".into()));
        }
        let mut todos = Vec::new();
        for item in items {
            let content = item["content"]
                .as_str()
                .map(str::trim)
                .filter(|content| !content.is_empty())
                .ok_or_else(|| ToolError("each todo needs non-empty `content`".into()))?;
            let status = item["status"].as_str().unwrap_or("pending");
            if !matches!(status, "pending" | "in_progress" | "completed") {
                return Err(ToolError(format!("invalid todo status `{status}`")));
            }
            todos.push(TodoItem {
                content: content.to_string(),
                status: status.to_string(),
            });
        }
        store()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key(cwd), todos.clone());
        let lines: Vec<String> = todos
            .iter()
            .map(|todo| {
                let mark = match todo.status.as_str() {
                    "completed" => "[x]",
                    "in_progress" => "[~]",
                    _ => "[ ]",
                };
                format!("{mark} {}", todo.content)
            })
            .collect();
        Ok(ToolOutput {
            content: if lines.is_empty() {
                "todo list cleared".into()
            } else {
                lines.join("\n")
            },
        })
    }
}
