//! Workspace memory files and `remember` / `recall` / `forget` tools.

use std::fs;
use std::path::{Path, PathBuf};

use apatracode_config::MemoryConfig;
use serde_json::{Value, json};

use crate::file_util::atomic_write;
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

const MAX_ENTRY_CHARS: usize = 2000;
const MAX_KEYWORDS: usize = 8;
const MAX_KEYWORD_CHARS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub folder: String,
    pub content: String,
    pub keywords: Vec<String>,
    pub trigger_only: bool,
}

fn memory_root(cwd: &Path) -> PathBuf {
    cwd.join(".apatracode")
}

fn core_path(cwd: &Path) -> PathBuf {
    memory_root(cwd).join("memory.md")
}

fn topic_dir(cwd: &Path) -> PathBuf {
    memory_root(cwd).join("memory")
}

fn sanitize_folder(folder: &str) -> Result<String, String> {
    if folder.contains('/') || folder.contains('\\') || folder.contains("..") {
        return Err("folder must be a simple name without path separators".into());
    }
    let cleaned: String = folder
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('-').to_string();
    if cleaned.is_empty() || cleaned.len() > 40 || cleaned == ".." {
        return Err("folder must be 1-40 chars of a-z, 0-9, '-' or '_'".into());
    }
    Ok(cleaned)
}

fn single_line(content: &str) -> String {
    content.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_topic_entry(entry: &MemoryEntry) -> String {
    let mut line = String::from("- ");
    if !entry.keywords.is_empty() {
        line.push_str(&format!("[keywords: {}] ", entry.keywords.join(", ")));
    }
    if entry.trigger_only {
        line.push_str("[trigger] ");
    }
    line.push_str(&single_line(&entry.content));
    line
}

fn parse_topic_entry(line: &str, folder: &str) -> Option<MemoryEntry> {
    let mut rest = line.trim().strip_prefix("- ")?.trim();
    let mut keywords = Vec::new();
    let mut trigger_only = false;
    if let Some(after) = rest.strip_prefix("[keywords: ")
        && let Some(end) = after.find(']')
    {
        keywords = after[..end]
            .split(',')
            .map(|keyword| keyword.trim().to_string())
            .filter(|keyword| !keyword.is_empty())
            .collect();
        rest = after[end + 1..].trim_start();
    }
    if let Some(after) = rest.strip_prefix("[trigger]") {
        trigger_only = true;
        rest = after.trim_start();
    }
    if rest.is_empty() {
        return None;
    }
    Some(MemoryEntry {
        folder: folder.to_string(),
        content: rest.to_string(),
        keywords,
        trigger_only,
    })
}

fn core_lines(cwd: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(core_path(cwd)) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn core_entries(cwd: &Path) -> Vec<MemoryEntry> {
    core_lines(cwd)
        .into_iter()
        .filter_map(|line| parse_topic_entry(&line, "core"))
        .collect()
}

fn topic_entries(cwd: &Path, folder: &str) -> Vec<MemoryEntry> {
    let path = topic_dir(cwd).join(format!("{folder}.md"));
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| parse_topic_entry(line, folder))
        .collect()
}

fn all_entries(cwd: &Path, folder: Option<&str>) -> Vec<MemoryEntry> {
    let mut entries = Vec::new();
    if folder.is_none() || folder == Some("core") {
        entries.extend(core_entries(cwd));
    }
    if let Some(folder) = folder {
        if folder != "core" {
            entries.extend(topic_entries(cwd, folder));
        }
        return entries;
    }
    const SKIP: &[&str] = &["memory.md"];
    let Ok(dir) = fs::read_dir(topic_dir(cwd)) else {
        return entries;
    };
    let mut folders: Vec<String> = dir
        .flatten()
        .filter_map(|entry| entry.path().file_name()?.to_str().map(str::to_string))
        .filter(|name| name.ends_with(".md") && !SKIP.contains(&name.as_str()))
        .map(|name| name.trim_end_matches(".md").to_string())
        .collect();
    folders.sort();
    for folder in folders {
        entries.extend(topic_entries(cwd, &folder));
    }
    entries
}

/// Core memory text injected into prompts, limited by lines and characters.
pub fn core_memory(cwd: &Path, config: &MemoryConfig) -> Option<String> {
    if !config.enabled {
        return None;
    }
    let lines = core_lines(cwd);
    if lines.is_empty() {
        return None;
    }
    let mut out = String::new();
    for line in lines.into_iter().take(config.max_core_lines) {
        let next_len = out.chars().count() + line.chars().count() + 1;
        if next_len > config.max_core_chars {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    (!out.trim().is_empty()).then_some(out)
}

pub fn remember(
    cwd: &Path,
    config: &MemoryConfig,
    content: &str,
    folder: Option<&str>,
    keywords: &[String],
    trigger_only: bool,
) -> Result<MemoryEntry, String> {
    if !config.enabled {
        return Err("memory is disabled in config".into());
    }
    let content = single_line(content);
    if content.is_empty() || content.chars().count() > MAX_ENTRY_CHARS {
        return Err(format!(
            "memory content must be 1-{MAX_ENTRY_CHARS} characters"
        ));
    }
    let folder = match folder {
        Some(folder) if !folder.trim().is_empty() => sanitize_folder(folder)?,
        _ => "general".to_string(),
    };
    let mut keywords: Vec<String> = keywords
        .iter()
        .map(|keyword| keyword.trim().to_lowercase())
        .filter(|keyword| !keyword.is_empty())
        .collect();
    keywords.sort();
    keywords.dedup();
    if keywords.len() > MAX_KEYWORDS
        || keywords
            .iter()
            .any(|keyword| keyword.chars().count() > MAX_KEYWORD_CHARS || keyword.contains(','))
    {
        return Err(format!(
            "at most {MAX_KEYWORDS} keywords of {MAX_KEYWORD_CHARS} chars without commas"
        ));
    }
    let entry = MemoryEntry {
        folder: folder.clone(),
        content: content.clone(),
        keywords,
        trigger_only,
    };
    if folder == "core" {
        if !entry.keywords.is_empty() || trigger_only {
            return Err("keywords and trigger_only apply to topic folders, not core".into());
        }
        let mut lines = core_lines(cwd);
        lines.push(format!("- {content}"));
        if lines.len() > config.max_core_lines {
            return Err(format!(
                "core memory limit is {} lines",
                config.max_core_lines
            ));
        }
        let text = lines.join("\n");
        if text.chars().count() > config.max_core_chars {
            return Err(format!(
                "core memory limit is {} characters",
                config.max_core_chars
            ));
        }
        let path = core_path(cwd);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        atomic_write(&path, format!("{text}\n").as_bytes())?;
        return Ok(entry);
    }
    let existing = topic_entries(cwd, &folder);
    if existing.len() >= config.max_entries_per_folder {
        return Err(format!(
            "folder `{folder}` reached the limit of {} entries",
            config.max_entries_per_folder
        ));
    }
    let path = topic_dir(cwd).join(format!("{folder}.md"));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut text = fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format_topic_entry(&entry));
    text.push('\n');
    if text.chars().count() > config.max_topic_chars * 4 {
        return Err(format!(
            "folder `{folder}` file is too large ({} characters)",
            config.max_topic_chars * 4
        ));
    }
    atomic_write(&path, text.as_bytes())?;
    Ok(entry)
}

pub fn recall(
    cwd: &Path,
    config: &MemoryConfig,
    query: Option<&str>,
    folder: Option<&str>,
    limit: usize,
) -> Result<Vec<MemoryEntry>, String> {
    if !config.enabled {
        return Err("memory is disabled in config".into());
    }
    let folder = match folder {
        Some(folder) if !folder.trim().is_empty() => Some(sanitize_folder(folder)?),
        _ => None,
    };
    let entries = all_entries(cwd, folder.as_deref());
    let needle = query.unwrap_or("").trim().to_lowercase();
    let mut scored: Vec<(usize, MemoryEntry)> = Vec::new();
    for entry in entries {
        if needle.is_empty() {
            if !entry.trigger_only {
                scored.push((0, entry));
            }
            continue;
        }
        let keyword_hit = entry
            .keywords
            .iter()
            .any(|keyword| !keyword.is_empty() && needle.contains(keyword.as_str()));
        if entry.trigger_only && !keyword_hit {
            continue;
        }
        let mut score = 0usize;
        if keyword_hit {
            score += 3;
        }
        let content_lower = entry.content.to_lowercase();
        if content_lower.contains(&needle) {
            score += 2;
        } else if needle
            .split_whitespace()
            .any(|word| word.len() >= 2 && content_lower.contains(word))
        {
            score += 1;
        }
        if entry
            .keywords
            .iter()
            .any(|keyword| keyword.contains(&needle))
        {
            score += 1;
        }
        if score > 0 {
            scored.push((score, entry));
        }
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.folder.cmp(&b.1.folder))
            .then_with(|| a.1.content.cmp(&b.1.content))
    });
    Ok(scored
        .into_iter()
        .take(limit.clamp(1, 50))
        .map(|(_, entry)| entry)
        .collect())
}

pub fn forget(
    cwd: &Path,
    config: &MemoryConfig,
    folder: Option<&str>,
    match_text: &str,
) -> Result<usize, String> {
    if !config.enabled {
        return Err("memory is disabled in config".into());
    }
    let needle = match_text.trim().to_lowercase();
    if needle.is_empty() {
        return Err("match_text must not be empty".into());
    }
    let folder = match folder {
        Some(folder) if !folder.trim().is_empty() => Some(sanitize_folder(folder)?),
        _ => None,
    };
    let mut removed = 0usize;
    if folder.is_none() || folder.as_deref() == Some("core") {
        let lines = core_lines(cwd);
        let kept: Vec<&String> = lines
            .iter()
            .filter(|line| !line.to_lowercase().contains(&needle))
            .collect();
        removed += lines.len() - kept.len();
        if removed > 0 {
            let text = kept
                .iter()
                .map(|line| line.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let path = core_path(cwd);
            if text.is_empty() {
                let _ = fs::remove_file(&path);
            } else {
                atomic_write(&path, format!("{text}\n").as_bytes())?;
            }
        }
    }
    let folders: Vec<String> = match &folder {
        Some(folder) if folder != "core" => vec![folder.clone()],
        Some(_) => Vec::new(),
        None => {
            let mut folders = Vec::new();
            if let Ok(dir) = fs::read_dir(topic_dir(cwd)) {
                for entry in dir.flatten() {
                    if let Some(name) = entry.path().file_name().and_then(|name| name.to_str())
                        && let Some(stem) = name.strip_suffix(".md")
                    {
                        folders.push(stem.to_string());
                    }
                }
            }
            folders.sort();
            folders
        }
    };
    for folder in folders {
        let entries = topic_entries(cwd, &folder);
        let kept: Vec<MemoryEntry> = entries
            .into_iter()
            .filter(|entry| !entry.content.to_lowercase().contains(&needle))
            .collect();
        let before = topic_entries(cwd, &folder).len();
        if before == kept.len() {
            continue;
        }
        removed += before - kept.len();
        let path = topic_dir(cwd).join(format!("{folder}.md"));
        if kept.is_empty() {
            let _ = fs::remove_file(&path);
        } else {
            let text = kept
                .iter()
                .map(format_topic_entry)
                .collect::<Vec<_>>()
                .join("\n");
            atomic_write(&path, format!("{text}\n").as_bytes())?;
        }
    }
    Ok(removed)
}

/// All memory entries, optionally limited to one folder (`core` or a topic name).
pub fn list_entries(cwd: &Path, folder: Option<&str>) -> Vec<MemoryEntry> {
    all_entries(cwd, folder)
}

/// Removes the first entry in `folder` whose text equals `content` (single-line normalised).
pub fn remove_exact(cwd: &Path, folder: &str, content: &str) -> Result<bool, String> {
    let target = single_line(content);
    if target.is_empty() {
        return Err("memory content must not be empty".into());
    }
    let folder = sanitize_folder(folder)?;
    if folder == "core" {
        let mut removed = false;
        let kept: Vec<String> = core_lines(cwd)
            .into_iter()
            .filter(|line| {
                if removed {
                    return true;
                }
                match parse_topic_entry(line, "core") {
                    Some(entry) if entry.content == target => {
                        removed = true;
                        false
                    }
                    _ => true,
                }
            })
            .collect();
        if !removed {
            return Ok(false);
        }
        let path = core_path(cwd);
        if kept.is_empty() {
            let _ = fs::remove_file(&path);
        } else {
            atomic_write(&path, format!("{}\n", kept.join("\n")).as_bytes())?;
        }
        return Ok(true);
    }
    let path = topic_dir(cwd).join(format!("{folder}.md"));
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(false);
    };
    let mut removed = false;
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| {
            if removed {
                return true;
            }
            match parse_topic_entry(line, &folder) {
                Some(entry) if entry.content == target => {
                    removed = true;
                    false
                }
                _ => true,
            }
        })
        .collect();
    if !removed {
        return Ok(false);
    }
    if kept.is_empty() {
        let _ = fs::remove_file(&path);
    } else {
        atomic_write(&path, format!("{}\n", kept.join("\n")).as_bytes())?;
    }
    Ok(true)
}

fn format_entries(entries: &[MemoryEntry]) -> String {
    if entries.is_empty() {
        return "No memories found.".into();
    }
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut meta = Vec::new();
            if !entry.keywords.is_empty() {
                meta.push(format!("keywords: {}", entry.keywords.join(", ")));
            }
            if entry.trigger_only {
                meta.push("trigger".into());
            }
            if meta.is_empty() {
                format!("{}. [{}] {}", index + 1, entry.folder, entry.content)
            } else {
                format!(
                    "{}. [{}] ({}) {}",
                    index + 1,
                    entry.folder,
                    meta.join("; "),
                    entry.content
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct RememberTool {
    pub config: MemoryConfig,
}

pub struct RecallTool {
    pub config: MemoryConfig,
}

pub struct ForgetTool {
    pub config: MemoryConfig,
}

#[async_trait::async_trait]
impl Tool for RememberTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "remember",
            description: "Store a memory entry in a workspace memory folder, with optional keywords and trigger-only flag.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "content": {"type": "string"},
                    "folder": {"type": "string"},
                    "keywords": {"type": "array", "items": {"type": "string"}},
                    "trigger_only": {"type": "boolean"}
                },
                "required": ["content"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!(
            "remember in {}",
            args["folder"].as_str().unwrap_or("general")
        )
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let content = args["content"]
            .as_str()
            .ok_or_else(|| ToolError("remember needs `content`".into()))?;
        let keywords: Vec<String> = args["keywords"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let entry = remember(
            cwd,
            &self.config,
            content,
            args["folder"].as_str(),
            &keywords,
            args["trigger_only"].as_bool().unwrap_or(false),
        )
        .map_err(ToolError)?;
        Ok(ToolOutput {
            content: format!("remembered in folder `{}`", entry.folder),
        })
    }
}

#[async_trait::async_trait]
impl Tool for RecallTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "recall",
            description: "Search workspace memories by query, folder and keywords; trigger-only entries need a keyword match.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "folder": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                }
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("recall {}", args["query"].as_str().unwrap_or(""))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let entries = recall(
            cwd,
            &self.config,
            args["query"].as_str(),
            args["folder"].as_str(),
            args["limit"]
                .as_u64()
                .map_or(10, |n| n.clamp(1, 50) as usize),
        )
        .map_err(ToolError)?;
        Ok(ToolOutput {
            content: format_entries(&entries),
        })
    }
}

#[async_trait::async_trait]
impl Tool for ForgetTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "forget",
            description: "Delete memory entries whose content matches the given text.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "match_text": {"type": "string"},
                    "folder": {"type": "string"}
                },
                "required": ["match_text"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("forget {}", args["match_text"].as_str().unwrap_or(""))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let match_text = args["match_text"]
            .as_str()
            .ok_or_else(|| ToolError("forget needs `match_text`".into()))?;
        let removed =
            forget(cwd, &self.config, args["folder"].as_str(), match_text).map_err(ToolError)?;
        Ok(ToolOutput {
            content: format!(
                "forgot {removed} entr{}",
                if removed == 1 { "y" } else { "ies" }
            ),
        })
    }
}
