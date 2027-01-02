#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use acu_proto::audit::AuditLogger;
#[cfg(unix)]
use acu_proto::config::ensure_private_dir;
use acu_proto::config::resolve_api_key;
use acu_proto::models::{default_thinking_level, resolve_model, ActiveWindowInfo};
use acu_proto::safety::SafetyGatekeeper;
use acu_proto::settings::SettingsManager;
use acu_proto::url_guard::{normalize_base_url, validate_secret_no_control_chars};
use serde_json::json;

#[test]
fn test_model_resolution_and_thinking_levels() {
    assert_eq!(resolve_model(Some("fast")), "gemini-3.5-flash-lite");
    assert_eq!(resolve_model(Some("balanced")), "gemini-4-hydrogen");
    assert_eq!(resolve_model(Some("reasoning")), "gemini-4-carbon");
    assert_eq!(resolve_model(Some("lite")), "gemini-3.5-flash-lite");
    assert_eq!(resolve_model(None), "gemini-3.5-flash-lite");
    assert_eq!(resolve_model(Some("custom-model")), "custom-model");

    // Critical: gemini-4-hydrogen rejects "minimal" with HTTP 400.
    assert_eq!(default_thinking_level("gemini-4-hydrogen"), Some("low"));
    assert_eq!(default_thinking_level("gemini-4-neon"), Some("low"));
    assert_eq!(default_thinking_level("gemini-4-carbon"), Some("medium"));
    assert_eq!(default_thinking_level("gemini-3.5-flash-lite"), Some("minimal"));
    assert_eq!(default_thinking_level("unknown-model"), None);
}

#[test]
fn test_settings_v1_to_v2_migration_preserves_custom_routes() {
    let tmp = tempfile::tempdir().unwrap();

    // Untouched v1 Gemini defaults upgrade cleanly to v2
    let v1_default_path = tmp.path().join("v1_default.json");
    std::fs::write(
        &v1_default_path,
        serde_json::to_string_pretty(&json!({
            "tier_routes": {
                "fast": {"provider": "gemini", "model": "gemini-4-hydrogen"},
                "balanced": {"provider": "gemini", "model": "gemini-4-neon"},
                "reasoning": {"provider": "gemini", "model": "gemini-4-carbon"},
                "lite": {"provider": "gemini", "model": "gemini-3.5-flash-lite"}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let mgr_def = SettingsManager::new(Some(v1_default_path));
    assert_eq!(mgr_def.resolve_tier(Some("fast")).1, "gemini-3.5-flash-lite");
    assert_eq!(mgr_def.resolve_tier(Some("balanced")).1, "gemini-4-hydrogen");

    // Custom routes in v1 are preserved untouched
    let v1_custom_path = tmp.path().join("v1_custom.json");
    std::fs::write(
        &v1_custom_path,
        serde_json::to_string_pretty(&json!({
            "endpoints": [{"id": "lan", "name": "LAN", "base_url": "http://127.0.0.1:8080/v1", "default_model": "qwen2.5-vl"}],
            "tier_routes": {
                "fast": {"provider": "lan", "model": "qwen2.5-vl"},
                "balanced": {"provider": "gemini", "model": "gemini-3.8-flash"}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let mgr_cust = SettingsManager::new(Some(v1_custom_path));
    assert_eq!(mgr_cust.resolve_tier(Some("fast")).0, "lan");
    assert_eq!(mgr_cust.resolve_tier(Some("fast")).1, "qwen2.5-vl");
    assert_eq!(mgr_cust.resolve_tier(Some("balanced")).1, "gemini-3.8-flash");
}

#[cfg(unix)]
#[test]
fn test_ensure_private_dir_and_symlink_rejection() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    ensure_private_dir(&dir).unwrap();
    assert_eq!(
        std::fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let real = tmp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let sym = tmp.path().join("sym");
    std::os::unix::fs::symlink(&real, &sym).unwrap();
    assert!(ensure_private_dir(&sym).is_err());
}

#[test]
fn test_url_guard_and_secret_validation() {
    assert_eq!(
        normalize_base_url("http://127.0.0.1:8080/v1/").unwrap(),
        "http://127.0.0.1:8080/v1"
    );
    assert_eq!(
        normalize_base_url("192.168.1.50:8080/v1").unwrap(),
        "http://192.168.1.50:8080/v1"
    );
    assert_eq!(
        normalize_base_url("llama-box.local:8080/v1").unwrap(),
        "http://llama-box.local:8080/v1"
    );
    assert_eq!(
        normalize_base_url("https://api.openai.com/v1").unwrap(),
        "https://api.openai.com/v1"
    );

    for bad in [
        "",
        "file:///etc/passwd",
        "file:/etc/passwd",
        "ftp://192.168.1.10/v1",
        "javascript:alert(1)",
        "http://user:pass@192.168.1.50:8080/v1",
        "http://192.168.1.50:8080/v1?x=1",
        "http://192.168.1.50:8080/v1#frag",
        "http://192.168.1.50:8080/v1\r\nX-Evil: 1",
        "http://169.254.169.254/latest/meta-data",
        "http://169.254.10.20:8080/v1",
        "http://metadata.google.internal/computeMetadata/v1",
        "http://[fd00:ec2::254]/latest",
        "http://0.0.0.0:8080/v1",
    ] {
        assert!(normalize_base_url(bad).is_err(), "expected error for {bad:?}");
    }

    assert!(validate_secret_no_control_chars("sk-ok\r\nX-Evil: 1").is_err());
}

#[test]
fn test_settings_permissions_masking_and_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg").join("settings.json");
    let mgr = SettingsManager::new(Some(cfg.clone()));

    let pub_val = mgr
        .apply_update(&json!({
            "theme": {"preset": "tokyo_night", "colors": {"accent": "#ff00aa"}},
            "gemini": {"api_key": "AIzaSyTestKey12345678901234567890"},
            "endpoints": [{"id": "lan", "name": "LAN", "base_url": "192.168.1.50:8080/v1", "default_model": "qwen2.5-vl"}],
            "tier_routes": {"fast": {"provider": "lan", "model": "qwen2.5-vl"}}
        }))
        .unwrap();

    #[cfg(unix)]
    {
        assert_eq!(
            std::fs::symlink_metadata(cfg.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::symlink_metadata(&cfg).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(pub_val["theme"]["colors"]["accent"], "#FF00AA");
    assert_eq!(pub_val["gemini"]["api_key_masked"], "AIza...7890");
    assert!(!serde_json::to_string(&pub_val)
        .unwrap()
        .contains("AIzaSyTestKey12345678901234567890"));

    let (prov, model, ep) = mgr.resolve_tier(Some("fast"));
    assert_eq!(prov, "lan");
    assert_eq!(model, "qwen2.5-vl");
    assert_eq!(ep.unwrap().base_url, "http://192.168.1.50:8080/v1");

    assert!(mgr
        .apply_update(&json!({"endpoints": [{"id": "bad", "base_url": "http://169.254.169.254/v1"}]}))
        .is_err());
}

#[test]
fn test_audit_recursive_redaction_and_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let audit = AuditLogger::new(Some(tmp.path().join("audit"))).unwrap();
    let log_path = audit
        .log(
            "debug",
            &json!({
                "nested": {
                    "api_key": "super-secret",
                    "Authorization": "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
                    "list": [{"client_secret": "hidden-secret"}]
                },
                "msg": "Bad key AIzaSyD12345678901234567890abcdef and sk-proj12345678901234567890xyz",
                "safe": "visible-ok"
            }),
            false,
        )
        .unwrap();

    let text = std::fs::read_to_string(&log_path).unwrap();
    for secret in [
        "super-secret",
        "hidden-secret",
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
        "AIzaSyD12345678901234567890abcdef",
        "sk-proj12345678901234567890xyz",
    ] {
        assert!(!text.contains(secret), "leaked {secret}");
    }
    assert!(text.contains("visible-ok"));
    #[cfg(unix)]
    assert_eq!(
        std::fs::symlink_metadata(&log_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn test_safety_gatekeeper_and_dotenv_resolution() {
    let gk = SafetyGatekeeper::new();
    let vault = ActiveWindowInfo {
        title: "Unlock 1Password".to_string(),
        app_class: "1password".to_string(),
        ..Default::default()
    };
    assert_eq!(gk.evaluate("type", &json!({"text": "pw"}), Some(&vault)).action, "yield");

    let term = ActiveWindowInfo {
        title: "PowerShell".to_string(),
        app_class: "WindowsTerminal.exe".to_string(),
        ..Default::default()
    };
    assert_eq!(
        gk.evaluate("type", &json!({"text": "Remove-Item C:\\x -Recurse -Force"}), Some(&term))
            .action,
        "confirm"
    );

    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(".env"), "export GEMINI_API_KEY=\"dot-key-123\"\n").unwrap();
    let (k, src) = resolve_api_key(Some("explicit-k"), Some(tmp.path()), false);
    assert_eq!(k.as_deref(), Some("explicit-k"));
    assert_eq!(src, "flag");
}


#[test]
fn webhook_url_validation_and_masking() {
    use acu_proto::url_guard::{mask_webhook_url, validate_webhook_url};

    let gchat = "https://chat.googleapis.com/v1/spaces/AAA/messages?key=AIzaSecret&token=TokVal";
    assert_eq!(validate_webhook_url(gchat).unwrap(), gchat);
    let masked = mask_webhook_url(gchat);
    assert!(!masked.contains("AIzaSecret"));
    assert!(!masked.contains("TokVal"));
    assert!(masked.contains("key=<REDACTED>"));
    assert!(masked.contains("token=<REDACTED>"));

    // Loopback HTTP allowed for local tests
    assert!(validate_webhook_url("http://127.0.0.1:9999/hook?t=1").is_ok());
    assert!(validate_webhook_url("http://localhost:8080/hook").is_ok());

    // Non-loopback HTTP, metadata IPs, embedded creds, fragments rejected
    assert!(validate_webhook_url("http://example.com/hook").is_err());
    assert!(validate_webhook_url("https://169.254.169.254/latest/meta-data").is_err());
    assert!(validate_webhook_url("https://user:pass@example.com/hook").is_err());
    assert!(validate_webhook_url("https://example.com/hook#frag").is_err());
    assert!(validate_webhook_url("ftp://example.com/hook").is_err());
}

#[test]
fn enterprise_settings_masking_and_skill_slugs() {
    use acu_proto::skills::validate_skill_slug;

    let tmp = tempfile::tempdir().unwrap();
    let mgr = SettingsManager::new(Some(tmp.path().join("settings.json")));
    let pub_val = mgr
        .apply_update(&json!({
            "approvals": {
                "timeout_s": 90,
                "callback_base_url": "https://omarchy.tailnet.ts.net",
                "channels": [{
                    "id": "gchat-1",
                    "name": "Ops Chat",
                    "kind": "google_chat",
                    "webhook_url": "https://chat.googleapis.com/v1/spaces/X/messages?key=ksecret&token=tsecret",
                    "enabled": true
                }]
            },
            "workers": [{
                "id": "devkit",
                "name": "Dev Kit Hyper-V",
                "kind": "hyperv_vm",
                "url": "https://devkit-hyperv.tailnet.ts.net/mcp",
                "token": "super-secret-worker-token",
                "is_default_virtual": true,
                "enabled": true
            }],
            "mcp_http": {
                "bind": "127.0.0.1:8787",
                "token": "super-secret-mcp-token",
                "allowed_origins": ["https://omarchy.tailnet.ts.net"]
            }
        }))
        .unwrap();

    let rendered = pub_val.to_string();
    assert!(!rendered.contains("ksecret"));
    assert!(!rendered.contains("tsecret"));
    assert!(!rendered.contains("super-secret-worker-token"));
    assert!(!rendered.contains("super-secret-mcp-token"));
    assert_eq!(pub_val["approvals"]["timeout_s"], 90);
    assert_eq!(pub_val["workers"][0]["has_token"], true);
    assert_eq!(pub_val["mcp_http"]["has_token"], true);

    assert_eq!(mgr.get_default_virtual_worker().unwrap().id, "devkit");
    assert_eq!(mgr.get_mcp_http_config().bind, "127.0.0.1:8787");

    // Reject path traversal & invalid skill slugs
    assert_eq!(validate_skill_slug("Open-Report_1").unwrap(), "open-report_1");
    assert!(validate_skill_slug("../escape").is_err());
    assert!(validate_skill_slug("a/b").is_err());
    assert!(validate_skill_slug("").is_err());
}
