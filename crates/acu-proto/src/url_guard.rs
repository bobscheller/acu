//! Strict validation for OpenAI-compatible HTTP(S) endpoint URLs and API keys.

use std::net::IpAddr;

use once_cell::sync::Lazy;
use regex::Regex;
use url::Url;

static NON_PORT_SCHEME_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*:(?:$|[^0-9])").unwrap());

const BLOCKED_METADATA_HOSTS: &[&str] = &[
    "169.254.169.254",
    "metadata.google.internal",
    "metadata.goog",
    "100.100.100.200",
    "fd00:ec2::254",
];

pub fn has_control_chars(val: &str) -> bool {
    val.chars().any(|c| (c as u32) < 32 || (c as u32) == 127)
}

pub fn validate_secret_no_control_chars(val: &str) -> anyhow::Result<String> {
    let cleaned = val.trim().to_string();
    if has_control_chars(&cleaned) {
        anyhow::bail!("API key must not contain control characters.");
    }
    Ok(cleaned)
}

fn is_link_local_ipv6(ip: std::net::Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

/// Validate and normalize an OpenAI-compatible HTTP(S) endpoint URL.
/// Supports `localhost`, RFC1918 LAN IPs (e.g. `192.168.1.50:8080/v1`), and `.local` hosts,
/// while rejecting non-HTTP schemes, control chars, embedded credentials, queries/fragments,
/// and cloud metadata / link-local SSRF addresses.
pub fn normalize_base_url(base_url: &str) -> anyhow::Result<String> {
    let mut url_str = base_url.trim().trim_end_matches('/').to_string();
    if url_str.is_empty() {
        anyhow::bail!("Base URL cannot be empty.");
    }
    if has_control_chars(&url_str) {
        anyhow::bail!("Base URL must not contain control characters.");
    }

    if let Some((scheme, _)) = url_str.split_once("://") {
        let low = scheme.to_ascii_lowercase();
        if low != "http" && low != "https" {
            anyhow::bail!(
                "Unsupported URL scheme {:?}; only http:// and https:// are allowed.",
                scheme
            );
        }
    } else {
        if NON_PORT_SCHEME_RE.is_match(&url_str) {
            anyhow::bail!("Unsupported URL scheme; only http:// and https:// are allowed.");
        }
        url_str = format!("http://{url_str}");
    }

    let parsed = Url::parse(&url_str)
        .map_err(|_| anyhow::anyhow!("Invalid endpoint URL: {:?}", base_url))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!("Invalid endpoint URL scheme: {:?}", parsed.scheme());
    }
    let Some(host) = parsed.host_str() else {
        anyhow::bail!("Invalid endpoint URL (missing host): {:?}", base_url);
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("Embedded credentials in base_url are not allowed; use the API Key field.");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        anyhow::bail!("Query parameters and URL fragments are not allowed in base_url.");
    }

    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let host_lower = host_unbracketed.to_ascii_lowercase();
    if BLOCKED_METADATA_HOSTS.contains(&host_lower.as_str()) {
        anyhow::bail!("Cloud metadata address {:?} is blocked for security.", host_lower);
    }

    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        let disallowed = match ip {
            IpAddr::V4(v4) => v4.is_link_local() || v4.is_multicast() || v4.is_unspecified(),
            IpAddr::V6(v6) => {
                is_link_local_ipv6(v6) || v6.is_multicast() || v6.is_unspecified()
            }
        };
        if disallowed {
            anyhow::bail!("Disallowed target IP address: {:?}", host_lower);
        }
    }

    Ok(url_str.trim_end_matches('/').to_string())
}
