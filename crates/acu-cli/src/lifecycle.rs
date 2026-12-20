//! Systemd-aware single-instance lifecycle manager for `acu-daemon` and `acu-hud`.

use std::env;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use acu_proto::config::{get_audit_dir, get_lock_dir, get_socket_path, FileLock};
use acu_proto::ipc::send_ipc_request;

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

fn project_root() -> Option<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

/// Locate the compiled `acu-hud` binary across local build trees, `/usr/bin`, or `PATH`.
pub fn find_hud_binary() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "acu-hud.exe"
    } else {
        "acu-hud"
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = project_root() {
        candidates.push(root.join("build").join(exe_name));
        candidates.push(root.join("build").join("hud_cmake").join(exe_name));
        candidates.push(root.join("build-hud").join(exe_name));
        candidates.push(root.join("build-hud").join("Release").join(exe_name));
        candidates.push(
            root.join("build-hud")
                .join("acu-hud.app")
                .join("Contents")
                .join("MacOS")
                .join("acu-hud"),
        );
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(exe_name));
        }
    }
    #[cfg(unix)]
    candidates.push(PathBuf::from("/usr/bin/acu-hud"));

    for candidate in candidates {
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    find_in_path(exe_name)
}

/// Locate the `acu-daemon` binary next to current exe, `/usr/bin/acu-daemon`, or `build/acu-daemon`.
pub fn find_daemon_binary() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "acu-daemon.exe"
    } else {
        "acu-daemon"
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(exe_name));
        }
    }
    #[cfg(unix)]
    candidates.push(PathBuf::from("/usr/bin/acu-daemon"));
    if let Some(root) = project_root() {
        candidates.push(root.join("build").join(exe_name));
    }

    for candidate in candidates {
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    find_in_path(exe_name)
}

/// Returns `true` on Linux when `ACU_SOCKET_PATH` is unset and `systemctl --user cat acu-daemon.service` succeeds.
pub fn is_systemd_managed() -> bool {
    #[cfg(target_os = "linux")]
    {
        let sock_override = env::var_os("ACU_SOCKET_PATH")
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        if sock_override {
            return false;
        }
        Command::new("systemctl")
            .args(["--user", "cat", "acu-daemon.service"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

async fn acquire_launcher_lock() -> Result<FileLock> {
    let lock_path = get_lock_dir().join("launcher.lock");
    tokio::task::spawn_blocking(move || FileLock::acquire(&lock_path, false))
        .await
        .context("joining launcher lock task")?
}

fn spawn_detached(mut cmd: Command, log_path: &Path) -> Result<()> {
    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("opening log file {}", log_path.display()))?;
    let log_err = log_file
        .try_clone()
        .with_context(|| format!("cloning log file {}", log_path.display()))?;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));

    if let Some(root) = project_root() {
        if root.join("Cargo.toml").is_file() {
            cmd.current_dir(root);
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Start a new session so the daemon/HUD survives CLI exit.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | DETACHED_PROCESS so background daemon/HUD never spawn consoles.
        cmd.creation_flags(0x0800_0000 | 0x0000_0008);
    }

    cmd.spawn()
        .with_context(|| format!("spawning detached process {cmd:?}"))?;
    Ok(())
}

async fn wait_for_daemon(sock: &Path, max_wait: Duration) -> Option<Value> {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if let Ok(st) =
            send_ipc_request("core.status", None, Some(sock), Duration::from_millis(400)).await
        {
            return Some(st);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    None
}

async fn wait_for_hud(sock: &Path, max_wait: Duration) -> Option<Value> {
    let deadline = Instant::now() + max_wait;
    let mut last = None;
    while Instant::now() < deadline {
        if let Ok(st) =
            send_ipc_request("core.status", None, Some(sock), Duration::from_millis(400)).await
        {
            let hud_clients = st
                .get("hud_clients")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            last = Some(st);
            if hud_clients > 0 {
                return last;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    last
}

async fn ensure_daemon_and_hud_locked(start_hud: bool, hidden_hud: bool) -> Result<Value> {
    let sock = get_socket_path();
    let log_dir = get_audit_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(get_audit_dir);
    let _ = fs::create_dir_all(&log_dir);

    let systemd = is_systemd_managed();
    let mut started_daemon = false;
    let mut started_hud = false;

    let mut status =
        send_ipc_request("core.status", None, Some(&sock), Duration::from_millis(600))
            .await
            .ok();

    if systemd {
        if status.is_none() {
            let out = Command::new("systemctl")
                .args(["--user", "start", "acu-daemon.service"])
                .output()
                .context("running systemctl --user start acu-daemon.service")?;
            if !out.status.success() {
                bail!(
                    "systemctl --user start acu-daemon.service failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            started_daemon = true;
            status = wait_for_daemon(&sock, Duration::from_millis(3000)).await;
            if status.is_none() {
                bail!("acu-daemon.service failed to start on {}", sock.display());
            }
        }

        let hud_clients = status
            .as_ref()
            .and_then(|s| s.get("hud_clients"))
            .and_then(Value::as_u64)
            .unwrap_or(0);

        if start_hud && !hidden_hud && hud_clients == 0 {
            let out = Command::new("systemctl")
                .args(["--user", "start", "acu-hud.service"])
                .output()
                .context("running systemctl --user start acu-hud.service")?;
            if !out.status.success() {
                bail!(
                    "systemctl --user start acu-hud.service failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            started_hud = true;
            if let Some(st) = wait_for_hud(&sock, Duration::from_millis(3500)).await {
                status = Some(st);
            }
        }

        return Ok(json!({
            "started_daemon": started_daemon,
            "started_hud": started_hud,
            "systemd": true,
            "status": status.unwrap_or_else(|| json!({})),
        }));
    }

    if status.is_none() {
        let cmd = if let Some(bin) = find_daemon_binary() {
            Command::new(bin)
        } else {
            let mut c = Command::new(env::current_exe().context("locating current exe")?);
            c.arg("daemon");
            c
        };
        spawn_detached(cmd, &log_dir.join("daemon.log"))?;
        started_daemon = true;
        status = wait_for_daemon(&sock, Duration::from_millis(2500)).await;
        if status.is_none() {
            bail!("acu-daemon failed to start on {}", sock.display());
        }
    }

    let hud_clients = status
        .as_ref()
        .and_then(|s| s.get("hud_clients"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    if start_hud && hud_clients == 0 {
        let Some(hud_bin) = find_hud_binary() else {
            bail!("acu-hud binary not found. Run ./bin/build first.");
        };
        let mut cmd = Command::new(hud_bin);
        if hidden_hud {
            cmd.arg("--hidden");
        }
        spawn_detached(cmd, &log_dir.join("hud.log"))?;
        started_hud = true;
        if let Some(st) = wait_for_hud(&sock, Duration::from_millis(3000)).await {
            status = Some(st);
        }
    }

    Ok(json!({
        "started_daemon": started_daemon,
        "started_hud": started_hud,
        "systemd": false,
        "status": status.unwrap_or_else(|| json!({})),
    }))
}

/// Ensure `acu-daemon` (and optionally `acu-hud`) are running as singletons.
pub async fn ensure_daemon_and_hud(start_hud: bool, hidden_hud: bool) -> Result<Value> {
    let _lock = acquire_launcher_lock().await?;
    ensure_daemon_and_hud_locked(start_hud, hidden_hud).await
}

#[cfg(unix)]
fn terminate_matching_user_procs(pattern: &str) {
    let uid = unsafe { libc::getuid() };
    let Ok(out) = Command::new("pgrep")
        .args(["-u", &uid.to_string(), "-f", pattern])
        .output()
    else {
        return;
    };
    let my_pid = std::process::id();
    for tok in String::from_utf8_lossy(&out.stdout).split_whitespace() {
        if let Ok(pid) = tok.parse::<u32>() {
            if pid != my_pid {
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGTERM);
                }
            }
        }
    }
}

#[cfg(windows)]
fn terminate_matching_user_procs(pattern: &str) {
    use std::os::windows::process::CommandExt;
    let image = if pattern.contains("acu-hud") {
        "acu-hud.exe"
    } else if pattern.contains("acu-daemon") {
        "acu-daemon.exe"
    } else {
        return;
    };
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", image])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

#[cfg(not(any(unix, windows)))]
fn terminate_matching_user_procs(_pattern: &str) {}

/// Cleanly restart `acu-daemon` and optionally `acu-hud`.
pub async fn restart_daemon_and_hud(start_hud: bool, hidden_hud: bool) -> Result<Value> {
    let _lock = acquire_launcher_lock().await?;
    let sock = get_socket_path();

    if is_systemd_managed() {
        let out = Command::new("systemctl")
            .args(["--user", "restart", "acu-daemon.service"])
            .output()
            .context("running systemctl --user restart acu-daemon.service")?;
        if !out.status.success() {
            bail!(
                "systemctl --user restart acu-daemon.service failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let mut status = wait_for_daemon(&sock, Duration::from_millis(3500)).await;
        if status.is_none() {
            bail!("acu-daemon.service failed to come back on {}", sock.display());
        }
        let mut started_hud = false;
        if start_hud && !hidden_hud {
            let out = Command::new("systemctl")
                .args(["--user", "restart", "acu-hud.service"])
                .output()
                .context("running systemctl --user restart acu-hud.service")?;
            if !out.status.success() {
                bail!(
                    "systemctl --user restart acu-hud.service failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            started_hud = true;
            if let Some(st) = wait_for_hud(&sock, Duration::from_millis(3500)).await {
                status = Some(st);
            }
        }
        return Ok(json!({
            "started_daemon": true,
            "started_hud": started_hud,
            "systemd": true,
            "status": status.unwrap_or_else(|| json!({})),
        }));
    }

    if cfg!(windows) || sock.exists() {
        let _ = send_ipc_request(
            "core.shutdown",
            Some(json!({})),
            Some(&sock),
            Duration::from_millis(1000),
        )
        .await;
    }
    tokio::time::sleep(Duration::from_millis(350)).await;
    terminate_matching_user_procs(r"(build|build-hud)/.*acu-hud");
    terminate_matching_user_procs(r"(/acu-daemon$|acu-daemon$)");
    tokio::time::sleep(Duration::from_millis(250)).await;
    ensure_daemon_and_hud_locked(start_hud, hidden_hud).await
}

/// Stop `acu-daemon` and `acu-hud` cleanly.
pub async fn stop_daemon_and_hud() -> Result<Value> {
    let _lock = acquire_launcher_lock().await?;
    let sock = get_socket_path();

    if is_systemd_managed() {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", "acu-hud.service", "acu-daemon.service"])
            .output();
        return Ok(json!({
            "stopped": true,
            "systemd": true,
        }));
    }

    if cfg!(windows) || sock.exists() {
        let _ = send_ipc_request(
            "core.shutdown",
            Some(json!({})),
            Some(&sock),
            Duration::from_millis(1000),
        )
        .await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    terminate_matching_user_procs(r"(build|build-hud)/.*acu-hud");
    terminate_matching_user_procs(r"(/acu-daemon$|acu-daemon$)");
    Ok(json!({
        "stopped": true,
        "systemd": false,
    }))
}
