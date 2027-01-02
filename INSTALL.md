# Installing Antigravity Computer Use (`acu`)

This file is a self-contained installation runbook designed for **both human users and AI coding agents** (such as Google Antigravity).

## Safety & Scope Rules

- **Do not run `sudo` or bypass OS elevation dialogs (UAC / polkit).** Both the Windows x64 and Linux x86_64 release installers install into user-local directories with zero administrator privileges required.
- **Always verify `SHA256SUMS.txt`** before extracting or running any downloaded release bundle.
- **Do not overwrite `~/.config/acu/settings.json`** (or `%APPDATA%\acu\settings.json`) and **do not modify `/usr/share/omarchy/`**.
- If a missing system runtime library is reported on Linux (for example `layer-shell-qt`), stop and show the exact `sudo pacman -S --needed ...` command to the user rather than invoking `sudo` yourself.

---

## Step 1 — Detect OS & Architecture

- **Linux / macOS:**
  ```bash
  uname -s && uname -m
  ```
- **Windows (PowerShell):**
  ```powershell
  $env:OS; $env:PROCESSOR_ARCHITECTURE
  ```

Then follow the matching section below:
- Windows x64 or ARM64 (`Windows_NT` / `AMD64` or `ARM64`) → **Step 2A**
- Linux x86_64 (`Linux` / `x86_64`, Omarchy / Arch / Hyprland) → **Step 2B**
- macOS 14+ (`Darwin`) → **Step 2C** (build from source in `v0.3.0`)

---

## Step 2A — Windows x64 / ARM64 (Prebuilt Bundle, No Admin)

Downloads the self-contained Windows bundle matching your CPU (`AMD64` → `acu-windows-x64.zip`, `ARM64` such as Windows Dev Kit 2023 → `acu-windows-arm64.zip`; includes Qt 6 runtime DLLs/QML modules; zero Rust, Python, Qt, or Node prerequisites).

```powershell
$ErrorActionPreference = "Stop"
$Tmp = Join-Path $env:TEMP "acu-install"
Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null

$ZipName = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "acu-windows-arm64.zip" } else { "acu-windows-x64.zip" }
$ZipUrl  = "https://github.com/bobscheller/acu/releases/latest/download/$ZipName"
$SumsUrl = "https://github.com/bobscheller/acu/releases/latest/download/SHA256SUMS.txt"
$ZipPath = Join-Path $Tmp $ZipName
$SumsPath = Join-Path $Tmp "SHA256SUMS.txt"

Invoke-WebRequest -Uri $ZipUrl -OutFile $ZipPath
Invoke-WebRequest -Uri $SumsUrl -OutFile $SumsPath

$Expected = (Get-Content $SumsPath | Where-Object { $_ -match ("\s+\*?" + [regex]::Escape($ZipName) + "$") } | Select-Object -First 1) -split '\s+' | Select-Object -First 1
$Actual = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLower()
if (-not $Expected -or $Actual -ne $Expected.ToLower()) {
    throw "SHA-256 verification failed! Expected=$Expected Actual=$Actual"
}
Write-Host "SHA-256 verified ($ZipName): $Actual"

$ExtractDir = Join-Path $Tmp "bundle"
Expand-Archive -Path $ZipPath -DestinationPath $ExtractDir -Force
powershell -ExecutionPolicy Bypass -File (Join-Path $ExtractDir "install.ps1")
```

This installs binaries to `%LOCALAPPDATA%\Programs\acu\bin`, adds it to User `PATH`, installs the Antigravity plugin to `%USERPROFILE%\.gemini\config\plugins\acu`, registers login autostart under `HKCU\...\Run`, creates a Start Menu shortcut, and starts `acu-daemon` + `acu-hud`.

---

## Step 2B — Linux x86_64 (Omarchy / Arch / Hyprland, Zero `sudo`)

Downloads the prebuilt Linux bundle and installs user-locally into `~/.local/bin`, `~/.config/systemd/user`, and `~/.gemini/config/plugins/acu`.

```bash
set -euo pipefail
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

BASE_URL="https://github.com/bobscheller/acu/releases/latest/download"
curl -fsSL -o "${TMP_DIR}/acu-linux-x86_64.tar.gz" "${BASE_URL}/acu-linux-x86_64.tar.gz"
curl -fsSL -o "${TMP_DIR}/SHA256SUMS.txt" "${BASE_URL}/SHA256SUMS.txt"

(cd "${TMP_DIR}" && sha256sum --ignore-missing -c SHA256SUMS.txt)

mkdir -p "${TMP_DIR}/bundle"
tar -xzf "${TMP_DIR}/acu-linux-x86_64.tar.gz" -C "${TMP_DIR}/bundle"
"${TMP_DIR}/bundle/install.sh"
```

Notes:
- If `install.sh` warns about missing shared libraries (`ldd ~/.local/bin/acu-hud`), prompt the user to run the printed `sudo pacman -S --needed ...` command, then re-run `systemctl --user restart acu-daemon.service acu-hud.service`.
- **Optional global shortcut (Omarchy / Hyprland):** run `~/.local/bin/acu shortcut install` to bind `Ctrl+Space` to toggle the HUD.
- **Platform note:** Linux `v0.3.0` targets Hyprland / Wayland (Omarchy). Generic GNOME/KDE `WaylandPortalBackend` is currently a diagnostic stub.
- **Optional system-wide Arch package:** Users who prefer `/usr/bin` via `pacman` can clone the repo and run `./bin/install` instead.

---

## Step 2C — macOS 14+ (Build from Source)

Prebuilt macOS bundles are not yet included in `v0.3.0`. Verify prerequisites (`git`, `cargo`, `cmake`, `qt@6`, and `node` or `bun`), then build and install user-locally:

```bash
set -euo pipefail
git clone https://github.com/bobscheller/acu.git
cd acu

# 1. Build Control Center MCP App
(cd mcp-app && (command -v bun >/dev/null 2>&1 && bun install && bun run build || (npm install && npm run build)))

# 2. Build Rust binaries (acu, acu-daemon, acu-mcp)
cargo build --release --workspace

# 3. Build Qt 6 HUD
cmake -S hud -B build-hud -DCMAKE_BUILD_TYPE=Release
cmake --build build-hud --parallel

# 4. Install binaries & Antigravity plugin user-locally
mkdir -p "${HOME}/.local/bin" "${HOME}/.gemini/config/plugins/acu"
install -m 755 target/release/acu target/release/acu-daemon target/release/acu-mcp "${HOME}/.local/bin/"
if [[ -x build-hud/acu-hud.app/Contents/MacOS/acu-hud ]]; then
  install -m 755 build-hud/acu-hud.app/Contents/MacOS/acu-hud "${HOME}/.local/bin/acu-hud"
else
  install -m 755 build-hud/acu-hud "${HOME}/.local/bin/acu-hud"
fi

rm -rf "${HOME}/.gemini/config/plugins/acu/"{assets,bin,skills,agents,rules}
cp -a plugin/{plugin.json,mcp_config.json,README.md,assets,bin,skills,agents,rules} "${HOME}/.gemini/config/plugins/acu/"
install -m 755 target/release/acu-mcp "${HOME}/.gemini/config/plugins/acu/bin/acu-mcp-bin"
chmod +x "${HOME}/.gemini/config/plugins/acu/bin/acu-mcp"
```

---

## Step 3 — Verify Installation

- **Linux / macOS:**
  ```bash
  ~/.local/bin/acu doctor
  ~/.local/bin/acu status
  ```
- **Windows (PowerShell):**
  ```powershell
  & "$env:LOCALAPPDATA\Programs\acu\bin\acu.exe" doctor
  & "$env:LOCALAPPDATA\Programs\acu\bin\acu.exe" status
  ```

---

## Step 4 — Report Back to the User

After verifying, tell the user:
1. Installation succeeded (report the `acu doctor` summary and any missing optional items like API key or `~/.local/bin` on `PATH`).
2. **Enable the plugin:** Open **Plugins / Customizations** in Antigravity and enable **Antigravity Computer Use (`acu`)** — restart Antigravity once if the newly installed plugin directory does not appear immediately.
3. **Configure a model key:** Click the gear icon (**Settings**) on the HUD pill — or open **Computer Use → Settings** in Antigravity — and enter your Gemini API key (or point it at a local Ollama / `llama.cpp` endpoint).
4. **Safety override:** Press **`Esc` twice** quickly (`Esc Esc`) or move the physical mouse anytime to immediately pause automation and release all inputs.
