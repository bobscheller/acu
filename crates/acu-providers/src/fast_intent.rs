//! Zero-latency local fast-path intent router for unambiguous OS and input commands.
//!
//! Matches strictly anchored single-step intents (workspace switching, single key presses,
//! clipboard shortcuts, directional scrolling, and quoted typing) so callers can execute
//! them in `< 15 ms` without a screenshot or cloud LLM round-trip while still enforcing
//! `SafetyGatekeeper`, confirmation prompts, and audit logging.

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct FastIntent {
    pub action: String,
    pub args: Value,
    pub summary: String,
}

static WORKSPACE_NUM_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)^(?:please\s+)?(?:(?:switch|go|move|jump)\s+)?(?:to\s+)?(?:virtual\s+desktop|workspace|desktop)\s+([1-9]|10)\.?$",
    )
    .unwrap()
});

static WINDOWS_VD_STEP_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)^(?:please\s+)?(?:(?:switch|go|move|jump)\s+(?:to\s+)?)?(next|previous|prev)\s+(?:virtual\s+desktop|workspace)\.?$",
    )
    .unwrap()
});

static PRESS_KEY_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)^(?:please\s+)?(?:press|hit|tap)\s+(escape|esc|enter|return|tab|space|spacebar|backspace|page\s*down|pagedown|page\s*up|pageup|home|end|up|down|left|right)\.?$",
    )
    .unwrap()
});

static CLIPBOARD_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^(?:please\s+)?(copy|paste|cut|undo|redo|select\s+all)\.?$").unwrap()
});

static SCROLL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)^(?:please\s+)?scroll\s+(down|up|left|right)(?:\s+(a\s+little|a\s+lot|fast|more))?\.?$",
    )
    .unwrap()
});

static TYPE_QUOTED_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?i)^(?:please\s+)?type(?:\s+the\s+text)?\s+(?:"([^"\r\n]+)"|'([^'\r\n]+)')(\s+and\s+press\s+enter)?\.?$"#,
    )
    .unwrap()
});

/// Attempt to parse an unambiguous, single-step local desktop intent.
///
/// Returns `None` for any ambiguous, multi-step, or visually grounded UI instruction
/// so it falls straight through to the vision LLM.
pub fn match_fast_intent(goal: &str, platform_name: &str) -> Option<FastIntent> {
    let text = goal.trim();
    if text.is_empty() || text.len() > 256 {
        return None;
    }

    let plat = platform_name.trim().to_ascii_lowercase();
    let is_windows = plat.contains("windows");
    let is_macos = plat.contains("macos") || plat.contains("darwin");

    // 1. Numbered virtual desktop / workspace (1..10)
    // Note: Do NOT map Win+1..9 on Windows because that launches pinned taskbar apps.
    if let Some(caps) = WORKSPACE_NUM_RE.captures(text) {
        let num: u32 = caps.get(1)?.as_str().parse().ok()?;
        let key_digit = if num == 10 {
            "0".to_string()
        } else {
            num.to_string()
        };
        if is_windows {
            return None;
        }
        if is_macos {
            if num == 10 {
                return None;
            }
            let keys = vec!["ctrl".to_string(), key_digit];
            let intent = format!("Switch to desktop {num}");
            return Some(FastIntent {
                action: "hotkey".to_string(),
                args: json!({ "keys": keys, "intent": intent }),
                summary: format!("Switched to desktop {num}."),
            });
        }
        // Hyprland / Linux (Omarchy binds Super+1..9 and Super+0 for workspace 10).
        let keys = vec!["super".to_string(), key_digit];
        let intent = format!("Switch to virtual desktop {num}");
        return Some(FastIntent {
            action: "hotkey".to_string(),
            args: json!({ "keys": keys, "intent": intent }),
            summary: format!("Switched to virtual desktop {num}."),
        });
    }

    // 2. Next / previous virtual desktop on Windows (Ctrl+Win+Right / Ctrl+Win+Left)
    if is_windows {
        if let Some(caps) = WINDOWS_VD_STEP_RE.captures(text) {
            let dir = caps.get(1)?.as_str().to_ascii_lowercase();
            let arrow = if dir == "next" { "right" } else { "left" };
            let label = if dir == "next" { "next" } else { "previous" };
            return Some(FastIntent {
                action: "hotkey".to_string(),
                args: json!({
                    "keys": ["ctrl", "super", arrow],
                    "intent": format!("Switch to {label} virtual desktop"),
                }),
                summary: format!("Switched to {label} virtual desktop."),
            });
        }
    }

    // 3. Single key press
    if let Some(caps) = PRESS_KEY_RE.captures(text) {
        let raw_key = caps
            .get(1)?
            .as_str()
            .to_ascii_lowercase()
            .replace(' ', "");
        let canonical = match raw_key.as_str() {
            "esc" | "escape" => "escape",
            "enter" | "return" => "enter",
            "tab" => "tab",
            "space" | "spacebar" => "space",
            "backspace" => "backspace",
            "pagedown" => "pagedown",
            "pageup" => "pageup",
            "home" => "home",
            "end" => "end",
            "up" => "up",
            "down" => "down",
            "left" => "left",
            "right" => "right",
            _ => return None,
        };
        return Some(FastIntent {
            action: "press_key".to_string(),
            args: json!({
                "key": canonical,
                "intent": format!("Press {canonical}"),
            }),
            summary: format!("Pressed {canonical}."),
        });
    }

    // 4. Standard clipboard / undo / select-all shortcuts
    if let Some(caps) = CLIPBOARD_RE.captures(text) {
        let cmd = caps.get(1)?.as_str().to_ascii_lowercase();
        let norm_cmd = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
        let primary_mod = if is_macos { "cmd" } else { "ctrl" };
        let (keys, summary) = match norm_cmd.as_str() {
            "copy" => (vec![primary_mod, "c"], "Copied selection."),
            "paste" => (vec![primary_mod, "v"], "Pasted clipboard."),
            "cut" => (vec![primary_mod, "x"], "Cut selection."),
            "undo" => (vec![primary_mod, "z"], "Undid last action."),
            "redo" => (vec![primary_mod, "shift", "z"], "Redid action."),
            "select all" => (vec![primary_mod, "a"], "Selected all."),
            _ => return None,
        };
        return Some(FastIntent {
            action: "hotkey".to_string(),
            args: json!({ "keys": keys, "intent": summary }),
            summary: summary.to_string(),
        });
    }

    // 5. Unqualified directional scroll
    if let Some(caps) = SCROLL_RE.captures(text) {
        let dir = caps.get(1)?.as_str().to_ascii_lowercase();
        let modifier = caps
            .get(2)
            .map(|m| m.as_str().to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" "));
        let mag = match modifier.as_deref() {
            Some("a little") => 220,
            Some("a lot") | Some("fast") | Some("more") => 700,
            _ => 420,
        };
        return Some(FastIntent {
            action: "scroll".to_string(),
            args: json!({
                "x": 500,
                "y": 500,
                "direction": dir,
                "magnitude_in_pixels": mag,
                "intent": format!("Scroll {dir}"),
            }),
            summary: format!("Scrolled {dir}."),
        });
    }

    // 6. Direct quoted typing (e.g. `type "hello"` or `type 'ls' and press enter`)
    if let Some(caps) = TYPE_QUOTED_RE.captures(text) {
        let typed = caps
            .get(1)
            .or_else(|| caps.get(2))?
            .as_str();
        if typed.is_empty() {
            return None;
        }
        let press_enter = caps.get(3).is_some();
        let summary = if press_enter {
            format!("Typed text and pressed Enter.")
        } else {
            format!("Typed text.")
        };
        return Some(FastIntent {
            action: "type".to_string(),
            args: json!({
                "text": typed,
                "press_enter": press_enter,
                "intent": summary,
            }),
            summary,
        });
    }

    None
}
