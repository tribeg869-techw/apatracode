//! Tool registry and built-in tools.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

pub mod background;
pub mod codegraph;
pub mod diff;
pub mod edit_file;
pub mod file_history;
pub mod file_ops;
pub mod file_util;
pub mod git;
pub mod grep;
pub mod list_files;
pub mod lsp;
pub mod memory;
pub mod net;
pub mod patch;
pub mod read_file;
pub mod read_tool_output;
pub mod references;
pub mod run_command;
pub mod skills;
pub mod todo;
pub mod web;
pub mod write_file;

pub use background::{
    BackgroundKillTool, BackgroundListTool, BackgroundShell, BackgroundStartTool,
};
pub use codegraph::CodeGraphTool;
pub use edit_file::EditFile;
pub use file_history::{FileHistoryTool, FileRestoreTool};
pub use file_ops::{DeleteFile, MoveFile};
pub use git::{
    GitBranch, GitCheckout, GitCommit, GitDiff, GitLog, GitPull, GitPush, GitShow, GitStatus,
};
pub use grep::Grep;
pub use list_files::ListFiles;
pub use lsp::LspTool;
pub use memory::{ForgetTool, RecallTool, RememberTool};
pub use patch::ApplyPatch;
pub use read_file::ReadFile;
pub use read_tool_output::ReadToolOutputTool;
pub use references::ReferenceReadTool;
pub use run_command::{RedactingRunCommand, RunCommand};
pub use skills::{SkillCatalog, SkillReadTool, SkillViewTool, SkillsListTool};
pub use todo::TodoWriteTool;
pub use web::{HttpRequestTool, WebFetchTool, WebSearchTool};
pub use write_file::WriteFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Read,
    Write,
    Execute,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub id: &'static str,
    pub description: &'static str,
    pub parameters: serde_json::Value,
    pub risk: Risk,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub content: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(pub String);

/// Joins `path` under `cwd`, refusing absolute paths and `..` components. The
/// target may not exist yet, so no canonicalisation happens here.
pub fn resolve_in_cwd(cwd: &Path, path: &str) -> Result<PathBuf, ToolError> {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(ToolError(format!(
            "path `{path}` must be relative to the workspace"
        )));
    }
    if candidate.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(ToolError(format!("path `{path}` is outside the workspace")));
    }
    Ok(cwd.join(candidate))
}

#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;

    fn summary(&self, _args: &serde_json::Value) -> String {
        self.spec().id.to_string()
    }

    fn preview(&self, _args: &serde_json::Value, _cwd: &Path) -> Option<String> {
        None
    }

    async fn execute(&self, args: serde_json::Value, cwd: &Path) -> Result<ToolOutput, ToolError>;
}

#[derive(Default)]
pub struct Registry {
    tools: Mutex<HashMap<&'static str, Arc<dyn Tool>>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, tool: Arc<dyn Tool>) {
        self.tools
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(tool.spec().id, tool);
    }

    pub fn unregister(&self, id: &str) {
        self.tools
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Tool>> {
        self.tools
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .cloned()
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        let tools = self.tools.lock().unwrap_or_else(|error| error.into_inner());
        let mut specs: Vec<ToolSpec> = tools.values().map(|tool| tool.spec()).collect();
        specs.sort_by_key(|spec| spec.id);
        specs
    }
}
