//! Reference catalog and the `reference_read` tool.

use std::path::{Path, PathBuf};

use apatracode_config::ReferenceConfig;
use serde_json::{Value, json};

use crate::file_util::{ensure_not_symlink, is_ignored_name, read_utf8};
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec, resolve_in_cwd};

const MAX_ENTRIES: usize = 200;
const MAX_SCAN: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceEntry {
    pub index: usize,
    pub path: String,
    pub description: String,
}

fn scan_files(root: &Path, dir: &Path, out: &mut Vec<String>, scanned: &mut usize) {
    if out.len() >= MAX_SCAN {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if *scanned >= MAX_SCAN {
            return;
        }
        *scanned += 1;
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if is_ignored_name(name) {
            continue;
        }
        if std::fs::symlink_metadata(&path)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            continue;
        }
        if path.is_dir() {
            scan_files(root, &path, out, scanned);
        } else if let Ok(relative) = path.strip_prefix(root)
            && let Some(relative) = relative.to_str()
        {
            out.push(relative.replace('\\', "/"));
        }
    }
}

fn glob_chars(path: &str) -> bool {
    path.contains('*') || path.contains('?')
}

/// Builds the numbered catalog from configured files, globs and directories.
pub fn catalog(cwd: &Path, references: &[ReferenceConfig]) -> Vec<ReferenceEntry> {
    let root = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut all_files: Option<Vec<String>> = None;
    let mut entries: Vec<ReferenceEntry> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for reference in references {
        let pattern = reference.path.trim();
        if pattern.is_empty() || pattern.split('/').any(|p| p == "..") {
            continue;
        }
        let description = reference.description.trim().to_string();
        let mut matched = Vec::new();
        if Path::new(pattern).is_absolute() {
            if glob_chars(pattern) {
                let path = Path::new(pattern);
                let dir = path.parent().unwrap_or(Path::new("/"));
                if let Ok(entries) = std::fs::read_dir(dir) {
                    let mut files: Vec<String> = entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|entry| entry.is_file() && !entry.is_symlink())
                        .filter_map(|entry| entry.to_str().map(str::to_string))
                        .filter(|entry| apatracode_skills::glob_match(entry, pattern))
                        .collect();
                    files.sort();
                    matched.extend(files);
                }
            } else {
                let path = Path::new(pattern);
                if path.is_file() && !path.is_symlink() {
                    matched.push(pattern.to_string());
                } else if path.is_dir() {
                    let mut files = Vec::new();
                    let mut scanned = 0;
                    scan_files(path, path, &mut files, &mut scanned);
                    for file in files {
                        matched.push(path.join(file).to_string_lossy().to_string());
                    }
                }
            }
        } else if glob_chars(pattern) {
            if all_files.is_none() {
                let mut files = Vec::new();
                let mut scanned = 0;
                scan_files(&root, &root, &mut files, &mut scanned);
                all_files = Some(files);
            }
            if let Some(files) = &all_files {
                for file in files {
                    if apatracode_skills::glob_match(file, pattern) {
                        matched.push(file.clone());
                    }
                }
            }
        } else {
            let mut target = root.join(pattern);
            if target.is_dir() {
                let mut files = Vec::new();
                let mut scanned = 0;
                scan_files(&target, &target, &mut files, &mut scanned);
                let prefix = pattern.trim_end_matches('/');
                for file in files {
                    matched.push(format!("{prefix}/{file}"));
                }
            } else if target.is_file() {
                let Ok(canonical) = std::fs::canonicalize(&target) else {
                    continue;
                };
                if !canonical.starts_with(&root) {
                    continue;
                }
                target = canonical;
                if let Ok(relative) = target.strip_prefix(&root)
                    && let Some(relative) = relative.to_str()
                {
                    matched.push(relative.replace('\\', "/"));
                }
            }
        }
        matched.sort();
        for path in matched {
            if entries.len() >= MAX_ENTRIES {
                break;
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            entries.push(ReferenceEntry {
                index: entries.len() + 1,
                path,
                description: description.clone(),
            });
        }
    }
    entries
}

pub fn catalog_lines(entries: &[ReferenceEntry]) -> String {
    entries
        .iter()
        .map(|entry| {
            if entry.description.is_empty() {
                format!("{}. {}", entry.index, entry.path)
            } else {
                format!("{}. {} — {}", entry.index, entry.path, entry.description)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct ReferenceReadTool {
    pub references: Vec<ReferenceConfig>,
}

#[async_trait::async_trait]
impl Tool for ReferenceReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "reference_read",
            description: "List configured references or read one by 1-based index or path, with paging.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "index": {"type": "integer", "minimum": 1},
                    "path": {"type": "string"},
                    "offset": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50000}
                }
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        match (args["index"].as_u64(), args["path"].as_str()) {
            (Some(index), _) => format!("read reference #{index}"),
            (_, Some(path)) => format!("read reference {path}"),
            _ => "list references".into(),
        }
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let entries = catalog(cwd, &self.references);
        if entries.is_empty() {
            return Ok(ToolOutput {
                content: "No references configured or matched.".into(),
            });
        }
        let selected = if let Some(index) = args["index"].as_u64() {
            entries
                .iter()
                .find(|entry| entry.index as u64 == index)
                .cloned()
                .ok_or_else(|| ToolError(format!("unknown reference index {index}")))?
        } else if let Some(path) = args["path"].as_str() {
            entries
                .iter()
                .find(|entry| entry.path == path)
                .cloned()
                .ok_or_else(|| ToolError(format!("`{path}` is not in the reference catalog")))?
        } else {
            return Ok(ToolOutput {
                content: catalog_lines(&entries),
            });
        };
        let content = if Path::new(&selected.path).is_absolute() {
            let target = Path::new(&selected.path);
            ensure_not_symlink(target, &selected.path)?;
            let canonical = std::fs::canonicalize(target).map_err(|error| {
                ToolError(format!(
                    "cannot read reference `{}`: {error}",
                    selected.path
                ))
            })?;
            read_utf8(&canonical, &selected.path)?
        } else {
            let target = resolve_in_cwd(cwd, &selected.path)?;
            ensure_not_symlink(&target, &selected.path)?;
            let canonical = std::fs::canonicalize(&target).map_err(|error| {
                ToolError(format!(
                    "cannot read reference `{}`: {error}",
                    selected.path
                ))
            })?;
            let root = std::fs::canonicalize(cwd).map_err(|error| ToolError(error.to_string()))?;
            if !canonical.starts_with(&root) {
                return Err(ToolError("reference path escapes the workspace".into()));
            }
            read_utf8(&canonical, &selected.path)?
        };
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = args["limit"]
            .as_u64()
            .map_or(20_000, |n| n.clamp(1, 50_000)) as usize;
        let total = content.chars().count();
        let body: String = content.chars().skip(offset).take(limit).collect();
        let mut out = format!("Reference {}: {}\n\n", selected.index, selected.path);
        out.push_str(&body);
        if offset + limit < total {
            out.push_str(&format!(
                "\n… truncated (showing chars {}-{} of {total}; next_offset={})",
                offset + 1,
                offset + limit,
                offset + limit
            ));
        }
        Ok(ToolOutput { content: out })
    }
}
