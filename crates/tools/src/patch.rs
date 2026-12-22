//! `apply_patch`: applies unified diff hunks inside the workspace atomically.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::file_util::{atomic_write, read_utf8, resolve_in_workspace};
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

pub struct ApplyPatch;

/// Paths touched by a unified diff, validated by the same parser as `apply_patch`.
pub fn affected_paths(patch: &str) -> Result<Vec<String>, ToolError> {
    Ok(parse_diff(patch)?
        .into_iter()
        .map(|file| file.path)
        .collect())
}

#[derive(Debug)]
struct Hunk {
    old_start: usize,
    old_count: usize,
    lines: Vec<(char, String)>,
}

#[derive(Debug)]
struct FilePatch {
    path: String,
    hunks: Vec<Hunk>,
    delete: bool,
}

fn parse_diff(patch: &str) -> Result<Vec<FilePatch>, ToolError> {
    let lines: Vec<&str> = patch.lines().collect();
    let mut files = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        if !lines[index].starts_with("--- ") {
            index += 1;
            continue;
        }
        let old_name = lines[index][4..].trim().split('\t').next().unwrap_or("");
        index += 1;
        if index >= lines.len() || !lines[index].starts_with("+++ ") {
            return Err(ToolError("patch file header is missing `+++`".into()));
        }
        let new_name = lines[index][4..].trim().split('\t').next().unwrap_or("");
        index += 1;
        let delete = new_name == "/dev/null";
        let path = if delete {
            old_name.strip_prefix("a/").unwrap_or(old_name).to_string()
        } else {
            new_name.strip_prefix("b/").unwrap_or(new_name).to_string()
        };
        let mut hunks = Vec::new();
        while index < lines.len() && !lines[index].starts_with("--- ") {
            if !lines[index].starts_with("@@ ") {
                return Err(ToolError(format!(
                    "unexpected patch line: {}",
                    lines[index]
                )));
            }
            let header = lines[index].trim_end_matches("@@").trim();
            let mut parts = header.split_whitespace();
            parts.next();
            let old = parts
                .next()
                .ok_or_else(|| ToolError("bad hunk header".into()))?;
            let old = old.strip_prefix('-').unwrap_or(old);
            let (start, count) = match old.split_once(',') {
                Some((start, count)) => (
                    start
                        .parse::<usize>()
                        .map_err(|_| ToolError("bad hunk start".into()))?,
                    count
                        .parse::<usize>()
                        .map_err(|_| ToolError("bad hunk count".into()))?,
                ),
                None => (
                    old.parse::<usize>()
                        .map_err(|_| ToolError("bad hunk start".into()))?,
                    1,
                ),
            };
            index += 1;
            let mut content = Vec::new();
            while index < lines.len()
                && !lines[index].starts_with("@@ ")
                && !lines[index].starts_with("--- ")
            {
                let line = lines[index];
                if let Some(rest) = line.strip_prefix('\\') {
                    let _ = rest;
                    index += 1;
                    continue;
                }
                let Some(tag) = line.chars().next() else {
                    index += 1;
                    continue;
                };
                if !matches!(tag, ' ' | '-' | '+') {
                    return Err(ToolError(format!("bad hunk line: `{line}`")));
                }
                content.push((tag, line[1..].to_string()));
                index += 1;
            }
            hunks.push(Hunk {
                old_start: start,
                old_count: count,
                lines: content,
            });
        }
        files.push(FilePatch {
            path,
            hunks,
            delete,
        });
    }
    if files.is_empty() {
        return Err(ToolError("patch contains no file sections".into()));
    }
    Ok(files)
}

fn apply_hunks(original: &str, hunks: &[Hunk], path: &str) -> Result<String, ToolError> {
    let mut lines: Vec<String> = original.lines().map(str::to_string).collect();
    let mut delta: isize = 0;
    for hunk in hunks {
        let raw_start = if hunk.old_count == 0 {
            hunk.old_start
        } else {
            hunk.old_start.saturating_sub(1)
        };
        let Ok(raw_start) = isize::try_from(raw_start) else {
            return Err(ToolError(format!("`{path}`: hunk starts past end of file")));
        };
        let Some(base) = raw_start.checked_add(delta) else {
            return Err(ToolError(format!("`{path}`: hunk starts past end of file")));
        };
        if base < 0 || base as usize > lines.len() {
            return Err(ToolError(format!("`{path}`: hunk starts past end of file")));
        }
        let mut position = base as usize;
        let mut next: Vec<String> = lines[..position].to_vec();
        let mut removed = 0usize;
        let mut added = 0usize;
        for (tag, text) in &hunk.lines {
            match tag {
                ' ' => {
                    if lines.get(position).map(String::as_str) != Some(text.as_str()) {
                        return Err(ToolError(format!(
                            "`{path}`: context mismatch at line {}",
                            position + 1
                        )));
                    }
                    next.push(text.clone());
                    position += 1;
                }
                '-' => {
                    if lines.get(position).map(String::as_str) != Some(text.as_str()) {
                        return Err(ToolError(format!(
                            "`{path}`: removal mismatch at line {}",
                            position + 1
                        )));
                    }
                    position += 1;
                    removed += 1;
                }
                '+' => {
                    next.push(text.clone());
                    added += 1;
                }
                _ => {}
            }
        }
        next.extend(lines[position..].iter().cloned());
        lines = next;
        delta += added as isize - removed as isize;
    }
    let mut out = lines.join("\n");
    if (original.ends_with('\n') || original.is_empty()) && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

#[async_trait::async_trait]
impl Tool for ApplyPatch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "apply_patch",
            description: "Apply a unified diff to workspace files. All hunks are validated before any file is written.",
            parameters: json!({
                "type": "object",
                "properties": { "patch": { "type": "string" } },
                "required": ["patch"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, _args: &Value) -> String {
        "apply patch".into()
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let patch = args["patch"]
            .as_str()
            .ok_or_else(|| ToolError("apply_patch needs a string `patch`".into()))?;
        let files = parse_diff(patch)?;
        let mut prepared = Vec::new();
        for file in files {
            let target = resolve_in_workspace(cwd, &file.path)?;
            let original = if target.exists() {
                read_utf8(&target, &file.path)?
            } else {
                String::new()
            };
            let updated = if file.delete {
                String::new()
            } else {
                apply_hunks(&original, &file.hunks, &file.path)?
            };
            prepared.push((file.path, file.delete, target, original, updated));
        }
        // All hunks are valid: write now, rolling back earlier files on failure.
        let mut written: Vec<(std::path::PathBuf, String, bool)> = Vec::new();
        for (path, delete, target, original, updated) in prepared {
            let existed = target.exists();
            let result = if delete {
                fs::remove_file(&target).map_err(|error| error.to_string())
            } else {
                atomic_write(&target, updated.as_bytes())
            };
            if let Err(error) = result {
                for (rollback_path, rollback_content, rollback_existed) in written.into_iter().rev()
                {
                    if rollback_existed {
                        let _ = atomic_write(&rollback_path, rollback_content.as_bytes());
                    } else {
                        let _ = fs::remove_file(&rollback_path);
                    }
                }
                return Err(ToolError(format!("cannot write `{path}`: {error}")));
            }
            written.push((target, original, existed));
        }
        Ok(ToolOutput {
            content: format!("applied patch to {}", written.len()),
        })
    }
}
