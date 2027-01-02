//! "Show-It-Once" skill compiler (`workflow.acu.json` + Antigravity `SKILL.md`) and
//! hybrid deterministic replay engine with vision fallback on UI drift.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use acu_proto::config::{ensure_private_dir, get_audit_dir, open_private_file};
use acu_proto::safety::SafetyGatekeeper;
use acu_proto::skills::{validate_skill_slug, CompiledSkill, SkillStep, TraceEntry};
use acu_proto::PlatformBackend;
use anyhow::Result;
use chrono::Utc;
use serde_json::Value;

use crate::recorder::{anchor_delta, extract_anchor_16x16};
use crate::runner::{ComputerUseRunner, RunOptions};

/// Default anchor drift threshold (0..255 mean abs luma difference).
pub const ANCHOR_DRIFT_THRESHOLD: f64 = 18.0;

/// Directory for compiled skills (`~/.local/state/acu/skills/` on Linux).
pub fn get_skills_dir() -> PathBuf {
    get_audit_dir()
        .parent()
        .map(|p| p.join("skills"))
        .unwrap_or_else(|| get_audit_dir().join("skills"))
}

/// Compile a raw `TraceEntry` list into a clean, parameterized `CompiledSkill`.
/// Strips redacted sensitive steps, redundant `move` / `wait` / `take_screenshot` noise,
/// and substitutes `param_values` (e.g. `("https://example.com", "target_url")`) into `{{var}}`.
pub fn compile_trace_to_skill(
    entries: &[TraceEntry],
    slug: &str,
    description: &str,
    param_replacements: &[(String, String)],
) -> Result<CompiledSkill> {
    let clean_slug = validate_skill_slug(slug)?;
    let mut steps = Vec::new();
    let mut used_params = Vec::new();

    for entry in entries {
        if entry.redacted {
            continue;
        }
        if matches!(
            entry.action.as_str(),
            "move" | "wait" | "take_screenshot" | "sensitive_step_redacted"
                | "sensitive_window_skipped" | "focus_window"
        ) {
            continue;
        }
        let mut args = entry.args.clone();
        for (literal, var_name) in param_replacements {
            if !literal.is_empty() && substitute_literal(&mut args, literal, &format!("{{{{{var_name}}}}}")) {
                if !used_params.contains(var_name) {
                    used_params.push(var_name.clone());
                }
            }
        }
        let fallback_goal = if !entry.intent.trim().is_empty() {
            entry.intent.clone()
        } else {
            format!("Perform {} action", entry.action)
        };
        steps.push(SkillStep {
            action: entry.action.clone(),
            args,
            expected_app_class: entry.app_class.clone(),
            expected_title_contains: entry.window_title.chars().take(48).collect(),
            anchor_luma_16x16: entry.anchor_luma_16x16.clone(),
            fallback_goal,
        });
    }

    Ok(CompiledSkill {
        slug: clean_slug.clone(),
        name: clean_slug.replace(['-', '_'], " "),
        description: description.trim().to_string(),
        parameters: used_params,
        steps,
        created_at: Utc::now().to_rfc3339(),
    })
}

fn substitute_literal(val: &mut Value, literal: &str, placeholder: &str) -> bool {
    match val {
        Value::String(s) => {
            if s.contains(literal) {
                *s = s.replace(literal, placeholder);
                true
            } else {
                false
            }
        }
        Value::Array(items) => {
            let mut changed = false;
            for it in items {
                changed |= substitute_literal(it, literal, placeholder);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for (_, v) in map.iter_mut() {
                changed |= substitute_literal(v, literal, placeholder);
            }
            changed
        }
        _ => false,
    }
}

/// Apply runtime `{{var}}` substitutions to a JSON value.
pub fn apply_vars(val: &Value, vars: &HashMap<String, String>) -> Value {
    match val {
        Value::String(s) => {
            let mut out = s.clone();
            for (k, v) in vars {
                out = out.replace(&format!("{{{{{k}}}}}"), v);
            }
            Value::String(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|i| apply_vars(i, vars)).collect()),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), apply_vars(v, vars));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Save a `CompiledSkill` to `<skills_dir>/<slug>/workflow.acu.json` and optionally emit
/// an Antigravity `SKILL.md` wrapper under `agy_skill_dir`.
pub fn save_compiled_skill(
    skill: &CompiledSkill,
    skills_root: Option<&Path>,
    agy_skill_root: Option<&Path>,
) -> Result<(PathBuf, Option<PathBuf>)> {
    let root = skills_root
        .map(Path::to_path_buf)
        .unwrap_or_else(get_skills_dir);
    let skill_dir = ensure_private_dir(&root.join(&skill.slug))?;
    let wf_path = skill_dir.join("workflow.acu.json");
    let mut f = open_private_file(&wf_path, true, false)?;
    f.write_all(serde_json::to_string_pretty(skill)?.as_bytes())?;
    f.write_all(b"\n")?;

    let md_path = if let Some(agy_root) = agy_skill_root {
        let dir = agy_root.join(&skill.slug);
        std::fs::create_dir_all(&dir)?;
        let p = dir.join("SKILL.md");
        let params_doc = if skill.parameters.is_empty() {
            "None".to_string()
        } else {
            skill
                .parameters
                .iter()
                .map(|k| format!("--var {k}=<value>"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let content = format!(
            "---\nname: {}\ndescription: {}\n---\n\n# {}\n\nCompiled deterministic ACU workflow with automatic vision fallback on UI drift.\n\n## Run\n\n```bash\nacu skill run {} {}\n```\n\nSteps: {}\n",
            skill.slug,
            skill.description.replace('\n', " "),
            skill.name,
            skill.slug,
            params_doc,
            skill.steps.len()
        );
        std::fs::write(&p, content)?;
        Some(p)
    } else {
        None
    };

    Ok((wf_path, md_path))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayReport {
    pub deterministic_steps: usize,
    pub vision_fallback_steps: usize,
    pub stopped_reason: Option<String>,
}

/// Replay a `CompiledSkill` deterministically with `SafetyGatekeeper` and automatic
/// `ComputerUseRunner` vision fallback when an active window or visual anchor drifts.
pub async fn replay_skill(
    skill: &CompiledSkill,
    vars: &HashMap<String, String>,
    backend: &dyn PlatformBackend,
    fallback_runner: Option<&ComputerUseRunner>,
    display_id: &str,
) -> Result<ReplayReport> {
    let gatekeeper = SafetyGatekeeper::new();
    let display = backend.resolve_display(display_id).await?;
    let mut deterministic_steps = 0usize;
    let mut vision_fallback_steps = 0usize;

    for step in &skill.steps {
        let active_win = backend.get_active_window().await.ok();
        let resolved_args = apply_vars(&step.args, vars);
        let verdict = gatekeeper.evaluate(&step.action, &resolved_args, active_win.as_ref());
        if verdict.action == "yield" || verdict.action == "block" {
            return Ok(ReplayReport {
                deterministic_steps,
                vision_fallback_steps,
                stopped_reason: Some(format!("Safety {}: {}", verdict.action, verdict.reason)),
            });
        }

        let mut drifted = false;
        if !step.expected_app_class.is_empty() {
            let actual = active_win
                .as_ref()
                .map(|w| w.app_class.to_ascii_lowercase())
                .unwrap_or_default();
            if !actual.contains(&step.expected_app_class.to_ascii_lowercase()) {
                drifted = true;
            }
        }

        if !drifted {
            if let (Some(expected_anchor), Some(nx), Some(ny)) = (
                step.anchor_luma_16x16.as_deref(),
                resolved_args.get("x").and_then(Value::as_f64),
                resolved_args.get("y").and_then(Value::as_f64),
            ) {
                if let Ok(frame) = backend.capture_frame(&display.name, 1024, "jpeg", 72, true).await {
                    if let Some(cur_anchor) = extract_anchor_16x16(&frame.data, nx, ny) {
                        if let Some(delta) = anchor_delta(expected_anchor, &cur_anchor) {
                            if delta >= ANCHOR_DRIFT_THRESHOLD {
                                drifted = true;
                            }
                        }
                    }
                }
            }
        }

        if drifted {
            let Some(runner) = fallback_runner else {
                return Ok(ReplayReport {
                    deterministic_steps,
                    vision_fallback_steps,
                    stopped_reason: Some(format!(
                        "UI drift detected on step {:?} (no vision fallback runner configured).",
                        step.fallback_goal
                    )),
                });
            };
            let goal = match apply_vars(&Value::String(step.fallback_goal.clone()), vars) {
                Value::String(s) => s,
                _ => step.fallback_goal.clone(),
            };
            let res = runner
                .execute(
                    &goal,
                    RunOptions {
                        mode: "execute".to_string(),
                        model_tier_or_id: "fast".to_string(),
                        display_id: display_id.to_string(),
                        max_steps: 5,
                        ..Default::default()
                    },
                )
                .await;
            vision_fallback_steps += 1;
            if res.status != "completed" {
                return Ok(ReplayReport {
                    deterministic_steps,
                    vision_fallback_steps,
                    stopped_reason: Some(format!(
                        "Vision fallback ended with {}: {}",
                        res.status, res.summary
                    )),
                });
            }
            continue;
        }

        backend.actuate(&step.action, &resolved_args, &display).await?;
        deterministic_steps += 1;
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    Ok(ReplayReport {
        deterministic_steps,
        vision_fallback_steps,
        stopped_reason: None,
    })
}
