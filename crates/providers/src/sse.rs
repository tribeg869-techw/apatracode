//! Shared Server-Sent Events reader.

use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;

use crate::{ProviderError, ProviderEvent};

pub type Tx = UnboundedSender<Result<ProviderEvent, ProviderError>>;

/// Calls `on_data` for every `data:` line in the response. Returning `true`
/// from `on_data` stops reading.
pub async fn read_sse<F>(
    response: reqwest::Response,
    tx: &Tx,
    mut on_data: F,
) -> Result<bool, ProviderError>
where
    F: FnMut(&str, &Tx) -> Result<bool, ProviderError>,
{
    let mut buffer: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| ProviderError::Http(error.to_string()))?;
        buffer.extend_from_slice(&chunk);
        while let Some(pos) = buffer.iter().position(|byte| *byte == b'\n') {
            let line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let line = line.trim();
            if let Some(payload) = line.strip_prefix("data:") {
                let payload = payload.trim();
                if payload.is_empty() || payload == "[DONE]" {
                    continue;
                }
                if on_data(payload, tx)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub async fn ensure_success(
    response: reqwest::Response,
) -> Result<reqwest::Response, ProviderError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let text = response.text().await.unwrap_or_default();
    Err(ProviderError::Http(format!(
        "{status}: {}",
        text.chars().take(300).collect::<String>()
    )))
}
