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

/// Validate a webhook URL (e.g. Google Chat incoming webhook `?key=...&token=...`).
/// Allows `https://` everywhere and `http://` strictly on loopback (`localhost`, `127.0.0.1`, `::1`).
/// Permits query parameters while rejecting control chars, embedded `user:pass@`, fragments,
/// and cloud metadata / link-local SSRF addresses.
pub fn validate_webhook_url(raw: &str) -> anyhow::Result<String> {
    let url_str = raw.trim().to_string();
    if url_str.is_empty() {
        anyhow::bail!("Webhook URL cannot be empty.");
    }
    if has_control_chars(&url_str) {
        anyhow::bail!("Webhook URL must not contain control characters.");
    }
    let parsed = Url::parse(&url_str)
        .map_err(|_| anyhow::anyhow!("Invalid webhook URL."))?;
    let Some(host) = parsed.host_str() else {
        anyhow::bail!("Invalid webhook URL (missing host).");
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let host_lower = host_unbracketed.to_ascii_lowercase();

    let is_loopback = host_lower == "localhost"
        || host_lower
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false);

    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        "http" => {
            anyhow::bail!("Webhook URL must use https:// for non-loopback hosts.");
        }
        other => {
            anyhow::bail!("Unsupported webhook URL scheme {:?}; only https:// (or loopback http://) allowed.", other);
        }
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("Embedded credentials in webhook URL are not allowed.");
    }
    if parsed.fragment().is_some() {
        anyhow::bail!("URL fragments are not allowed in webhook URL.");
    }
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
            anyhow::bail!("Disallowed webhook IP address: {:?}", host_lower);
        }
    }

    Ok(url_str)
}

/// Mask query parameter values (e.g. Google Chat `?key=...&token=...`) so webhook secrets
/// never appear in public API responses or audit logs.
pub fn mask_webhook_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some((base, query)) = trimmed.split_once('?') else {
        return trimmed.to_string();
    };
    let masked_pairs: Vec<String> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            if let Some((k, _)) = pair.split_once('=') {
                format!("{k}=<REDACTED>")
            } else {
                "<REDACTED>".to_string()
            }
        })
        .collect();
    if masked_pairs.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", masked_pairs.join("&"))
    }
}
