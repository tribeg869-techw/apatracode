//! Skill discovery tools exposed to the agent.

use std::path::{Path, PathBuf};

use apatracode_config::SkillsConfig;
use apatracode_skills::{Skill, enabled_skills, get_enabled, read_supporting_file};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    pub data_dir: Option<PathBuf>,
    pub config: SkillsConfig,
}

impl SkillCatalog {
    pub fn new(data_dir: Option<PathBuf>, config: SkillsConfig) -> Self {
        Self { data_dir, config }
    }

    fn discover(&self, cwd: &Path) -> Result<Vec<Skill>, ToolError> {
        enabled_skills(cwd, self.data_dir.as_deref(), &self.config)
            .map_err(|error| ToolError(error.to_string()))
    }

    fn find(&self, cwd: &Path, name: &str) -> Result<Skill, ToolError> {
        get_enabled(cwd, self.data_dir.as_deref(), &self.config, name)
            .map_err(|error| ToolError(error.to_string()))?
            .ok_or_else(|| ToolError(format!("skill `{name}` is not available or disabled")))
    }
}

pub struct SkillsListTool {
    catalog: SkillCatalog,
}

pub struct SkillViewTool {
    catalog: SkillCatalog,
}

pub struct SkillReadTool {
    catalog: SkillCatalog,
}

impl SkillsListTool {
    pub fn new(catalog: SkillCatalog) -> Self {
        Self { catalog }
    }
}

impl SkillViewTool {
    pub fn new(catalog: SkillCatalog) -> Self {
        Self { catalog }
    }
}

impl SkillReadTool {
    pub fn new(catalog: SkillCatalog) -> Self {
        Self { catalog }
    }
}

#[async_trait]
impl Tool for SkillsListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "skills_list",
            description: "List enabled skills available to the agent.",
            parameters: json!({ "type": "object", "properties": {} }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, _args: &Value) -> String {
        "list skills".to_string()
    }

    async fn execute(&self, _args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let skills = self.catalog.discover(cwd)?;
        if skills.is_empty() {
            return Ok(ToolOutput {
                content: "No skills are enabled.".to_string(),
            });
        }
        let lines: Vec<String> = skills
            .iter()
            .map(|skill| {
                if skill.description.is_empty() {
                    format!("- {} [{}]", skill.name, skill.topic)
                } else {
                    format!("- {} [{}]: {}", skill.name, skill.topic, skill.description)
                }
            })
            .collect();
        Ok(ToolOutput {
            content: lines.join("\n"),
        })
    }
}

#[async_trait]
impl Tool for SkillViewTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "skill_view",
            description: "Show a skill's metadata, full instructions and supporting files.",
            parameters: json!({
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("view skill {}", args["name"].as_str().unwrap_or(""))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let Some(name) = args["name"].as_str() else {
            return Err(ToolError("missing `name`".into()));
        };
        let skill = self.catalog.find(cwd, name)?;
        let mut content = format!(
            "# {}\n\nDescription: {}\nTopic: {}\nSource: {}\n\n{}\n",
            skill.name,
            skill.description,
            skill.topic,
            skill.source.as_str(),
            skill.content
        );
        if !skill.files.is_empty() {
            content.push_str("\nSupporting files:\n");
            for file in &skill.files {
                content.push_str(&format!("- {file}\n"));
            }
        }
        Ok(ToolOutput { content })
    }
}

#[async_trait]
impl Tool for SkillReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "skill_read",
            description: "Read a skill's raw body or a supporting file inside its directory.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "file": { "type": "string" }
                },
                "required": ["name"]
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        match args["file"].as_str() {
            Some(file) => format!(
                "read skill {} file {file}",
                args["name"].as_str().unwrap_or("")
            ),
            None => format!("read skill {}", args["name"].as_str().unwrap_or("")),
        }
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let Some(name) = args["name"].as_str() else {
            return Err(ToolError("missing `name`".into()));
        };
        let skill = self.catalog.find(cwd, name)?;
        if let Some(file) = args["file"].as_str() {
            let content =
                read_supporting_file(&skill, file).map_err(|error| ToolError(error.to_string()))?;
            return Ok(ToolOutput { content });
        }
        let mut content = skill.content;
        if !skill.files.is_empty() {
            content.push_str("\n\nSupporting files:\n");
            for file in &skill.files {
                content.push_str(&format!("- {file}\n"));
            }
        }
        Ok(ToolOutput { content })
    }
}
