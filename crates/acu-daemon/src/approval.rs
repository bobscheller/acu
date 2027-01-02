//! Headless `ApprovalRouter`: HMAC-SHA256 approval tokens, live Google Chat Card v2 webhooks,
//! and typed enterprise stubs for MS Teams, ntfy, and generic signed JSON webhooks.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use acu_proto::audit::AuditLogger;
use acu_proto::models::ConfirmationRequest;
use acu_proto::settings::{ApprovalChannelConfig, ApprovalsConfig};
use acu_proto::url_guard::{mask_webhook_url, validate_webhook_url};
use chrono::Utc;
use reqwest::redirect::Policy;
use reqwest::Client;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Value};

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.len() % 2 != 0 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for i in (0..bytes.len()).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16)? as u8;
        let lo = (bytes[i + 1] as char).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Ephemeral 256-bit HMAC-SHA256 signer for one-time remote approval links.
pub struct ApprovalSigner {
    key: hmac::Key,
}

impl Default for ApprovalSigner {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalSigner {
    pub fn new() -> Self {
        let rng = SystemRandom::new();
        let mut raw = [0u8; 32];
        rng.fill(&mut raw)
            .expect("SystemRandom failed generating approval HMAC key");
        Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, &raw),
        }
    }

    pub fn sign(&self, request_id: &str, decision: &str, exp_unix: u64) -> String {
        let msg = format!("{request_id}:{decision}:{exp_unix}");
        let tag = hmac::sign(&self.key, msg.as_bytes());
        hex_encode(tag.as_ref())
    }

    pub fn verify(&self, request_id: &str, decision: &str, exp_unix: u64, sig_hex: &str) -> bool {
        if !matches!(decision, "approve" | "deny") {
            return false;
        }
        if now_unix_s() > exp_unix {
            return false;
        }
        let Some(sig_bytes) = hex_decode(sig_hex) else {
            return false;
        };
        let msg = format!("{request_id}:{decision}:{exp_unix}");
        hmac::verify(&self.key, msg.as_bytes(), &sig_bytes).is_ok()
    }

    pub fn sign_webhook_body(&self, secret: &str, body_bytes: &[u8]) -> String {
        let k = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let tag = hmac::sign(&k, body_bytes);
        format!("sha256={}", hex_encode(tag.as_ref()))
    }
}

/// Build a Google Chat Card v2 webhook payload for an `acu` safety confirmation.
pub fn build_google_chat_card(
    req: &ConfirmationRequest,
    callback_base_url: &str,
    exp_unix: u64,
    approve_sig: &str,
    deny_sig: &str,
    timeout_s: u64,
) -> Value {
    let mut widgets = vec![
        json!({
            "decoratedText": {
                "topLabel": "Action",
                "text": format!("<b>{}</b> ({})", req.action, req.category)
            }
        }),
        json!({
            "decoratedText": {
                "topLabel": "Intent",
                "text": req.intent
            }
        }),
        json!({
            "decoratedText": {
                "topLabel": "Reason",
                "text": req.reason
            }
        }),
        json!({
            "decoratedText": {
                "topLabel": "CLI Fallback",
                "text": format!(
                    "Expires in {timeout_s}s (auto-deny).<br>Approve: <code>acu approvals approve {}</code><br>Deny: <code>acu approvals deny {}</code>",
                    req.request_id, req.request_id
                )
            }
        }),
    ];

    let cb = callback_base_url.trim().trim_end_matches('/');
    if !cb.is_empty() {
        let approve_url = format!(
            "{cb}/approvals/{}?decision=approve&exp={exp_unix}&sig={approve_sig}",
            req.request_id
        );
        let deny_url = format!(
            "{cb}/approvals/{}?decision=deny&exp={exp_unix}&sig={deny_sig}",
            req.request_id
        );
        widgets.push(json!({
            "buttonList": {
                "buttons": [
                    {
                        "text": "Approve",
                        "color": { "red": 0.13, "green": 0.77, "blue": 0.37, "alpha": 1.0 },
                        "onClick": { "openLink": { "url": approve_url } }
                    },
                    {
                        "text": "Deny",
                        "color": { "red": 0.94, "green": 0.27, "blue": 0.27, "alpha": 1.0 },
                        "onClick": { "openLink": { "url": deny_url } }
                    }
                ]
            }
        }));
    }

    json!({
        "text": format!("ACU approval required: {} ({})", req.action, req.intent),
        "cardsV2": [{
            "cardId": format!("acu-approval-{}", req.request_id),
            "card": {
                "header": {
                    "title": "Antigravity Computer Use — Approval Required",
                    "subtitle": format!("Category: {}", req.category)
                },
                "sections": [{
                    "header": "SafetyGatekeeper Request",
                    "widgets": widgets
                }]
            }
        }]
    })
}

/// Build an MS Teams Adaptive Card v1.5 stub payload preview.
pub fn build_ms_teams_stub_payload(req: &ConfirmationRequest, timeout_s: u64) -> Value {
    json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "content": {
                "type": "AdaptiveCard",
                "version": "1.5",
                "body": [
                    { "type": "TextBlock", "text": "Antigravity Computer Use — Approval Required", "weight": "Bolder" },
                    { "type": "TextBlock", "text": format!("{} ({}): {}", req.action, req.category, req.reason), "wrap": true },
                    { "type": "TextBlock", "text": format!("CLI: acu approvals approve {} (timeout {}s)", req.request_id, timeout_s), "wrap": true }
                ]
            }
        }]
    })
}

/// Build an ntfy JSON stub payload preview.
pub fn build_ntfy_stub_payload(req: &ConfirmationRequest, timeout_s: u64) -> Value {
    json!({
        "title": "ACU Approval Required",
        "message": format!("{} — {} (auto-deny in {}s)", req.action, req.reason, timeout_s),
        "priority": 4,
        "tags": ["warning", "shield"]
    })
}

/// Build a generic signed JSON webhook stub envelope.
pub fn build_generic_webhook_stub_payload(
    req: &ConfirmationRequest,
    signer: &ApprovalSigner,
    secret: &str,
    exp_unix: u64,
) -> (Value, String) {
    let envelope = json!({
        "event": "acu.approval_required",
        "ts": Utc::now().to_rfc3339(),
        "request_id": req.request_id,
        "action": req.action,
        "intent": req.intent,
        "reason": req.reason,
        "category": req.category,
        "expires_at_unix": exp_unix,
    });
    let raw = serde_json::to_vec(&envelope).unwrap_or_default();
    let sig = if secret.trim().is_empty() {
        String::new()
    } else {
        signer.sign_webhook_body(secret, &raw)
    };
    (envelope, sig)
}

fn no_redirect_client() -> Option<Client> {
    Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .ok()
}

/// Dispatch a `ConfirmationRequest` to all enabled approval channels.
/// `google_chat` sends a live HTTP POST; `ms_teams`, `ntfy`, and `generic_webhook` are typed stubs.
pub async fn dispatch_approval_channels(
    req: &ConfirmationRequest,
    cfg: &ApprovalsConfig,
    signer: &ApprovalSigner,
    audit: &AuditLogger,
) -> Vec<Value> {
    let exp_unix = now_unix_s() + cfg.timeout_s.clamp(10, 600);
    let approve_sig = signer.sign(&req.request_id, "approve", exp_unix);
    let deny_sig = signer.sign(&req.request_id, "deny", exp_unix);
    let mut results = Vec::new();
    let client = no_redirect_client();

    for ch in &cfg.channels {
        if !ch.enabled {
            continue;
        }
        results.push(
            dispatch_single_channel(
                ch,
                req,
                &cfg.callback_base_url,
                cfg.timeout_s,
                exp_unix,
                &approve_sig,
                &deny_sig,
                signer,
                audit,
                client.as_ref(),
            )
            .await,
        );
    }
    results
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_single_channel(
    ch: &ApprovalChannelConfig,
    req: &ConfirmationRequest,
    callback_base_url: &str,
    timeout_s: u64,
    exp_unix: u64,
    approve_sig: &str,
    deny_sig: &str,
    signer: &ApprovalSigner,
    audit: &AuditLogger,
    client: Option<&Client>,
) -> Value {
    let masked_url = mask_webhook_url(&ch.webhook_url);
    match ch.kind.as_str() {
        "google_chat" => {
            let valid_url = match validate_webhook_url(&ch.webhook_url) {
                Ok(u) => u,
                Err(err) => {
                    let _ = audit.log(
                        "approval_channel_error",
                        &json!({ "channel": ch.id, "kind": "google_chat", "error": err.to_string() }),
                        false,
                    );
                    return json!({ "channel": ch.id, "kind": "google_chat", "ok": false, "error": err.to_string() });
                }
            };
            let payload = build_google_chat_card(
                req,
                callback_base_url,
                exp_unix,
                approve_sig,
                deny_sig,
                timeout_s,
            );
            let Some(http) = client else {
                return json!({ "channel": ch.id, "kind": "google_chat", "ok": false, "error": "HTTP client unavailable" });
            };
            match http
                .post(&valid_url)
                .header("Content-Type", "application/json")
                .json(&payload)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let ok = resp.status().is_success();
                    let _ = audit.log(
                        "approval_channel_sent",
                        &json!({
                            "channel": ch.id,
                            "kind": "google_chat",
                            "status": status,
                            "ok": ok,
                            "webhook_url": masked_url,
                            "request_id": req.request_id,
                        }),
                        false,
                    );
                    json!({ "channel": ch.id, "kind": "google_chat", "ok": ok, "status": status })
                }
                Err(err) => {
                    let _ = audit.log(
                        "approval_channel_error",
                        &json!({
                            "channel": ch.id,
                            "kind": "google_chat",
                            "webhook_url": masked_url,
                            "error": err.to_string(),
                        }),
                        false,
                    );
                    json!({ "channel": ch.id, "kind": "google_chat", "ok": false, "error": err.to_string() })
                }
            }
        }
        "ms_teams" => {
            let _preview = build_ms_teams_stub_payload(req, timeout_s);
            let _ = audit.log(
                "approval_channel_stub",
                &json!({ "channel": ch.id, "kind": "ms_teams", "webhook_url": masked_url, "request_id": req.request_id }),
                false,
            );
            json!({ "channel": ch.id, "kind": "ms_teams", "status": "stubbed" })
        }
        "ntfy" => {
            let _preview = build_ntfy_stub_payload(req, timeout_s);
            let _ = audit.log(
                "approval_channel_stub",
                &json!({ "channel": ch.id, "kind": "ntfy", "webhook_url": masked_url, "request_id": req.request_id }),
                false,
            );
            json!({ "channel": ch.id, "kind": "ntfy", "status": "stubbed" })
        }
        "generic_webhook" => {
            let (_preview, sig) = build_generic_webhook_stub_payload(req, signer, &ch.secret, exp_unix);
            let _ = audit.log(
                "approval_channel_stub",
                &json!({
                    "channel": ch.id,
                    "kind": "generic_webhook",
                    "webhook_url": masked_url,
                    "has_signature": !sig.is_empty(),
                    "request_id": req.request_id,
                }),
                false,
            );
            json!({ "channel": ch.id, "kind": "generic_webhook", "status": "stubbed" })
        }
        other => json!({ "channel": ch.id, "kind": other, "ok": false, "error": "Unsupported channel kind" }),
    }
}
