//! Runtime paths, UID-verified private directories, advisory file locks, and API key resolution.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Maximum JSON-RPC line size (8 MiB): handles high-DPI base64 previews while bounding memory.
pub const MAX_IPC_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Ensure `path` exists as a non-symlink directory owned by the current user with mode `0700`.
pub fn ensure_private_dir(path: &Path) -> Result<PathBuf> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            anyhow::bail!("Refusing to use symlinked private directory: {}", path.display());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if !path.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder
                .create(path)
                .with_context(|| format!("creating private directory {}", path.display()))?;
        }
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            anyhow::bail!("Refusing to use symlinked private directory: {}", path.display());
        }
        let uid = unsafe { libc::getuid() };
        if meta.uid() != uid {
            anyhow::bail!(
                "Private directory {} is owned by uid {}, expected {}",
                path.display(),
                meta.uid(),
                uid
            );
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)?;
    }
    Ok(path.to_path_buf())
}

/// Open a file for writing with mode `0600` and `O_NOFOLLOW` on POSIX (prevents symlink writes).
pub fn open_private_file(path: &Path, truncate: bool, append: bool) -> Result<File> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            anyhow::bail!("Refusing to open symlinked private file: {}", path.display());
        }
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create(true);
    if truncate {
        opts.truncate(true);
    }
    if append {
        opts.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
        .with_context(|| format!("opening private file {}", path.display()))
}

/// RAII exclusive advisory lock (`flock` on POSIX, `LockFileEx` on Windows).
pub struct FileLock {
    file: File,
    #[cfg(windows)]
    locked: bool,
}

impl FileLock {
    pub fn acquire(path: &Path, non_blocking: bool) -> Result<Self> {
        if let Some(parent) = path.parent() {
            ensure_private_dir(parent)?;
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = opts
            .open(path)
            .with_context(|| format!("opening lock file {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let flags = libc::LOCK_EX | if non_blocking { libc::LOCK_NB } else { 0 };
            let rc = unsafe { libc::flock(file.as_raw_fd(), flags) };
            if rc != 0 {
                return Err(io::Error::last_os_error())
                    .with_context(|| format!("acquiring flock on {}", path.display()));
            }
            return Ok(Self { file });
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
            };
            use windows_sys::Win32::System::IO::OVERLAPPED;

            let flags = LOCKFILE_EXCLUSIVE_LOCK
                | if non_blocking {
                    LOCKFILE_FAIL_IMMEDIATELY
                } else {
                    0
                };
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                LockFileEx(
                    file.as_raw_handle() as _,
                    flags,
                    0,
                    1,
                    0,
                    &mut overlapped,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error())
                    .with_context(|| format!("acquiring LockFileEx on {}", path.display()));
            }
            return Ok(Self { file, locked: true });
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = non_blocking;
            Ok(Self { file })
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
        #[cfg(windows)]
        if self.locked {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
            use windows_sys::Win32::System::IO::OVERLAPPED;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            unsafe {
                UnlockFileEx(self.file.as_raw_handle() as _, 0, 1, 0, &mut overlapped);
            }
            self.locked = false;
        }
    }
}

/// Normalize a Windows named-pipe path so both `\\.\pipe\name` and bare `name` (Qt `QLocalSocket`) match.
pub fn normalize_windows_pipe_name(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.starts_with(r"\\.\pipe\") {
        trimmed.to_string()
    } else {
        format!(r"\\.\pipe\{}", trimmed.trim_start_matches(['\\', '/']))
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn get_runtime_dir() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        return base.join("acu").join("run");
    }
    if cfg!(target_os = "macos") {
        let tmp = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        #[cfg(unix)]
        let uid = unsafe { libc::getuid() };
        #[cfg(not(unix))]
        let uid = 0u32;
        return tmp.join(format!("acu-{uid}"));
    }
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg).join("acu");
    }
    #[cfg(unix)]
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 0;
    PathBuf::from(format!("/tmp/acu-{uid}"))
}

pub fn get_socket_path() -> PathBuf {
    if let Some(ov) = std::env::var_os("ACU_SOCKET_PATH").filter(|s| !s.is_empty()) {
        return PathBuf::from(ov);
    }
    if cfg!(windows) {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
        return PathBuf::from(format!(r"\\.\pipe\acu-daemon-{user}"));
    }
    get_runtime_dir().join("daemon.sock")
}

pub fn get_lock_dir() -> PathBuf {
    if cfg!(windows) {
        get_runtime_dir()
    } else {
        get_socket_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(get_runtime_dir)
    }
}

pub fn get_audit_dir() -> PathBuf {
    if let Some(ov) = std::env::var_os("ACU_AUDIT_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(ov);
    }
    if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        return base.join("acu").join("audit");
    }
    if cfg!(target_os = "macos") {
        return home_dir()
            .join("Library")
            .join("Application Support")
            .join("acu")
            .join("audit");
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local").join("state"));
    state.join("acu").join("audit")
}

pub fn get_settings_path() -> PathBuf {
    if let Some(ov) = std::env::var_os("ACU_SETTINGS_PATH").filter(|s| !s.is_empty()) {
        return PathBuf::from(ov);
    }
    if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        return base.join("acu").join("settings.json");
    }
    if cfg!(target_os = "macos") {
        return home_dir()
            .join("Library")
            .join("Application Support")
            .join("acu")
            .join("settings.json");
    }
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"));
    cfg.join("acu").join("settings.json")
}

pub fn parse_dotenv(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return map;
    };
    for raw in text.lines() {
        let mut line = raw.trim();
        if line.is_empty() || line.starts_with('#') || !line.contains('=') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim();
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        if !key.is_empty() && !val.is_empty() {
            map.insert(key.to_string(), val.to_string());
        }
    }
    map
}

fn read_settings_gemini_key() -> Option<String> {
    let path = get_settings_path();
    let text = fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&text).ok()?;
    let key = val.get("gemini")?.get("api_key")?.as_str()?.trim();
    if key.is_empty() {
        None
    } else {
        Some(key.to_string())
    }
}

fn read_gemini_yaml_key(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            if matches!(key, "api_key" | "apiKey" | "gemini_api_key") {
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

/// Resolve the Gemini API key without logging secret material.
///
/// Precedence:
/// 1. `explicit_key`
/// 2. `~/.config/acu/settings.json` (`gemini.api_key`)
/// 3. `GEMINI_API_KEY` env var
/// 4. `GOOGLE_API_KEY` env var
/// 5. `.env` in `cwd` (and project root if `check_project_root` is true)
/// 6. `~/.config/gemini-api/config.yaml`
pub fn resolve_api_key(
    explicit_key: Option<&str>,
    cwd: Option<&Path>,
    check_project_root: bool,
) -> (Option<String>, String) {
    if let Some(k) = explicit_key.map(str::trim).filter(|s| !s.is_empty()) {
        return (Some(k.to_string()), "flag".to_string());
    }
    if let Some(k) = read_settings_gemini_key() {
        return (Some(k), "settings:gemini_api_key".to_string());
    }
    for env_name in ["GEMINI_API_KEY", "GOOGLE_API_KEY"] {
        if let Ok(val) = std::env::var(env_name) {
            let t = val.trim();
            if !t.is_empty() {
                return (Some(t.to_string()), format!("env:{env_name}"));
            }
        }
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = cwd {
        search_dirs.push(d.to_path_buf());
    } else if let Ok(d) = std::env::current_dir() {
        search_dirs.push(d);
    }
    if check_project_root {
        let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        if let Some(root) = project_root {
            if !search_dirs.contains(&root) {
                search_dirs.push(root);
            }
        }
    }

    for dir in search_dirs {
        let vals = parse_dotenv(&dir.join(".env"));
        for env_name in ["GEMINI_API_KEY", "GOOGLE_API_KEY"] {
            if let Some(val) = vals.get(env_name) {
                return (Some(val.clone()), format!("dotenv:{env_name}"));
            }
        }
    }

    let cfg_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"));
    let yaml_path = cfg_home.join("gemini-api").join("config.yaml");
    if let Some(k) = read_gemini_yaml_key(&yaml_path) {
        return (Some(k), format!("file:{}", yaml_path.display()));
    }

    (None, "missing".to_string())
}
