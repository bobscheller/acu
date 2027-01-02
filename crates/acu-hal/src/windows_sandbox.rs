//! Ephemeral Windows Sandbox (`.wsb`) manifest generator and lifecycle helper.

use std::path::PathBuf;

use anyhow::{bail, Result};

/// Configuration for an ephemeral Windows Sandbox execution worker.
#[derive(Debug, Clone)]
pub struct WindowsSandboxConfig {
    /// Host directory containing `acu.exe`, `acu-daemon.exe`, `acu-mcp.exe` (mounted ReadOnly).
    pub bin_dir: PathBuf,
    /// Host directory containing a single-use `token.txt` file (mounted ReadOnly).
    pub token_dir: PathBuf,
    /// Port for `acu-mcp --transport http` inside the sandbox.
    pub port: u16,
    /// Memory allocation in MB (clamped `2048..=32768`).
    pub memory_mb: u32,
    /// Enable virtual GPU inside Windows Sandbox.
    pub vgpu: bool,
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Generate a hardened `.wsb` XML manifest with read-only host mounts.
pub fn build_wsb_manifest(cfg: &WindowsSandboxConfig) -> String {
    let bin_host = xml_escape(&cfg.bin_dir.to_string_lossy());
    let tok_host = xml_escape(&cfg.token_dir.to_string_lossy());
    let mem = cfg.memory_mb.clamp(2048, 32768);
    let vgpu = if cfg.vgpu { "Enable" } else { "Disable" };
    let port = cfg.port;

    format!(
        r#"<Configuration>
  <VGpu>{vgpu}</VGpu>
  <Networking>Enable</Networking>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <ProtectedClient>Enable</ProtectedClient>
  <PrinterRedirection>Disable</PrinterRedirection>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <MemoryInMB>{mem}</MemoryInMB>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>{bin_host}</HostFolder>
      <SandboxFolder>C:\acu\bin</SandboxFolder>
      <ReadOnly>true</ReadOnly>
    </MappedFolder>
    <MappedFolder>
      <HostFolder>{tok_host}</HostFolder>
      <SandboxFolder>C:\acu\auth</SandboxFolder>
      <ReadOnly>true</ReadOnly>
    </MappedFolder>
  </MappedFolders>
  <LogonCommand>
    <Command>powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "Start-Process C:\acu\bin\acu-daemon.exe -WindowStyle Hidden; Start-Sleep -Milliseconds 600; Start-Process C:\acu\bin\acu-mcp.exe -ArgumentList '--transport','http','--bind','0.0.0.0:{port}','--token-file','C:\acu\auth\token.txt' -WindowStyle Hidden"</Command>
  </LogonCommand>
</Configuration>
"#
    )
}

/// Launch a `.wsb` manifest via `WindowsSandbox.exe` (Windows hosts only).
#[cfg(windows)]
pub fn launch_windows_sandbox(wsb_path: &std::path::Path) -> Result<std::process::Child> {
    let child = std::process::Command::new("WindowsSandbox.exe")
        .arg(wsb_path)
        .spawn()?;
    Ok(child)
}

#[cfg(not(windows))]
pub fn launch_windows_sandbox(_wsb_path: &std::path::Path) -> Result<()> {
    bail!("Windows Sandbox is only available on Windows 10/11 Pro/Enterprise hosts.")
}
