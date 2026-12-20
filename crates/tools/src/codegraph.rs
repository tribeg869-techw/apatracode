//! `codegraph`: lightweight workspace symbol index built by scanning text files.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

const MAX_FILES: usize = 1000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024;
const MAX_SYMBOLS: usize = 300;
const MAX_REFERENCES: usize = 200;

pub struct CodeGraphTool;

fn scan_files(
    dir: &Path,
    root: &Path,
    out: &mut Vec<PathBuf>,
    rules: &crate::file_util::IgnoreRules,
) {
    if out.len() >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() >= MAX_FILES {
            return;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if crate::file_util::is_ignored_name(name) {
            continue;
        }
        let Ok(file_type) = path.symlink_metadata().map(|meta| meta.file_type()) else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !relative.is_empty() && rules.is_ignored(&relative, file_type.is_dir()) {
            continue;
        }
        if file_type.is_dir() {
            scan_files(&path, root, out, rules);
        } else if file_type.is_file() && !relative.is_empty() {
            out.push(path);
        }
    }
}

fn definition(line: &str) -> Option<(String, &'static str)> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with('#') {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let skip = [
        "pub",
        "pub(crate)",
        "async",
        "unsafe",
        "extern",
        "export",
        "default",
        "public",
        "private",
        "protected",
        "static",
        "final",
        "abstract",
        "override",
    ];
    let mut index = 0;
    while index < tokens.len() && skip.contains(&tokens[index]) {
        index += 1;
    }
    let keyword = *tokens.get(index)?;
    let kind = match keyword {
        "fn" | "function" | "def" => "function",
        "struct" => "struct",
        "enum" => "enum",
        "trait" => "trait",
        "interface" => "interface",
        "class" => "class",
        "const" | "static" => "const",
        _ => return None,
    };
    let rest = *tokens.get(index + 1)?;
    let name: String = rest
        .chars()
        .take_while(|ch| ch.is_alphanumeric() || matches!(ch, '_' | ':'))
        .collect::<String>()
        .trim_end_matches(':')
        .to_string();
    if name.is_empty() {
        return None;
    }
    Some((name, kind))
}

fn word_match(line: &str, symbol: &str) -> bool {
    let bytes = line.as_bytes();
    let needle = symbol.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let mut start = 0;
    while let Some(offset) = line[start..].find(symbol) {
        let position = start + offset;
        let before_ok = position == 0 || !is_word(bytes[position - 1]);
        let end = position + needle.len();
        let after_ok = end >= bytes.len() || !is_word(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        start = position + 1;
    }
    false
}

fn read_scanned(path: &Path, budget: &mut u64) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES || metadata.len() > *budget {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    *budget = budget.saturating_sub(bytes.len() as u64);
    String::from_utf8(bytes).ok()
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[async_trait::async_trait]
impl Tool for CodeGraphTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "codegraph",
            description: "Lightweight workspace code graph: list function/struct/class/enum/trait definitions (symbols, optional query), find references to a symbol, or outline one file. Args: action (symbols|references|outline), query?, symbol?, path?.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["symbols", "references", "outline"]},
                    "query": {"type": "string"},
                    "symbol": {"type": "string"},
                    "path": {"type": "string"}
                },
                "required": ["action"]
            }),
            risk: Risk::Read,
        }
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let action = args["action"]
            .as_str()
            .ok_or_else(|| ToolError("codegraph needs `action`".into()))?;
        match action {
            "outline" => {
                let path_text = args["path"]
                    .as_str()
                    .filter(|path| !path.trim().is_empty())
                    .ok_or_else(|| ToolError("outline needs `path`".into()))?;
                let path = crate::file_util::resolve_in_workspace(cwd, path_text)?;
                let content = crate::file_util::read_utf8(&path, path_text)
                    .map_err(|error| ToolError(error.to_string()))?;
                let lines: Vec<String> = content
                    .lines()
                    .enumerate()
                    .filter_map(|(index, line)| {
                        definition(line).map(|(name, kind)| {
                            format!("{}:{} {kind} {name}", path_text, index + 1)
                        })
                    })
                    .collect();
                let text = if lines.is_empty() {
                    format!("No symbols found in {path_text}.")
                } else {
                    lines.join("\n")
                };
                Ok(ToolOutput { content: text })
            }
            "symbols" | "references" => {
                let query = args["symbol"]
                    .as_str()
                    .or_else(|| args["query"].as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if action == "references" && query.is_empty() {
                    return Err(ToolError("references needs `symbol`".into()));
                }
                let mut files = Vec::new();
                let rules = crate::file_util::IgnoreRules::load(cwd);
                scan_files(cwd, cwd, &mut files, &rules);
                let mut budget = MAX_TOTAL_BYTES;
                let mut results: Vec<String> = Vec::new();
                'files: for path in files {
                    let Some(content) = read_scanned(&path, &mut budget) else {
                        continue;
                    };
                    let relative = relative(cwd, &path);
                    if action == "symbols" {
                        for (index, line) in content.lines().enumerate() {
                            let Some((name, kind)) = definition(line) else {
                                continue;
                            };
                            if !query.is_empty()
                                && !name.to_lowercase().contains(&query.to_lowercase())
                            {
                                continue;
                            }
                            results.push(format!("{relative}:{} {kind} {name}", index + 1));
                            if results.len() >= MAX_SYMBOLS {
                                break 'files;
                            }
                        }
                    } else {
                        for (index, line) in content.lines().enumerate() {
                            if !word_match(line, &query) {
                                continue;
                            }
                            let preview: String = line.trim().chars().take(120).collect();
                            results.push(format!("{relative}:{} {preview}", index + 1));
                            if results.len() >= MAX_REFERENCES {
                                break 'files;
                            }
                        }
                    }
                }
                let text = if results.is_empty() {
                    if action == "symbols" {
                        "No symbols found.".to_string()
                    } else {
                        "No references found.".to_string()
                    }
                } else {
                    results.join("\n")
                };
                Ok(ToolOutput { content: text })
            }
            _ => Err(ToolError(
                "`action` must be symbols, references or outline".into(),
            )),
        }
    }
}
