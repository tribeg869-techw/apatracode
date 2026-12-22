//! File history: before/after copies recorded on writes and restorable by id.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::file_util::{MAX_HISTORY_FILE_BYTES, atomic_write, resolve_in_workspace, sha256_hex};
use crate::{Risk, Tool, ToolError, ToolOutput, ToolSpec};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub path: String,
    pub timestamp_ms: u64,
    pub before_sha256: Option<String>,
    pub after_sha256: Option<String>,
    pub before_blob: Option<String>,
    pub after_blob: Option<String>,
}

pub fn history_root(data_dir: &Path) -> PathBuf {
    data_dir.join("file-history")
}

fn index_path(root: &Path) -> PathBuf {
    root.join("index.jsonl")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn sanitize_id(path: &str) -> String {
    let mut out = String::new();
    for ch in path.chars().take(24) {
        out.push(if ch.is_ascii_alphanumeric() { ch } else { '-' });
    }
    if out.is_empty() {
        out.push_str("file");
    }
    out
}

fn compress_blob(data: &[u8]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    if encoder.write_all(data).is_err() {
        return data.to_vec();
    }
    encoder.finish().unwrap_or_else(|_| data.to_vec())
}

/// Decompresses a recorded blob, also accepting legacy uncompressed copies.
pub fn decompress_blob(bytes: &[u8]) -> Vec<u8> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        use flate2::read::GzDecoder;
        use std::io::Read;
        let mut out = Vec::new();
        if GzDecoder::new(bytes).read_to_end(&mut out).is_ok() {
            return out;
        }
    }
    bytes.to_vec()
}

pub fn record(
    root: &Path,
    path: &str,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> Result<HistoryEntry, String> {
    if before.is_some_and(|data| data.len() as u64 > MAX_HISTORY_FILE_BYTES)
        || after.is_some_and(|data| data.len() as u64 > MAX_HISTORY_FILE_BYTES)
    {
        return Err("file exceeds the 32 MB history limit".into());
    }
    fs::create_dir_all(root).map_err(|error| error.to_string())?;
    let timestamp_ms = now_ms();
    let id = format!("{timestamp_ms}-{}", sanitize_id(path));
    let write_blob = |suffix: &str, data: Option<&[u8]>| -> Result<Option<String>, String> {
        let Some(data) = data else {
            return Ok(None);
        };
        let name = format!("{id}.{suffix}");
        fs::write(root.join(&name), compress_blob(data)).map_err(|error| error.to_string())?;
        Ok(Some(name))
    };
    let before_blob = write_blob("before", before)?;
    let after_blob = write_blob("after", after)?;
    let entry = HistoryEntry {
        id,
        path: path.to_string(),
        timestamp_ms,
        before_sha256: before.map(sha256_hex),
        after_sha256: after.map(sha256_hex),
        before_blob,
        after_blob,
    };
    let line = serde_json::to_string(&entry).map_err(|error| error.to_string())?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(index_path(root))
        .map_err(|error| error.to_string())?;
    writeln!(file, "{line}").map_err(|error| error.to_string())?;
    Ok(entry)
}

pub fn list(root: &Path, path_filter: Option<&str>) -> Vec<HistoryEntry> {
    let Ok(text) = fs::read_to_string(index_path(root)) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<HistoryEntry>(line).ok())
        .filter(|entry| path_filter.is_none_or(|pattern| entry.path == pattern))
        .collect()
}

/// Restores a recorded version (`before` by default) into `cwd`.
pub fn restore(
    root: &Path,
    cwd: &Path,
    id: &str,
    version: &str,
    expected_sha256: Option<&str>,
    overwrite: bool,
) -> Result<String, ToolError> {
    let entry = list(root, None)
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| ToolError(format!("unknown history id `{id}`")))?;
    let blob = match version {
        "after" => &entry.after_blob,
        "before" => &entry.before_blob,
        other => {
            return Err(ToolError(format!(
                "version must be `before` or `after`, got `{other}`"
            )));
        }
    };
    let Some(blob) = blob else {
        return Err(ToolError("that version was not recorded".into()));
    };
    let bytes = fs::read(root.join(blob))
        .map_err(|error| ToolError(format!("cannot read history copy: {error}")))?;
    let bytes = decompress_blob(&bytes);
    let target = resolve_in_workspace(cwd, &entry.path)?;
    if target.exists() {
        if let Some(expected) = expected_sha256 {
            let current = fs::read(&target)
                .map_err(|error| ToolError(format!("cannot read `{}`: {error}", entry.path)))?;
            let current_hash = sha256_hex(&current);
            if current_hash != expected {
                return Err(ToolError(format!(
                    "stale restore: current `{}` sha256 is {current_hash}, expected {expected}",
                    entry.path
                )));
            }
        } else if !overwrite {
            return Err(ToolError(format!(
                "`{}` exists; pass expected_sha256 or overwrite=true",
                entry.path
            )));
        }
    }
    atomic_write(&target, &bytes)
        .map_err(|error| ToolError(format!("cannot restore `{}`: {error}", entry.path)))?;
    Ok(format!("restored {version} of {}", entry.path))
}

pub struct FileHistoryTool {
    pub root: PathBuf,
}

#[async_trait::async_trait]
impl Tool for FileHistoryTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "file_history",
            description: "List recorded file history entries, optionally filtered by path.",
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } }
            }),
            risk: Risk::Read,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("file history {}", args["path"].as_str().unwrap_or(""))
    }

    async fn execute(&self, args: Value, _cwd: &Path) -> Result<ToolOutput, ToolError> {
        let path = args["path"].as_str();
        let entries = list(&self.root, path);
        if entries.is_empty() {
            return Ok(ToolOutput {
                content: "No file history recorded.".into(),
            });
        }
        let lines: Vec<String> = entries
            .into_iter()
            .map(|entry| {
                format!(
                    "{}  {}  before={} after={}",
                    entry.id,
                    entry.path,
                    entry
                        .before_sha256
                        .as_deref()
                        .map(|hash| hash.chars().take(12).collect::<String>())
                        .unwrap_or_else(|| "none".into()),
                    entry
                        .after_sha256
                        .as_deref()
                        .map(|hash| hash.chars().take(12).collect::<String>())
                        .unwrap_or_else(|| "none".into())
                )
            })
            .collect();
        Ok(ToolOutput {
            content: lines.join("\n"),
        })
    }
}

pub struct FileRestoreTool {
    pub root: PathBuf,
}

#[async_trait::async_trait]
impl Tool for FileRestoreTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            id: "file_restore",
            description: "Restore a file from recorded history; checks SHA-256 before replacing an existing file.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "version": { "type": "string", "enum": ["before", "after"] },
                    "expected_sha256": { "type": "string" },
                    "overwrite": { "type": "boolean" }
                },
                "required": ["id"]
            }),
            risk: Risk::Write,
        }
    }

    fn summary(&self, args: &Value) -> String {
        format!("restore file history {}", args["id"].as_str().unwrap_or(""))
    }

    fn preview(&self, args: &Value, _cwd: &Path) -> Option<String> {
        let id = args["id"].as_str()?;
        let entry = list(&self.root, None)
            .into_iter()
            .find(|entry| entry.id == id)?;
        let version = args["version"].as_str().unwrap_or("before");
        let blob = if version == "after" {
            &entry.after_blob
        } else {
            &entry.before_blob
        };
        let content = fs::read(self.root.join(blob.as_ref()?)).ok()?;
        let bytes = decompress_blob(&content);
        let content = String::from_utf8(bytes).ok()?;
        Some(crate::diff::unified_diff(&entry.path, "", &content))
    }

    async fn execute(&self, args: Value, cwd: &Path) -> Result<ToolOutput, ToolError> {
        let id = args["id"]
            .as_str()
            .ok_or_else(|| ToolError("file_restore needs `id`".into()))?;
        let version = args["version"].as_str().unwrap_or("before");
        let expected = args["expected_sha256"].as_str();
        let overwrite = args["overwrite"].as_bool().unwrap_or(false);
        let message = restore(&self.root, cwd, id, version, expected, overwrite)?;
        Ok(ToolOutput { content: message })
    }
}
