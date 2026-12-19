//! Chat and settings backup archives with optional password encryption.

use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const BACKUP_VERSION: u32 = 1;
const ENCRYPTED_FORMAT: &str = "apatra-backup-encrypted-v1";
const PBKDF2_ITERATIONS: u32 = 100_000;
const SETTINGS_FILES: [&str; 3] = ["config.jsonc", "credentials.json", "mcp-trust.json"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFile {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatBackup {
    pub version: u32,
    #[serde(default)]
    pub sessions: Vec<BackupFile>,
    #[serde(default)]
    pub memories: Vec<BackupFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreMode {
    Skip,
    KeepBoth,
}

impl RestoreMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "skip" => Some(Self::Skip),
            "keep_both" | "keepBoth" | "keep-both" => Some(Self::KeepBoth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
    pub added: u32,
    pub renamed: u32,
    pub skipped: u32,
    pub files: Vec<String>,
}

impl RestoreReport {
    pub fn to_json(&self) -> Value {
        json!({
            "added": self.added,
            "renamed": self.renamed,
            "skipped": self.skipped,
            "files": self.files,
        })
    }
}

fn safe_session_name(name: &str) -> bool {
    !name.is_empty()
        && name.ends_with(".jsonl")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
}

fn safe_memory_name(name: &str) -> bool {
    if name == "memory.md" {
        return true;
    }
    let Some(rest) = name.strip_prefix("memory/") else {
        return false;
    };
    !rest.is_empty()
        && rest.ends_with(".md")
        && !rest.contains('/')
        && !rest.contains('\\')
        && !rest.contains("..")
}

/// Collects session files and workspace memory files into a chat backup.
pub fn export_chat(store_dir: &Path, cwd: Option<&Path>) -> Result<ChatBackup, String> {
    let mut sessions = Vec::new();
    if let Ok(entries) = fs::read_dir(store_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let content = fs::read_to_string(&path)
                .map_err(|error| format!("cannot read `{name}`: {error}"))?;
            sessions.push(BackupFile {
                name: name.to_string(),
                content,
            });
        }
    }
    sessions.sort_by(|a, b| a.name.cmp(&b.name));

    let mut memories = Vec::new();
    if let Some(cwd) = cwd {
        let base = cwd.join(".apatracode");
        if let Ok(content) = fs::read_to_string(base.join("memory.md")) {
            memories.push(BackupFile {
                name: "memory.md".to_string(),
                content,
            });
        }
        let dir = base.join("memory");
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    name.ends_with(".md").then_some(name)
                })
                .collect();
            names.sort();
            for name in names {
                if let Ok(content) = fs::read_to_string(dir.join(&name)) {
                    memories.push(BackupFile {
                        name: format!("memory/{name}"),
                        content,
                    });
                }
            }
        }
    }

    Ok(ChatBackup {
        version: BACKUP_VERSION,
        sessions,
        memories,
    })
}

pub fn encode_chat(backup: &ChatBackup) -> Result<String, String> {
    serde_json::to_string_pretty(backup).map_err(|error| error.to_string())
}

pub fn decode_chat(text: &str) -> Result<ChatBackup, String> {
    let backup: ChatBackup =
        serde_json::from_str(text).map_err(|_| "not a valid chat backup archive".to_string())?;
    if backup.version != BACKUP_VERSION {
        return Err(format!(
            "unsupported backup version {} (expected {BACKUP_VERSION})",
            backup.version
        ));
    }
    for file in &backup.sessions {
        if !safe_session_name(&file.name) {
            return Err(format!("unsafe session file name `{}`", file.name));
        }
    }
    for file in &backup.memories {
        if !safe_memory_name(&file.name) {
            return Err(format!("unsafe memory file name `{}`", file.name));
        }
    }
    Ok(backup)
}

fn unique_restore_path(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let stem = target
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("file");
    let ext = target.extension().and_then(|ext| ext.to_str());
    for attempt in 1..1000 {
        let suffix = if attempt == 1 {
            "-restored".to_string()
        } else {
            format!("-restored-{attempt}")
        };
        let name = match ext {
            Some(ext) => format!("{stem}{suffix}.{ext}"),
            None => format!("{stem}{suffix}"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem}-restored"))
}

fn write_restored(
    target: &Path,
    content: &str,
    mode: RestoreMode,
    label: &str,
    report: &mut RestoreReport,
) -> Result<(), String> {
    if target.exists() {
        match mode {
            RestoreMode::Skip => {
                report.skipped += 1;
                report.files.push(format!("{label} (skipped)"));
                return Ok(());
            }
            RestoreMode::KeepBoth => {
                let path = unique_restore_path(target);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                fs::write(&path, content).map_err(|error| error.to_string())?;
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(label);
                report.renamed += 1;
                report.files.push(name.to_string());
                return Ok(());
            }
        }
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(target, content).map_err(|error| error.to_string())?;
    report.added += 1;
    report.files.push(label.to_string());
    Ok(())
}

/// Restores chat sessions and memories; existing files are skipped or kept beside the new copy.
pub fn restore_chat(
    backup: &ChatBackup,
    store_dir: &Path,
    cwd: Option<&Path>,
    mode: RestoreMode,
) -> Result<RestoreReport, String> {
    if backup.version != BACKUP_VERSION {
        return Err(format!(
            "unsupported backup version {} (expected {BACKUP_VERSION})",
            backup.version
        ));
    }
    let mut report = RestoreReport::default();
    for file in &backup.sessions {
        if !safe_session_name(&file.name) {
            return Err(format!("unsafe session file name `{}`", file.name));
        }
        write_restored(
            &store_dir.join(&file.name),
            &file.content,
            mode,
            &file.name,
            &mut report,
        )?;
    }
    if let Some(cwd) = cwd {
        let base = cwd.join(".apatracode");
        for file in &backup.memories {
            if !safe_memory_name(&file.name) {
                return Err(format!("unsafe memory file name `{}`", file.name));
            }
            write_restored(
                &base.join(&file.name),
                &file.content,
                mode,
                &file.name,
                &mut report,
            )?;
        }
    }
    Ok(report)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
    }
    Some(out)
}

fn derive_key(password: &str, salt: &[u8]) -> Result<[u8; 32], String> {
    let mut key = [0u8; 32];
    let iterations = NonZeroU32::new(PBKDF2_ITERATIONS).expect("iterations are non-zero");
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        password.as_bytes(),
        &mut key,
    );
    Ok(key)
}

fn validate_password(password: &str) -> Result<(), String> {
    if password.chars().count() < 6 {
        return Err("password must be at least 6 characters".to_string());
    }
    Ok(())
}

/// Encrypts `plain` with AES-256-GCM using a password-derived key.
pub fn encrypt_backup(plain: &str, password: &str) -> Result<String, String> {
    validate_password(password)?;
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt)
        .map_err(|_| "could not generate a random salt".to_string())?;
    let mut nonce_bytes = [0u8; 12];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| "could not generate a random nonce".to_string())?;
    let key_bytes = derive_key(password, &salt)?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
        .map_err(|_| "invalid encryption key".to_string())?;
    let key = LessSafeKey::new(unbound);
    let nonce =
        Nonce::try_assume_unique_for_key(&nonce_bytes).map_err(|_| "invalid nonce".to_string())?;
    let mut in_out = plain.as_bytes().to_vec();
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
        .map_err(|_| "encryption failed".to_string())?;
    Ok(json!({
        "format": ENCRYPTED_FORMAT,
        "salt": hex_encode(&salt),
        "nonce": hex_encode(&nonce_bytes),
        "ciphertext": hex_encode(&in_out),
    })
    .to_string())
}

/// Decrypts an archive produced by [`encrypt_backup`].
pub fn decrypt_backup(text: &str, password: &str) -> Result<String, String> {
    validate_password(password)?;
    let envelope: Value =
        serde_json::from_str(text).map_err(|_| "not a valid encrypted backup".to_string())?;
    if envelope["format"].as_str() != Some(ENCRYPTED_FORMAT) {
        return Err("unsupported encrypted backup format".to_string());
    }
    let salt = envelope["salt"]
        .as_str()
        .and_then(hex_decode)
        .ok_or_else(|| "encrypted backup has no valid salt".to_string())?;
    let nonce_bytes = envelope["nonce"]
        .as_str()
        .and_then(hex_decode)
        .ok_or_else(|| "encrypted backup has no valid nonce".to_string())?;
    let mut ciphertext = envelope["ciphertext"]
        .as_str()
        .and_then(hex_decode)
        .ok_or_else(|| "encrypted backup has no valid ciphertext".to_string())?;
    if nonce_bytes.len() != 12 {
        return Err("encrypted backup has an invalid nonce".to_string());
    }
    let key_bytes = derive_key(password, &salt)?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
        .map_err(|_| "invalid encryption key".to_string())?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::try_assume_unique_for_key(&nonce_bytes)
        .map_err(|_| "wrong password or corrupted backup".to_string())?;
    let plain = key
        .open_in_place(nonce, Aad::empty(), &mut ciphertext)
        .map_err(|_| "wrong password or corrupted backup".to_string())?;
    String::from_utf8(plain.to_vec()).map_err(|_| "decrypted backup is not UTF-8 text".to_string())
}

/// Builds an encrypted settings archive; credentials and MCP trust are optional.
pub fn export_settings(
    data_dir: &Path,
    include_secrets: bool,
    password: &str,
) -> Result<String, String> {
    validate_password(password)?;
    let mut files = Vec::new();
    for name in SETTINGS_FILES {
        if name != "config.jsonc" && !include_secrets {
            continue;
        }
        if let Ok(content) = fs::read_to_string(data_dir.join(name)) {
            files.push(BackupFile {
                name: name.to_string(),
                content,
            });
        }
    }
    let payload = json!({ "version": BACKUP_VERSION, "files": files }).to_string();
    encrypt_backup(&payload, password)
}

fn decode_settings(archive: &str, password: &str) -> Result<Vec<BackupFile>, String> {
    let plain = decrypt_backup(archive, password)?;
    let value: Value =
        serde_json::from_str(&plain).map_err(|_| "corrupted settings backup".to_string())?;
    if value["version"].as_u64() != Some(BACKUP_VERSION as u64) {
        return Err("unsupported settings backup version".to_string());
    }
    let files: Vec<BackupFile> = serde_json::from_value(value["files"].clone())
        .map_err(|_| "corrupted settings backup".to_string())?;
    for file in &files {
        if !SETTINGS_FILES.contains(&file.name.as_str()) {
            return Err(format!(
                "unexpected file `{}` in settings backup",
                file.name
            ));
        }
    }
    Ok(files)
}

/// Lists the files inside an encrypted settings archive without restoring anything.
pub fn preview_settings(archive: &str, password: &str) -> Result<Vec<String>, String> {
    Ok(decode_settings(archive, password)?
        .into_iter()
        .map(|file| file.name)
        .collect())
}

/// Decrypts a settings archive and writes its files with the chosen conflict mode.
pub fn restore_settings(
    archive: &str,
    data_dir: &Path,
    password: &str,
    mode: RestoreMode,
) -> Result<RestoreReport, String> {
    let files = decode_settings(archive, password)?;
    let mut report = RestoreReport::default();
    for file in &files {
        write_restored(
            &data_dir.join(&file.name),
            &file.content,
            mode,
            &file.name,
            &mut report,
        )?;
        #[cfg(unix)]
        if file.name == "credentials.json" {
            use std::os::unix::fs::PermissionsExt;
            let path = data_dir.join(&file.name);
            let wrote_original = report.files.iter().any(|entry| entry == &file.name);
            if wrote_original && path.exists() {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            }
        }
    }
    Ok(report)
}

/// True when the encrypted backup looks like settings (config.jsonc inside), for previews.
pub fn settings_file_names(files: &[BackupFile]) -> Vec<String> {
    files.iter().map(|file| file.name.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_file_names_preserve_order() {
        let files = vec![
            BackupFile {
                name: "config.jsonc".into(),
                content: "{}".into(),
            },
            BackupFile {
                name: "credentials.json".into(),
                content: "{}".into(),
            },
        ];
        assert_eq!(
            settings_file_names(&files),
            vec!["config.jsonc".to_string(), "credentials.json".to_string()]
        );
    }
}
