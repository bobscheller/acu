//! Shared Gemini 4 Computer Use and Gemini 4 Live JSON tool declarations.

use serde_json::{json, Value};

pub fn yield_to_user_tool() -> Value {
    json!({
        "type": "function",
        "name": "yield_to_user",
        "description": "Pause automation and yield control to the human user for CAPTCHAs, 2FA, login credentials, OS elevation prompts, or insurmountable UI obstacles.",
        "parameters": {
            "type": "object",
            "properties": {
                "reason": { "type": "string", "description": "Why human control is needed." },
                "category": {
                    "type": "string",
                    "enum": [
                        "captcha",
                        "auth_2fa",
                        "credential",
                        "destructive_approval",
                        "ambiguous",
                        "blocked"
                    ]
                }
            },
            "required": ["reason", "category"]
        }
    })
}

pub fn annotate_screen_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "annotations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "kind": {
                            "type": "string",
                            "enum": [
                                "highlight_box",
                                "arrow",
                                "callout",
                                "pulse_ring",
                                "step_badge"
                            ]
                        },
                        "x": { "type": "integer" },
                        "y": { "type": "integer" },
                        "width": { "type": "integer" },
                        "height": { "type": "integer" },
                        "to_x": { "type": "integer" },
                        "to_y": { "type": "integer" },
                        "label": { "type": "string" },
                        "color_role": { "type": "string" },
                        "ttl_ms": { "type": "integer" }
                    },
                    "required": ["kind", "x", "y"]
                }
            },
            "clear_existing": { "type": "boolean" },
            "ttl_ms": { "type": "integer" }
        },
        "required": ["annotations"]
    })
}

pub fn annotate_screen_tool() -> Value {
    json!({
        "type": "function",
        "name": "annotate_screen",
        "description": "Draw visual highlights, arrows, or callout badges on the user's screen without seizing mouse or keyboard input.",
        "parameters": annotate_screen_parameters()
    })
}

pub fn build_computer_use_tools(enable_prompt_injection_detection: bool) -> Vec<Value> {
    vec![
        json!({
            "type": "computer_use",
            "environment": "desktop",
            "enable_prompt_injection_detection": enable_prompt_injection_detection
        }),
        yield_to_user_tool(),
        annotate_screen_tool(),
    ]
}

/// Build `NON_BLOCKING` function declarations formatted for Gemini 4 Live WebSocket `setup.tools`.
pub fn build_live_tools() -> Vec<Value> {
    vec![json!({
        "functionDeclarations": [
            {
                "name": "dispatch_desktop_goal",
                "description": "Run or redirect an autonomous desktop Computer Use task or visual Guidance annotation pass. Automatically cancels any active desktop goal before starting the new one.",
                "behavior": "NON_BLOCKING",
                "parameters_json_schema": {
                    "type": "object",
                    "properties": {
                        "goal": {
                            "type": "string",
                            "description": "Natural-language description of what to accomplish or explain on the desktop."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["execute", "guide"],
                            "description": "Use 'execute' to control mouse/keyboard, or 'guide' for overlay annotations only."
                        },
                        "model_tier": {
                            "type": "string",
                            "enum": ["fast", "balanced", "reasoning"],
                            "description": "Speed vs reasoning tier for the Computer Use execution plane."
                        }
                    },
                    "required": ["goal"]
                }
            },
            {
                "name": "annotate_screen",
                "description": "Immediately draw crisp visual overlay highlights, arrows, callouts, pulse rings, or numbered step badges on the user's screen (0..999 normalized coordinates).",
                "behavior": "NON_BLOCKING",
                "parameters_json_schema": annotate_screen_parameters()
            },
            {
                "name": "stop_desktop_goal",
                "description": "Immediately abort active desktop mouse/keyboard actuation and release all inputs.",
                "behavior": "NON_BLOCKING",
                "parameters_json_schema": {
                    "type": "object",
                    "properties": {
                        "reason": {
                            "type": "string",
                            "description": "Short reason why desktop actuation is stopping."
                        }
                    },
                    "required": ["reason"]
                }
            },
            {
                "name": "quick_hotkey",
                "description": "Execute a deterministic OS or window-manager keyboard shortcut immediately without waiting for a screenshot turn (gated by SafetyGatekeeper). Use for simple shortcuts like switching workspaces (['super', '4']), copy/paste (['ctrl', 'c']), or ['escape'].",
                "behavior": "NON_BLOCKING",
                "parameters_json_schema": {
                    "type": "object",
                    "properties": {
                        "keys": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Ordered key names to press together, e.g. ['super', '4'] or ['ctrl', 't']."
                        },
                        "reason": {
                            "type": "string",
                            "description": "Short human-readable intent for the shortcut."
                        }
                    },
                    "required": ["keys"]
                }
            }
        ]
    })]
}
