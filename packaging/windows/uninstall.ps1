<#
.SYNOPSIS
    Uninstalls Antigravity Computer Use (acu) for the current Windows user.
#>
[CmdletBinding()]
param(
    [switch]$RemoveSettings
)

$ErrorActionPreference = "Continue"

$InstallRoot = Join-Path $env:LOCALAPPDATA "Programs\acu"
$InstallBin = Join-Path $InstallRoot "bin"
$PluginDst = Join-Path $env:USERPROFILE ".gemini\config\plugins\acu"
$RunKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$RunName = "AntigravityComputerUse"
$ShortcutPath = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Antigravity Computer Use.lnk"

$AcuExe = Join-Path $InstallBin "acu.exe"
if (Test-Path $AcuExe) {
    & $AcuExe stop 2>$null | Out-Null
    Start-Sleep -Milliseconds 400
}
foreach ($procName in @("acu-hud", "acu-daemon")) {
    Get-Process -Name $procName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}

Remove-ItemProperty -Path $RunKey -Name $RunName -ErrorAction SilentlyContinue
if (Test-Path $ShortcutPath) { Remove-Item -Force $ShortcutPath }
if (Test-Path $PluginDst) { Remove-Item -Recurse -Force $PluginDst }
if (Test-Path $InstallRoot) { Remove-Item -Recurse -Force $InstallRoot }

$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($UserPath) {
    $Filtered = ($UserPath -split ";" | Where-Object { $_ -and $_ -ne $InstallBin }) -join ";"
    [Environment]::SetEnvironmentVariable("Path", $Filtered, "User")
}

if ($RemoveSettings) {
    $SettingsDir = Join-Path $env:LOCALAPPDATA "acu"
    if (Test-Path $SettingsDir) { Remove-Item -Recurse -Force $SettingsDir }
}

Write-Host "Antigravity Computer Use has been uninstalled." -ForegroundColor Green
