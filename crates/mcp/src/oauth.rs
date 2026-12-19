//! OAuth discovery, PKCE helpers, dynamic client registration and token flow.

use std::time::{SystemTime, UNIX_EPOCH};

use apatracode_config::McpToken;
use serde_json::{Value, json};

use crate::McpError;

#[derive(Debug, Clone)]
pub struct OAuthMetadata {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub scopes_supported: Vec<String>,
}

fn base64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let block = ((bytes[index] as u32) << 16)
            | ((bytes[index + 1] as u32) << 8)
            | bytes[index + 2] as u32;
        out.push(TABLE[((block >> 18) & 63) as usize] as char);
        out.push(TABLE[((block >> 12) & 63) as usize] as char);
        out.push(TABLE[((block >> 6) & 63) as usize] as char);
        out.push(TABLE[(block & 63) as usize] as char);
        index += 3;
    }
    let rest = bytes.len() - index;
    if rest == 1 {
        let block = (bytes[index] as u32) << 16;
        out.push(TABLE[((block >> 18) & 63) as usize] as char);
        out.push(TABLE[((block >> 12) & 63) as usize] as char);
    } else if rest == 2 {
        let block = ((bytes[index] as u32) << 16) | ((bytes[index + 1] as u32) << 8);
        out.push(TABLE[((block >> 18) & 63) as usize] as char);
        out.push(TABLE[((block >> 12) & 63) as usize] as char);
        out.push(TABLE[((block >> 6) & 63) as usize] as char);
    }
    out
}

fn random_hex() -> String {
    use ring::rand::SecureRandom;
    let rng = ring::rand::SystemRandom::new();
    let mut bytes = [0u8; 32];
    if rng.fill(&mut bytes).is_err() {
        // Never fall back to predictable randomness; derive from a fresh UUID instead.
        let uuid = uuid::Uuid::new_v4();
        return uuid.simple().to_string();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_hex(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks(2)
        .filter_map(|pair| {
            let text = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(text, 16).ok()
        })
        .collect()
}

/// Returns `(verifier, code_challenge)` using S256.
pub fn pkce_pair() -> (String, String) {
    let verifier = random_hex();
    let digest = decode_hex(&apatracode_tools::file_util::sha256_hex(
        verifier.as_bytes(),
    ));
    (verifier, base64url(&digest))
}

pub fn new_state() -> String {
    random_hex()
}

fn resource_metadata_url(
    www_authenticate: Option<&str>,
    resource_url: &str,
) -> Result<String, McpError> {
    if let Some(header) = www_authenticate
        && let Some(pos) = header.to_ascii_lowercase().find("resource_metadata=")
    {
        let rest = &header[pos + "resource_metadata=".len()..];
        let rest = rest.trim_start_matches('"');
        let value: String = rest
            .chars()
            .take_while(|ch| *ch != '"' && *ch != ',' && !ch.is_whitespace())
            .collect();
        if !value.is_empty() {
            return Ok(value);
        }
    }
    let url =
        reqwest::Url::parse(resource_url).map_err(|error| McpError::Config(error.to_string()))?;
    let origin = format!(
        "{}://{}",
        url.scheme(),
        url.host_str()
            .map(|host| match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
            .unwrap_or_default()
    );
    Ok(format!("{origin}/.well-known/oauth-protected-resource"))
}

fn parse_metadata(value: &Value) -> Option<OAuthMetadata> {
    let authorization_endpoint = value["authorization_endpoint"].as_str()?.to_string();
    let token_endpoint = value["token_endpoint"].as_str()?.to_string();
    let scopes_supported = value["scopes_supported"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some(OAuthMetadata {
        authorization_endpoint,
        token_endpoint,
        registration_endpoint: value["registration_endpoint"].as_str().map(str::to_string),
        scopes_supported,
    })
}

async fn get_json(client: &reqwest::Client, url: &str) -> Result<Value, McpError> {
    let response = client
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|error| McpError::Transport(error.to_string()))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(McpError::Transport(format!(
            "OAuth metadata {status}: {}",
            text.chars().take(200).collect::<String>()
        )));
    }
    serde_json::from_str(&text).map_err(|error| McpError::Protocol(error.to_string()))
}

async fn validate_remote_endpoint(resource_url: &str, endpoint: &str) -> Result<(), McpError> {
    let resource =
        reqwest::Url::parse(resource_url).map_err(|error| McpError::Config(error.to_string()))?;
    let local_resource = resource
        .host_str()
        .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "::1"));
    let parsed = reqwest::Url::parse(endpoint).map_err(|error| {
        McpError::Config(format!("invalid OAuth endpoint `{endpoint}`: {error}"))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(McpError::Config(format!(
            "OAuth endpoint `{endpoint}` must use http or https"
        )));
    }
    if local_resource {
        return Ok(());
    }
    apatracode_tools::net::validate_url(endpoint)
        .await
        .map(|_| ())
        .map_err(|error| {
            McpError::Config(format!("OAuth endpoint `{endpoint}` rejected: {}", error.0))
        })
}

async fn validate_metadata_endpoints(
    resource_url: &str,
    metadata: &OAuthMetadata,
) -> Result<(), McpError> {
    validate_remote_endpoint(resource_url, &metadata.authorization_endpoint).await?;
    validate_remote_endpoint(resource_url, &metadata.token_endpoint).await?;
    if let Some(endpoint) = &metadata.registration_endpoint {
        validate_remote_endpoint(resource_url, endpoint).await?;
    }
    Ok(())
}

/// Discovers OAuth endpoints from `WWW-Authenticate`/well-known metadata.
pub async fn discover(
    client: &reqwest::Client,
    resource_url: &str,
    www_authenticate: Option<&str>,
) -> Result<OAuthMetadata, McpError> {
    let prm_url = resource_metadata_url(www_authenticate, resource_url)?;
    validate_remote_endpoint(resource_url, &prm_url).await?;
    let prm = get_json(client, &prm_url).await?;
    if let Some(metadata) = parse_metadata(&prm) {
        validate_metadata_endpoints(resource_url, &metadata).await?;
        return Ok(metadata);
    }
    let auth_server = prm["authorization_servers"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            reqwest::Url::parse(resource_url)
                .ok()
                .map(|url| format!("{}://{}", url.scheme(), url.host_str().unwrap_or("")))
        })
        .ok_or_else(|| McpError::Config("OAuth metadata has no authorization server".into()))?;
    let discovery_url = format!(
        "{}/.well-known/oauth-authorization-server",
        auth_server.trim_end_matches('/')
    );
    validate_remote_endpoint(resource_url, &discovery_url).await?;
    let discovered = get_json(client, &discovery_url).await?;
    let metadata = parse_metadata(&discovered)
        .ok_or_else(|| McpError::Config("OAuth server metadata lacks endpoints".into()))?;
    validate_metadata_endpoints(resource_url, &metadata).await?;
    Ok(metadata)
}

pub async fn register_client(
    client: &reqwest::Client,
    metadata: &OAuthMetadata,
    redirect_uri: &str,
    scopes: &[String],
) -> Result<String, McpError> {
    let endpoint = metadata.registration_endpoint.as_deref().ok_or_else(|| {
        McpError::Config("OAuth server has no dynamic registration endpoint".into())
    })?;
    let response = client
        .post(endpoint)
        .json(&json!({
            "client_name": "apatracode",
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "scope": scopes.join(" ")
        }))
        .send()
        .await
        .map_err(|error| McpError::Transport(error.to_string()))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(McpError::Transport(format!(
            "OAuth registration {status}: {}",
            text.chars().take(200).collect::<String>()
        )));
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|error| McpError::Protocol(error.to_string()))?;
    value["client_id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| McpError::Protocol("OAuth registration returned no client_id".into()))
}

pub fn authorization_url(
    metadata: &OAuthMetadata,
    client_id: &str,
    redirect_uri: &str,
    scopes: &[String],
    state: &str,
    challenge: &str,
) -> Result<String, McpError> {
    let mut url = reqwest::Url::parse(&metadata.authorization_endpoint)
        .map_err(|error| McpError::Config(error.to_string()))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    if !scopes.is_empty() {
        url.query_pairs_mut()
            .append_pair("scope", &scopes.join(" "));
    }
    Ok(url.to_string())
}

fn parse_token(
    value: &Value,
    metadata: &OAuthMetadata,
    client_id: &str,
) -> Result<McpToken, McpError> {
    let access_token = value["access_token"]
        .as_str()
        .ok_or_else(|| McpError::Protocol("token response has no access_token".into()))?
        .to_string();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok(McpToken {
        access_token,
        refresh_token: value["refresh_token"].as_str().map(str::to_string),
        token_endpoint: Some(metadata.token_endpoint.clone()),
        client_id: Some(client_id.to_string()),
        expires_at: value["expires_in"].as_u64().map(|seconds| now + seconds),
    })
}

pub async fn exchange_code(
    client: &reqwest::Client,
    metadata: &OAuthMetadata,
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<McpToken, McpError> {
    let response = client
        .post(&metadata.token_endpoint)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", client_id),
            ("code_verifier", verifier),
            ("redirect_uri", redirect_uri),
        ])
        .send()
        .await
        .map_err(|error| McpError::Transport(error.to_string()))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(McpError::Transport(format!(
            "OAuth token exchange {status}: {}",
            text.chars().take(200).collect::<String>()
        )));
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|error| McpError::Protocol(error.to_string()))?;
    parse_token(&value, metadata, client_id)
}

pub async fn refresh_token(
    client: &reqwest::Client,
    token: &McpToken,
) -> Result<McpToken, McpError> {
    let endpoint = token
        .token_endpoint
        .as_deref()
        .ok_or_else(|| McpError::Config("stored OAuth token has no token endpoint".into()))?;
    let refresh = token
        .refresh_token
        .as_deref()
        .ok_or_else(|| McpError::Config("stored OAuth token has no refresh token".into()))?;
    let client_id = token.client_id.as_deref().unwrap_or("");
    let response = client
        .post(endpoint)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client_id),
        ])
        .send()
        .await
        .map_err(|error| McpError::Transport(error.to_string()))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(McpError::Transport(format!(
            "OAuth refresh {status}: {}",
            text.chars().take(200).collect::<String>()
        )));
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|error| McpError::Protocol(error.to_string()))?;
    let metadata = OAuthMetadata {
        authorization_endpoint: String::new(),
        token_endpoint: endpoint.to_string(),
        registration_endpoint: None,
        scopes_supported: Vec::new(),
    };
    let mut new_token = parse_token(&value, &metadata, client_id)?;
    if new_token.refresh_token.is_none() {
        new_token.refresh_token = token.refresh_token.clone();
    }
    Ok(new_token)
}

#[cfg(test)]
mod tests {
    use super::random_hex;

    #[test]
    fn random_hex_uses_fresh_random_values() {
        let first = random_hex();
        let second = random_hex();
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }
}
