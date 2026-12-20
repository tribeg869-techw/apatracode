//! Shared filesystem helpers: atomic writes, UTF-8 checks, symlink checks and SHA-256.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ToolError;

pub const MAX_HISTORY_FILE_BYTES: u64 = 32 * 1024 * 1024;

pub fn is_ignored_name(name: &str) -> bool {
    matches!(
        name,
        ".git" | "target" | "node_modules" | ".apatracode" | ".harness"
    )
}

/// Refuses symlinks (direct or on the final component).
pub fn ensure_not_symlink(path: &Path, label: &str) -> Result<(), ToolError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(ToolError(format!("refusing to follow symlink `{label}`")));
    }
    Ok(())
}

/// Resolves `path` under `cwd`, refuses a final symlink and verifies that the
/// deepest existing ancestor (following directory symlinks) stays inside the
/// canonical workspace. Use this in every mutating tool.
pub fn resolve_in_workspace(
    cwd: &Path,
    path: &str,
) -> Result<std::path::PathBuf, crate::ToolError> {
    let target = crate::resolve_in_cwd(cwd, path)?;
    ensure_not_symlink(&target, path)?;
    let cwd_canon = fs::canonicalize(cwd)
        .map_err(|error| crate::ToolError(format!("cannot resolve working directory: {error}")))?;
    let mut ancestor = target.parent().map(Path::to_path_buf);
    while let Some(dir) = ancestor {
        if dir.as_os_str().is_empty() {
            break;
        }
        match fs::canonicalize(&dir) {
            Ok(canon) => {
                if !canon.starts_with(&cwd_canon) {
                    return Err(crate::ToolError(format!(
                        "path `{path}` is outside the workspace"
                    )));
                }
                return Ok(target);
            }
            Err(_) => {
                ancestor = dir.parent().map(Path::to_path_buf);
            }
        }
    }
    Err(crate::ToolError(format!("cannot resolve `{path}`")))
}

/// Reads a file as UTF-8 text with a clear error for non-text files.
pub fn read_utf8(path: &Path, label: &str) -> Result<String, ToolError> {
    let bytes =
        fs::read(path).map_err(|error| ToolError(format!("cannot read `{label}`: {error}")))?;
    String::from_utf8(bytes)
        .map_err(|_| ToolError(format!("`{label}` is not UTF-8 text; refusing to edit it")))
}

/// Writes through a temporary file in the same directory, preserving permissions,
/// then renames into place. Removes the temporary file on failure.
pub fn atomic_write(path: &Path, content: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "path has no parent directory".to_string())?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp: PathBuf = parent.join(format!(".{name}.tmp-{}-{nanos}", std::process::id()));
    let permissions = fs::metadata(path).ok().map(|meta| meta.permissions());
    let result = (|| -> Result<(), String> {
        let mut file = File::create(&temp).map_err(|error| error.to_string())?;
        file.write_all(content).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        if let Some(permissions) = permissions {
            fs::set_permissions(&temp, permissions).map_err(|error| error.to_string())?;
        }
        fs::rename(&temp, path).map_err(|error| error.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = String::with_capacity(64);
    for value in h {
        out.push_str(&format!("{value:08x}"));
    }
    out
}

/// Environment variables removed from spawned hooks/LSP servers: anything that
/// looks like a credential carrier and Apatracode's own settings/env overrides.
pub fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("APATRACODE_") {
        return true;
    }
    [
        "KEY",
        "SECRET",
        "TOKEN",
        "PASS",
        "AUTH",
        "CREDENTIAL",
        "API",
    ]
    .iter()
    .any(|part| upper.contains(part))
}

/// Root `.gitignore` rules used by directory walkers (simple glob semantics, no nested files).
#[derive(Debug, Default, Clone)]
pub struct IgnoreRules {
    patterns: Vec<String>,
}

/// Matches a slash-separated gitignore pattern: `*` and `?` never cross a
/// `/`, while a `**` component matches zero or more directories.
fn glob_match_git(relative: &str, pattern: &str) -> bool {
    let text: Vec<&str> = relative.split('/').collect();
    let parts: Vec<&str> = pattern.split('/').collect();
    match_segments(&text, &parts)
}

fn match_segments(text: &[&str], parts: &[&str]) -> bool {
    match parts.first() {
        None => text.is_empty(),
        Some(&"**") => {
            if parts.len() == 1 {
                return true;
            }
            (0..=text.len()).any(|skip| match_segments(&text[skip..], &parts[1..]))
        }
        Some(part) => match text.split_first() {
            Some((first, rest)) => {
                apatracode_skills::glob_match(first, part)
                    && match_segments(rest, &parts[1..])
            }
            None => false,
        },
    }
}

impl IgnoreRules {
    pub fn load(root: &Path) -> Self {
        let Ok(text) = fs::read_to_string(root.join(".gitignore")) else {
            return Self::default();
        };
        let patterns = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_string)
            .collect();
        Self { patterns }
    }

    pub fn is_ignored(&self, relative: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        for raw in &self.patterns {
            let (negated, pattern) = match raw.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => match raw.strip_prefix("\\!") {
                    Some(literal) => (false, literal),
                    None => (
                        false,
                        raw.strip_prefix("\\#").unwrap_or(raw.as_str()),
                    ),
                },
            };
            let dir_only = pattern.ends_with('/');
            if dir_only && !is_dir {
                continue;
            }
            let pattern = pattern.trim_end_matches('/');
            if pattern.is_empty() {
                continue;
            }
            let matched = if let Some(rest) = pattern.strip_prefix('/') {
                glob_match_git(relative, rest)
            } else if pattern.contains('/') {
                glob_match_git(relative, pattern)
            } else {
                relative
                    .split('/')
                    .any(|segment| apatracode_skills::glob_match(segment, pattern))
            };
            if matched {
                ignored = !negated;
            }
        }
        ignored
    }
}
