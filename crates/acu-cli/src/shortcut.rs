//! Omarchy Hyprland global shortcut management with strict injection guards.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};

pub const SHORTCUT_MARKER: &str = "-- acu-shortcut";

static KEY_CHORD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Za-z0-9_+ -]{1,64}$").expect("valid key regex"));

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

pub fn find_acu_command() -> String {
    if let Some(p) = find_in_path("acu") {
        return p.display().to_string();
    }
    if let Ok(exe) = env::current_exe() {
        return exe.display().to_string();
    }
    "acu".to_string()
}

fn default_bindings_path() -> PathBuf {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("hypr").join("bindings.lua")
}

/// Validate a Hyprland keybinding chord specification against Lua/shell injection.
pub fn validate_key_spec(key: &str) -> Result<()> {
    if !KEY_CHORD_RE.is_match(key) {
        bail!("Invalid Hyprland keybinding spec: {key:?}");
    }
    Ok(())
}

/// Reject characters that could break out of a Lua double-quoted string or inject commands.
pub fn validate_acu_command_path(acu_cmd: &str) -> Result<()> {
    if acu_cmd
        .chars()
        .any(|ch| matches!(ch, '"' | '\'' | '\\' | '\n' | '\r'))
    {
        bail!("Unsafe characters in acu executable path: {acu_cmd:?}");
    }
    Ok(())
}

/// Inspect, install, or remove the Omarchy Hyprland global toggle binding cleanly.
pub fn manage_hypr_shortcut(
    action: &str,
    key: &str,
    bindings_path: Option<&Path>,
    reload_hypr: bool,
) -> Result<Value> {
    let cmd = find_acu_command();
    manage_hypr_shortcut_with_cmd(action, key, bindings_path, reload_hypr, &cmd)
}

/// Variant of [`manage_hypr_shortcut`] accepting an explicit executable path (used by tests).
pub fn manage_hypr_shortcut_with_cmd(
    action: &str,
    key: &str,
    bindings_path: Option<&Path>,
    reload_hypr: bool,
    acu_cmd: &str,
) -> Result<Value> {
    let target = bindings_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_bindings_path);

    let existing = if target.is_file() {
        fs::read_to_string(&target)
            .with_context(|| format!("reading {}", target.display()))?
    } else {
        String::new()
    };

    let lines: Vec<&str> = existing.lines().collect();
    let installed_lines: Vec<String> = lines
        .iter()
        .filter(|ln| ln.contains(SHORTCUT_MARKER))
        .map(|ln| (*ln).to_string())
        .collect();

    if action == "status" {
        return Ok(json!({
            "installed": !installed_lines.is_empty(),
            "bindings_path": target.display().to_string(),
            "lines": installed_lines,
        }));
    }

    if action != "install" && action != "remove" {
        bail!("Unsupported shortcut action: {action:?}");
    }

    // Validate before touching the filesystem or creating a backup.
    if action == "install" {
        validate_key_spec(key)?;
        validate_acu_command_path(acu_cmd)?;
    }

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }

    if target.is_file() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("bindings.lua");
        let backup = target.with_file_name(format!("{name}.bak.{ts}"));
        fs::write(&backup, &existing)
            .with_context(|| format!("writing backup {}", backup.display()))?;
    }

    let mut cleaned: Vec<String> = lines
        .iter()
        .filter(|ln| !ln.contains(SHORTCUT_MARKER))
        .map(|ln| (*ln).to_string())
        .collect();

    if action == "install" {
        cleaned.push(format!(
            "o.bind(\"{key}\", \"Antigravity Computer Use\", \"{acu_cmd} toggle\") {SHORTCUT_MARKER}"
        ));
    }

    let joined = cleaned.join("\n");
    let new_text = format!("{}\n", joined.trim_end());
    fs::write(&target, new_text)
        .with_context(|| format!("writing {}", target.display()))?;

    let mut config_errors = String::new();
    if reload_hypr && env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        let _ = Command::new("hyprctl").arg("reload").output();
        if let Ok(err_res) = Command::new("hyprctl").arg("configerrors").output() {
            config_errors = String::from_utf8_lossy(&err_res.stdout).trim().to_string();
        }
    }

    Ok(json!({
        "installed": action == "install",
        "bindings_path": target.display().to_string(),
        "key": if action == "install" { Value::String(key.to_string()) } else { Value::Null },
        "config_errors": config_errors,
    }))
}
