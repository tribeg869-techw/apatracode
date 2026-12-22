//! Content-addressed blob store for session attachments (SHA-256, 0600, bounded).

use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_BLOB_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_BLOBS: usize = 256;

#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("blobs"),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn valid_hash(hash: &str) -> bool {
        hash.len() == 64 && hash.chars().all(|ch| ch.is_ascii_hexdigit())
    }

    /// Stores `bytes` once by SHA-256 and returns the content hash.
    pub fn put(&self, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > MAX_BLOB_BYTES {
            return Err(format!(
                "attachment exceeds the 10 MB limit ({} bytes)",
                bytes.len()
            ));
        }
        let hash = apatracode_tools::file_util::sha256_hex(bytes);
        let path = self.root.join(&hash);
        if path.is_file() {
            return Ok(hash);
        }
        fs::create_dir_all(&self.root).map_err(|error| error.to_string())?;
        let count = fs::read_dir(&self.root)
            .map(|entries| entries.count())
            .unwrap_or(0);
        if count >= MAX_BLOBS {
            return Err(format!("blob store is full (limit {MAX_BLOBS} blobs)"));
        }
        let temp = self
            .root
            .join(format!(".{hash}.tmp-{}", std::process::id()));
        fs::write(&temp, bytes).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&temp, fs::Permissions::from_mode(0o600));
        }
        if let Err(error) = fs::rename(&temp, &path) {
            let _ = fs::remove_file(&temp);
            return Err(error.to_string());
        }
        Ok(hash)
    }

    pub fn get(&self, hash: &str) -> Result<Vec<u8>, String> {
        if !Self::valid_hash(hash) {
            return Err("invalid blob hash".into());
        }
        fs::read(self.root.join(hash)).map_err(|error| format!("blob `{hash}` not found: {error}"))
    }

    pub fn exists(&self, hash: &str) -> bool {
        Self::valid_hash(hash) && self.root.join(hash).is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "apatracode-blob-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn identical_attachments_are_stored_once() {
        let dir = temp_dir("dedupe");
        let store = BlobStore::new(&dir);
        let first = store.put(b"hello attachment").unwrap();
        let second = store.put(b"hello attachment").unwrap();
        assert_eq!(first, second);
        assert_eq!(store.get(&first).unwrap(), b"hello attachment");
        assert_eq!(fs::read_dir(store.root()).unwrap().count(), 1);
    }

    #[test]
    fn oversized_and_invalid_blobs_are_refused() {
        let dir = temp_dir("limit");
        let store = BlobStore::new(&dir);
        let huge = vec![b'x'; MAX_BLOB_BYTES + 1];
        assert!(store.put(&huge).unwrap_err().contains("limit"));
        assert!(store.get("../escape").is_err());
        assert!(store.get("not-a-hash").is_err());
        assert!(!store.exists("not-a-hash"));
    }
}
