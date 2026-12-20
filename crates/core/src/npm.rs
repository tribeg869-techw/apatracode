//! Minimal npm registry client used by `plugins/npm_install` for remote packages.

use base64::Engine;
use ring::digest;
use serde_json::Value;

const DEFAULT_REGISTRY: &str = "https://registry.npmjs.org";
const MAX_TARBALL_BYTES: usize = 20 * 1024 * 1024;

/// Splits `name`, `name@version` or `@scope/name@version` into name and optional version.
pub fn parse_spec(spec: &str) -> Result<(String, Option<String>), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("npm package name is required".to_string());
    }
    if trimmed.contains('\\') || trimmed.contains("://") {
        return Err(format!("`{spec}` is not an npm package name"));
    }
    let (name, version) = if let Some(rest) = trimmed.strip_prefix('@') {
        let Some((scope, after)) = rest.split_once('/') else {
            return Err(format!("`{spec}` must be `@scope/name[@version]`"));
        };
        match after.split_once('@') {
            Some((name, version)) => (format!("@{scope}/{name}"), Some(version.to_string())),
            None => (format!("@{scope}/{after}"), None),
        }
    } else {
        match trimmed.split_once('@') {
            Some((name, version)) => (name.to_string(), Some(version.to_string())),
            None => (trimmed.to_string(), None),
        }
    };
    let bare = name.trim_start_matches('@');
    let parts: Vec<&str> = bare.split('/').collect();
    let scoped = name.starts_with('@');
    if name.is_empty()
        || (!scoped && parts.len() != 1)
        || (scoped && parts.len() != 2)
        || parts.iter().any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || part.starts_with('_')
                || !part.chars().all(|ch| {
                    ch.is_ascii_lowercase()
                        || ch.is_ascii_digit()
                        || matches!(ch, '-' | '_' | '.' | '~')
                })
        })
    {
        return Err(format!("`{spec}` is not a valid npm package name"));
    }
    if version.as_deref().is_some_and(str::is_empty) {
        return Err(format!("`{spec}` has an empty version"));
    }
    Ok((name, version))
}

fn registry_url(registry: Option<&str>) -> Result<String, String> {
    let base = registry
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("APATRACODE_NPM_REGISTRY")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| DEFAULT_REGISTRY.to_string());
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err("npm registry must start with http:// or https://".to_string());
    }
    Ok(base.trim_end_matches('/').to_string())
}

fn verify_integrity(
    bytes: &[u8],
    integrity: Option<&str>,
    shasum: Option<&str>,
) -> Result<(), String> {
    if let Some(integrity) = integrity.map(str::trim).filter(|value| !value.is_empty()) {
        let mut checked = false;
        for entry in integrity.split_whitespace() {
            let Some((algorithm, encoded)) = entry.split_once('-') else {
                continue;
            };
            let Some(expected) = base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .ok()
            else {
                continue;
            };
            let digest_algorithm: &'static digest::Algorithm = match algorithm {
                "sha512" => &digest::SHA512,
                "sha256" => &digest::SHA256,
                "sha1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
                _ => continue,
            };
            checked = true;
            let actual = digest::digest(digest_algorithm, bytes);
            if actual.as_ref() == expected.as_slice() {
                return Ok(());
            }
        }
        if checked {
            return Err("npm tarball integrity check failed".to_string());
        }
    }
    if let Some(shasum) = shasum.map(str::trim).filter(|value| !value.is_empty()) {
        let actual = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, bytes);
        let hex: String = actual
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if hex.eq_ignore_ascii_case(shasum) {
            return Ok(());
        }
        return Err("npm tarball shasum check failed".to_string());
    }
    if integrity.is_some_and(|value| !value.trim().is_empty()) {
        return Err("npm package integrity uses an unsupported algorithm".to_string());
    }
    Err("npm package metadata has no integrity hash".to_string())
}

/// Fetches the metadata and tarball for `spec` from the npm registry and verifies its hash.
pub async fn fetch_npm_tarball(
    client: &reqwest::Client,
    registry: Option<&str>,
    spec: &str,
) -> Result<(String, String, Vec<u8>), String> {
    let (name, version) = parse_spec(spec)?;
    let registry = registry_url(registry)?;
    let encoded = name.replace('/', "%2f");
    let metadata_url = format!("{registry}/{encoded}");
    let response = client
        .get(&metadata_url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|error| format!("npm registry request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "npm registry returned HTTP {} for `{name}`",
            response.status()
        ));
    }
    let metadata: Value = response
        .json()
        .await
        .map_err(|error| format!("npm registry metadata is not valid JSON: {error}"))?;
    let version = match version {
        Some(version) => version,
        None => metadata["dist-tags"]["latest"]
            .as_str()
            .ok_or_else(|| format!("npm package `{name}` has no `latest` version"))?
            .to_string(),
    };
    let package = &metadata["versions"][&version];
    if package.is_null() {
        return Err(format!("npm package `{name}` has no version `{version}`"));
    }
    let tarball_url = package["dist"]["tarball"]
        .as_str()
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .ok_or_else(|| format!("npm package `{name}@{version}` has no tarball URL"))?;
    let integrity = package["dist"]["integrity"].as_str();
    let shasum = package["dist"]["shasum"].as_str();
    let response = client
        .get(tarball_url)
        .send()
        .await
        .map_err(|error| format!("npm tarball download failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "npm tarball download returned HTTP {}",
            response.status()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_TARBALL_BYTES as u64)
    {
        return Err("npm tarball is too large (over 20 MB)".to_string());
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("npm tarball download failed: {error}"))?;
    if bytes.len() > MAX_TARBALL_BYTES {
        return Err("npm tarball is too large (over 20 MB)".to_string());
    }
    verify_integrity(&bytes, integrity, shasum)?;
    Ok((name, version, bytes.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::verify_integrity;
    use base64::Engine;
    use ring::digest;

    fn sri(algorithm: &str, bytes: &[u8]) -> String {
        let digest_algorithm = match algorithm {
            "sha512" => &digest::SHA512,
            "sha256" => &digest::SHA256,
            "sha1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            _ => unreachable!(),
        };
        let digest = digest::digest(digest_algorithm, bytes);
        format!(
            "{algorithm}-{}",
            base64::engine::general_purpose::STANDARD.encode(digest.as_ref())
        )
    }

    fn hex_sha1(bytes: &[u8]) -> String {
        digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, bytes)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[test]
    fn integrity_accepts_sha1_and_falls_back_to_shasum() {
        let data = b"tarball bytes";
        assert!(verify_integrity(data, Some(&sri("sha1", data)), None).is_ok());
        assert!(verify_integrity(data, Some(&sri("sha512", data)), None).is_ok());
        // Unrecognized integrity syntax falls back to the legacy shasum.
        let shasum = hex_sha1(data);
        assert!(verify_integrity(data, Some("md5-AAAA"), Some(&shasum)).is_ok());
        assert!(verify_integrity(data, None, Some(&shasum)).is_ok());
        // A supported hash that does not match fails even when shasum matches.
        let wrong_sha512 = sri("sha512", b"other");
        assert!(verify_integrity(data, Some(&wrong_sha512), Some(&shasum)).is_err());
        assert!(verify_integrity(data, Some("md5-AAAA"), Some("deadbeef")).is_err());
        assert!(verify_integrity(data, Some("md5-AAAA"), None).is_err());
    }
}
