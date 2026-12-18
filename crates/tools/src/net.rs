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
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || octets[0] >= 240
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 198 && (18..=19).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
    {
        return false;
    }
    true
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (ip.segments()[0] & 0xfe00) == 0xfc00
        || (ip.segments()[0] & 0xffc0) == 0xfe80
        || (ip.segments()[0] == 0x2001 && ip.segments()[1] == 0x0db8)
    {
        return false;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    true
}

/// Parses `url`, resolves its host and refuses non-public destinations.
pub async fn validate_url(url: &str) -> Result<Url, ToolError> {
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
    let mut addresses = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|error| ToolError(format!("cannot resolve host `{host}`: {error}")))?;
    let mut checked = 0usize;
    for address in addresses.by_ref() {
        checked += 1;
        if !is_public_ip(address.ip()) {
            return Err(ToolError(format!(
                "refusing to connect to non-public address `{}`",
                address.ip()
            )));
        }
    }
    if checked == 0 {
        return Err(ToolError(format!("host `{host}` did not resolve")));
    }
    Ok(parsed)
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
