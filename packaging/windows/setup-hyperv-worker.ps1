<#
.SYNOPSIS
  Registers an isolated Hyper-V Windows worker for Antigravity Computer Use (`acu`)
  and prints guest bootstrap instructions for `acu-mcp --transport http`.

.NOTES
  Does NOT bypass UAC or modify system state without your explicit confirmation.
  Hyper-V cmdlets require an elevated PowerShell prompt if you choose to create the vSwitch.
#>
[CmdletBinding()]
param(
    [string]$WorkerName = "devkit-hyperv",
    [string]$VmHost = "devkit-hyperv.tailnet.ts.net",
    [int]$Port = 8787,
    [string]$TokenEnv = "ACU_HYPERV_TOKEN",
    [switch]$DefaultVirtual
)

$ErrorActionPreference = "Stop"

# Generate a fresh 256-bit hex bearer token
$bytes = New-Object byte[] 32
[System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$token = ($bytes | ForEach-Object { $_.ToString("x2") }) -join ""

Write-Host "=== ACU Hyper-V Worker Setup ===" -ForegroundColor Cyan
Write-Host "Worker name : $WorkerName"
Write-Host "Guest host  : $VmHost`:$Port"
Write-Host "Token env   : $TokenEnv"
Write-Host ""
Write-Host "1) Inside the Windows Hyper-V guest VM (with Tailscale connected):" -ForegroundColor Yellow
Write-Host "   - Install acu-windows-arm64.zip (or acu-windows-x64.zip)."
Write-Host "   - Save the generated bearer token in your guest environment:"
Write-Host "       setx $TokenEnv `"<paste-token-shown-below>`""
Write-Host "   - Start acu-mcp bound to loopback and expose over Tailscale Serve:"
Write-Host "       acu-mcp.exe --transport http --bind 127.0.0.1:$Port --token-env $TokenEnv"
Write-Host "       tailscale serve --https=443 http://127.0.0.1:$Port"
Write-Host ""
Write-Host "2) On this host, store the matching token in env var '$TokenEnv' (never commit it!)." -ForegroundColor Yellow
Write-Host "   Generated token (copy once):"
Write-Host "   $token" -ForegroundColor Green
Write-Host ""

$settingsDir = Join-Path $env:APPDATA "acu"
$settingsPath = Join-Path $settingsDir "settings.json"
if (-not (Test-Path $settingsDir)) {
    New-Item -ItemType Directory -Force -Path $settingsDir | Out-Null
}

$settings = @{}
if (Test-Path $settingsPath) {
    $raw = Get-Content -Raw -Path $settingsPath
    if ($raw.Trim()) {
        $settings = $raw | ConvertFrom-Json -AsHashtable
    }
}

if (-not $settings.ContainsKey("workers")) {
    $settings["workers"] = @()
}

$workerUrl = "https://$VmHost/mcp"
$existing = @($settings["workers"] | Where-Object { $_["id"] -ne $WorkerName })
$existing += @{
    id                 = $WorkerName
    name               = $WorkerName
    kind               = "hyperv_vm"
    url                = $workerUrl
    token              = $token
    is_default_virtual = [bool]$DefaultVirtual
    enabled            = $true
}
$settings["workers"] = $existing

$settings | ConvertTo-Json -Depth 8 | Set-Content -Path $settingsPath -Encoding UTF8
Write-Host "3) Updated $settingsPath with worker '$WorkerName' -> $workerUrl" -ForegroundColor Cyan
Write-Host "   Verify with: acu workers list"
Write-Host "   Run task   : acu run --target $WorkerName `"Open Notepad and say hi`""
