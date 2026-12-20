//! Network safety helpers: public-address checks, HTML text extraction and URL validation.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use reqwest::Url;
use serde_json::Value;

use crate::ToolError;

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !(octets[0] == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || octets[0] >= 240
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 198 && (18..=19).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0))
}

fn v4_from_segments(high: u16, low: u16) -> Ipv4Addr {
    let high = high.to_be_bytes();
    let low = low.to_be_bytes();
    Ipv4Addr::new(high[0], high[1], low[0], low[1])
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (segments[0] & 0xfe00) == 0xfc00
        || (segments[0] & 0xffc0) == 0xfe80
        || (segments[0] & 0xffc0) == 0xfec0
        || (segments[0] == 0x2001 && segments[1] == 0x0db8)
        || (segments[0] == 0x2001 && segments[1] == 0x0000)
        || (segments[0] == 0x0100 && segments[1..4] == [0, 0, 0])
    {
        return false;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    if let Some(v4) = ip.to_ipv4() {
        return is_public_v4(v4);
    }
    if segments[0] == 0x0064
        && segments[1] == 0xff9b
        && segments[2..6] == [0, 0, 0, 0]
    {
        return is_public_v4(v4_from_segments(segments[6], segments[7]));
    }
    if segments[0] == 0x2002 {
        return is_public_v4(v4_from_segments(segments[1], segments[2]));
    }
    true
}

/// URL whose host was resolved and every address checked as public.
pub struct ValidatedUrl {
    pub url: Url,
    pub host: String,
    pub addresses: Vec<std::net::SocketAddr>,
}

/// Parses `url`, resolves its host and refuses non-public destinations.
pub async fn validate_url_resolved(url: &str) -> Result<ValidatedUrl, ToolError> {
    let parsed = Url::parse(url).map_err(|error| ToolError(format!("invalid URL: {error}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ToolError("only http and https URLs are allowed".into()));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ToolError("URL has no host".into()))?
        .trim_matches(['[', ']'])
        .to_string();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|error| ToolError(format!("cannot resolve host `{host}`: {error}")))?
        .collect();
    if addresses.is_empty() {
        return Err(ToolError(format!("host `{host}` did not resolve")));
    }
    for address in &addresses {
        if !is_public_ip(address.ip()) {
            return Err(ToolError(format!(
                "refusing to connect to non-public address `{}`",
                address.ip()
            )));
        }
    }
    Ok(ValidatedUrl {
        url: parsed,
        host,
        addresses,
    })
}

/// Parses `url`, resolves its host and refuses non-public destinations.
pub async fn validate_url(url: &str) -> Result<Url, ToolError> {
    validate_url_resolved(url).await.map(|target| target.url)
}

/// Client pinned to the addresses validated for `target`, so a second DNS
/// lookup cannot rebind the host to a private address.
pub fn client_no_redirect_for(target: &ValidatedUrl) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(20))
        .user_agent("apatracode-tools/1");
    if target.host.parse::<IpAddr>().is_err() {
        for address in &target.addresses {
            builder = builder.resolve(&target.host, *address);
        }
    }
    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// Largest response body read by the web tools.
pub const MAX_RESPONSE_BYTES: usize = 20 * 1024 * 1024;

/// Reads a response body up to `limit` bytes, refusing larger bodies instead of
/// buffering them in memory.
pub async fn read_body_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, ToolError> {
    if let Some(length) = response.content_length()
        && length > limit as u64
    {
        return Err(ToolError(format!(
            "response body is too large (content-length {length}, limit {limit} bytes)"
        )));
    }
    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| ToolError(format!("cannot read response: {error}")))?
    {
        if out.len().saturating_add(chunk.len()) > limit {
            return Err(ToolError(format!(
                "response body exceeds the {limit} byte limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub fn client_no_redirect() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(20))
        .user_agent("apatracode-tools/1")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn decode_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

/// Converts simple HTML to readable plain text, dropping script/style blocks.
pub fn extract_html_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'<' {
            let rest = &lower[index..];
            if rest.starts_with("<script") || rest.starts_with("<style") {
                let tag = if rest.starts_with("<script") {
                    "</script>"
                } else {
                    "</style>"
                };
                if let Some(end) = rest.find(tag) {
                    index += end + tag.len();
                    continue;
                }
            }
            if let Some(close) = html[index..].find('>') {
                index += close + 1;
                out.push(' ');
                continue;
            }
        }
        let ch = html[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    let decoded = decode_entities(&out);
    let mut lines = Vec::new();
    for line in decoded.lines() {
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            lines.push(collapsed);
        }
    }
    lines.join("\n")
}

pub fn extract_image_urls(html: &str) -> Vec<String> {
    let mut images = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("src=") {
        let after = &rest[pos + 4..];
        let quote = after.chars().next();
        if matches!(quote, Some('"') | Some('\'')) {
            let quote = quote.unwrap_or('"');
            let value = &after[1..];
            if let Some(end) = value.find(quote) {
                let url = &value[..end];
                let lower = url.to_ascii_lowercase();
                if lower.ends_with(".png")
                    || lower.ends_with(".jpg")
                    || lower.ends_with(".jpeg")
                    || lower.ends_with(".webp")
                    || lower.ends_with(".gif")
                    || lower.ends_with(".svg")
                {
                    images.push(url.to_string());
                }
                rest = &value[end + 1..];
                if images.len() >= 20 {
                    break;
                }
                continue;
            }
        }
        rest = &rest[pos + 4..];
    }
    images
}

pub fn json_body_preview(value: &Value, limit: usize) -> String {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.chars().take(limit).collect()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn collect_pdf_tokens(bytes: &[u8], tokens: &mut Vec<String>) {
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'(' {
            index += 1;
            continue;
        }
        index += 1;
        let mut text = String::new();
        let mut depth = 1usize;
        while index < bytes.len() {
            let byte = bytes[index];
            if byte == b'\\' {
                index += 1;
                let Some(&next) = bytes.get(index) else {
                    break;
                };
                match next {
                    b'n' => text.push('\n'),
                    b'r' => text.push('\r'),
                    b't' => text.push('\t'),
                    b'b' => text.push('\u{8}'),
                    b'f' => text.push('\u{c}'),
                    b'(' => text.push('('),
                    b')' => text.push(')'),
                    b'\\' => text.push('\\'),
                    b'\n' | b'\r' => {}
                    digit if digit.is_ascii_digit() => {
                        let mut value = 0u32;
                        let mut count = 0;
                        while count < 3 && index < bytes.len() && bytes[index].is_ascii_digit() {
                            value = value * 8 + u32::from(bytes[index] - b'0');
                            index += 1;
                            count += 1;
                        }
                        if (1..256).contains(&value) {
                            text.push(value as u8 as char);
                        }
                        continue;
                    }
                    other => text.push(other as char),
                }
                index += 1;
                continue;
            }
            if byte == b'(' {
                depth += 1;
                text.push('(');
                index += 1;
                continue;
            }
            if byte == b')' {
                depth -= 1;
                index += 1;
                if depth == 0 {
                    break;
                }
                text.push(')');
                continue;
            }
            if byte >= 0x20 || byte == b'\n' || byte == b'\t' {
                text.push(byte as char);
            }
            index += 1;
        }
        let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() {
            tokens.push(cleaned);
        }
    }
}

/// Extracts text tokens from PDF content streams (uncompressed or FlateDecode).
/// Scanned/image-only PDFs return a clear error instead of empty text.
const MAX_PDF_STREAMS: usize = 4096;
const MAX_PDF_TOKENS: usize = 200_000;
const MAX_PDF_DECODED_BYTES: usize = 16 * 1024 * 1024;

pub fn extract_pdf_text(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > 20 * 1024 * 1024 {
        return Err("PDF is too large (over 20 MB)".into());
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    let mut streams = 0usize;
    let mut decoded_total = 0usize;
    while streams < MAX_PDF_STREAMS && tokens.len() < MAX_PDF_TOKENS {
        streams += 1;
        let Some(relative) = find_subslice(&bytes[cursor..], b"stream") else {
            break;
        };
        let keyword = cursor + relative;
        if keyword >= 3 && &bytes[keyword - 3..keyword] == b"end" {
            cursor = keyword + 6;
            continue;
        }
        let dict = &bytes[keyword.saturating_sub(400)..keyword];
        let mut data_start = keyword + 6;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let Some(end_relative) = find_subslice(&bytes[data_start..], b"endstream") else {
            break;
        };
        let data = &bytes[data_start..data_start + end_relative];
        let compressed = find_subslice(dict, b"/FlateDecode").is_some();
        if compressed {
            use std::io::Read;
            let budget = MAX_PDF_DECODED_BYTES
                .saturating_sub(decoded_total)
                .min(5 * 1024 * 1024);
            let mut decoded = Vec::new();
            if budget > 0
                && flate2::read::ZlibDecoder::new(data)
                    .take(budget as u64)
                    .read_to_end(&mut decoded)
                    .is_ok()
            {
                decoded_total = decoded_total.saturating_add(decoded.len());
                collect_pdf_tokens(&decoded, &mut tokens);
            }
        } else if decoded_total < MAX_PDF_DECODED_BYTES {
            decoded_total = decoded_total.saturating_add(data.len());
            collect_pdf_tokens(data, &mut tokens);
        }
        if tokens.len() >= MAX_PDF_TOKENS {
            tokens.truncate(MAX_PDF_TOKENS);
            break;
        }
        cursor = data_start + end_relative + b"endstream".len();
    }
    if tokens.is_empty() {
        return Err("no extractable text found in PDF (scanned PDFs are not supported)".into());
    }
    Ok(tokens.join(" "))
}
