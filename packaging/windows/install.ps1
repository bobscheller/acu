<#
.SYNOPSIS
    Installs Antigravity Computer Use (acu) for the current Windows user (no admin rights required).
#>
[CmdletBinding()]
param(
    [switch]$NoAutostart,
    [switch]$NoStart
)

$ErrorActionPreference = "Stop"

$BundleRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$InstallRoot = Join-Path $env:LOCALAPPDATA "Programs\acu"
$InstallBin = Join-Path $InstallRoot "bin"
$PluginDst = Join-Path $env:USERPROFILE ".gemini\config\plugins\acu"
$RunKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$RunName = "AntigravityComputerUse"
$StartMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$ShortcutPath = Join-Path $StartMenuDir "Antigravity Computer Use.lnk"

Write-Host "[acu] Installing Antigravity Computer Use to $InstallRoot..."

# Stop any previously running instance cleanly before replacing binaries.
$ExistingAcu = Join-Path $InstallBin "acu.exe"
if (Test-Path $ExistingAcu) {
    try { & $ExistingAcu stop | Out-Null } catch {}
    Start-Sleep -Milliseconds 400
}
foreach ($procName in @("acu-hud", "acu-daemon")) {
    Get-Process -Name $procName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}

# 1. Copy binaries + Qt 6 runtime DLLs/QML modules.
if (Test-Path $InstallBin) {
    Remove-Item -Recurse -Force $InstallBin
}
New-Item -ItemType Directory -Force -Path $InstallBin | Out-Null
Copy-Item -Recurse -Force (Join-Path $BundleRoot "bin\*") $InstallBin
if (Test-Path (Join-Path $BundleRoot "LICENSE")) {
    Copy-Item -Force (Join-Path $BundleRoot "LICENSE") $InstallRoot
}

# 2. Add install bin directory to User PATH if missing.
$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
if (-not $UserPath) { $UserPath = "" }
$PathParts = $UserPath -split ";" | Where-Object { $_ -ne "" }
if ($PathParts -notcontains $InstallBin) {
    $NewPath = (@($PathParts) + $InstallBin) -join ";"
    [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
    $env:Path = "$InstallBin;$env:Path"
    Write-Host "[acu] Added $InstallBin to your User PATH."
}

# 3. Install Antigravity plugin bundle (native acu-mcp.exe, no bash/Python required).
$PluginSrc = Join-Path $BundleRoot "plugin"
if (Test-Path $PluginSrc) {
    Write-Host "[acu] Installing Antigravity plugin to $PluginDst..."
    if (Test-Path $PluginDst) {
        Remove-Item -Recurse -Force $PluginDst
    }
    New-Item -ItemType Directory -Force -Path (Join-Path $PluginDst "bin") | Out-Null
    foreach ($item in @("plugin.json", "README.md", "assets", "skills", "agents", "rules")) {
        $srcItem = Join-Path $PluginSrc $item
        if (Test-Path $srcItem) {
            Copy-Item -Recurse -Force $srcItem $PluginDst
        }
    }
    Copy-Item -Force (Join-Path $InstallBin "acu-mcp.exe") (Join-Path $PluginDst "bin\acu-mcp.exe")

    $McpConfig = @{
        mcpServers = @{
            "acu-mcp" = @{
                command = '${PLUGIN_ROOT}/bin/acu-mcp.exe'
                args = @()
            }
        }
    } | ConvertTo-Json -Depth 4
    Set-Content -Path (Join-Path $PluginDst "mcp_config.json") -Value $McpConfig -Encoding UTF8
}

# 4. Create Start Menu shortcut ("acu.exe toggle").
try {
    $WshShell = New-Object -ComObject WScript.Shell
    $Shortcut = $WshShell.CreateShortcut($ShortcutPath)
    $Shortcut.TargetPath = Join-Path $InstallBin "acu.exe"
    $Shortcut.Arguments = "toggle"
    $Shortcut.WorkingDirectory = $InstallRoot
    $Shortcut.WindowStyle = 7
    $Shortcut.Description = "Toggle Antigravity Computer Use HUD"
    $Shortcut.Save()
    Write-Host "[acu] Created Start Menu shortcut: $ShortcutPath"
} catch {
    Write-Warning "Could not create Start Menu shortcut: $_"
}

# 5. Register login autostart under HKCU Run (no admin required).
if (-not $NoAutostart) {
    $AutoCmd = "`"$(Join-Path $InstallBin 'acu.exe')`" start"
    Set-ItemProperty -Path $RunKey -Name $RunName -Value $AutoCmd
    Write-Host "[acu] Enabled automatic startup on Windows login."
}

# 6. Start daemon + HUD right away.
if (-not $NoStart) {
    Write-Host "[acu] Starting acu-daemon and acu-hud..."
    Start-Process -FilePath (Join-Path $InstallBin "acu.exe") -ArgumentList "start" -WindowStyle Hidden
}

Write-Host ""
Write-Host "Installation complete!" -ForegroundColor Green
Write-Host "  - Open Antigravity and look for the 'Computer Use' plugin / Control Center."
Write-Host "  - Click the gear icon on the HUD pill (or open Computer Use -> Settings) to add your Gemini API key."
Write-Host "  - Or use the Start Menu shortcut 'Antigravity Computer Use' anytime to show/hide the HUD."
Write-Host "  - To uninstall later, run uninstall.ps1 from this folder."
