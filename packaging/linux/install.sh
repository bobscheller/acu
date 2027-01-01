#!/usr/bin/env bash
set -euo pipefail

# Zero-sudo user-local installer for Antigravity Computer Use (acu) on Linux.
BUNDLE_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALL_BIN="${HOME}/.local/bin"
SYSTEMD_USER_DIR="${HOME}/.config/systemd/user"
PLUGIN_DST="${HOME}/.gemini/config/plugins/acu"

NO_AUTOSTART=0
NO_START=0
PLUGIN_ONLY=0

for arg in "$@"; do
  case "$arg" in
    --no-autostart) NO_AUTOSTART=1 ;;
    --no-start) NO_START=1 ;;
    --plugin-only) PLUGIN_ONLY=1 ;;
    -h|--help)
      echo "Usage: ./install.sh [--no-autostart] [--no-start] [--plugin-only]"
      exit 0
      ;;
    *)
      echo "Unknown flag: $arg" >&2
      exit 1
      ;;
  esac
done

has_systemd_user() {
  command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1
}

stop_existing() {
  if has_systemd_user; then
    systemctl --user stop acu-hud.service acu-daemon.service >/dev/null 2>&1 || true
  fi
  if [[ -x "${INSTALL_BIN}/acu" ]]; then
    "${INSTALL_BIN}/acu" stop >/dev/null 2>&1 || true
  fi
  sleep 0.3
}

install_plugin() {
  local src="${BUNDLE_ROOT}/plugin"
  if [[ ! -d "${src}" ]]; then
    echo "[acu] Warning: plugin/ directory not found in bundle; skipping plugin install." >&2
    return 0
  fi

  echo "[acu] Installing Antigravity plugin to ${PLUGIN_DST}..."
  mkdir -p "${PLUGIN_DST}"
  rm -rf "${PLUGIN_DST}/assets" "${PLUGIN_DST}/bin" "${PLUGIN_DST}/skills" "${PLUGIN_DST}/agents" "${PLUGIN_DST}/rules" "${PLUGIN_DST}/acu_mcp" "${PLUGIN_DST}/static"
  cp -a "${src}/plugin.json" "${PLUGIN_DST}/plugin.json"
  cp -a "${src}/mcp_config.json" "${PLUGIN_DST}/mcp_config.json"
  cp -a "${src}/README.md" "${PLUGIN_DST}/README.md"
  cp -a "${src}/assets" "${PLUGIN_DST}/assets"
  cp -a "${src}/bin" "${PLUGIN_DST}/bin"
  cp -a "${src}/skills" "${PLUGIN_DST}/skills"
  cp -a "${src}/agents" "${PLUGIN_DST}/agents"
  cp -a "${src}/rules" "${PLUGIN_DST}/rules"
  chmod +x "${PLUGIN_DST}/bin/acu-mcp"

  # Copy self-contained binary inside the plugin bundle so GUI sessions always find it
  # even when ~/.local/bin is not on Antigravity's PATH.
  if [[ -f "${BUNDLE_ROOT}/bin/acu-mcp" ]]; then
    install -m 755 "${BUNDLE_ROOT}/bin/acu-mcp" "${PLUGIN_DST}/bin/acu-mcp-bin"
  fi

  if [[ -n "${ANTIGRAVITY_CSRF_TOKEN:-}" ]]; then
    local ls_addr="${ANTIGRAVITY_LS_ADDRESS:-localhost:5387}"
    echo "[acu] Refreshing MCP server acu_acu-mcp on ${ls_addr}..."
    curl -sf -H "Content-Type: application/json" \
      -H "x-codeium-csrf-token: ${ANTIGRAVITY_CSRF_TOKEN}" \
      -d '{"serverName": "acu_acu-mcp"}' \
      "http://${ls_addr}/exa.language_server_pb.LanguageServerService/RefreshMcpServers" >/dev/null || true
  fi
}

if [[ "${PLUGIN_ONLY}" -eq 1 ]]; then
  install_plugin
  echo "[acu] Plugin install complete."
  exit 0
fi

for bin_name in acu acu-daemon acu-mcp acu-hud; do
  if [[ ! -f "${BUNDLE_ROOT}/bin/${bin_name}" ]]; then
    echo "[acu] Error: missing ${BUNDLE_ROOT}/bin/${bin_name}" >&2
    exit 1
  fi
done

stop_existing

echo "[acu] Installing binaries to ${INSTALL_BIN}..."
mkdir -p "${INSTALL_BIN}"
for bin_name in acu acu-daemon acu-mcp acu-hud; do
  install -m 755 "${BUNDLE_ROOT}/bin/${bin_name}" "${INSTALL_BIN}/${bin_name}"
done

install_plugin

# Never overwrite existing ~/.config/acu/settings.json.

# Check for missing shared libraries for acu-hud (without invoking sudo).
MISSING_LIBS=""
if command -v ldd >/dev/null 2>&1; then
  MISSING_LIBS="$(ldd "${INSTALL_BIN}/acu-hud" 2>/dev/null | awk '/not found/ {print $1}' || true)"
fi
if [[ -n "${MISSING_LIBS}" ]]; then
  echo ""
  echo "[acu] WARNING: acu-hud is missing required shared libraries:" >&2
  printf '  - %s\n' ${MISSING_LIBS} >&2
  echo "[acu] On Arch / Omarchy, install runtime dependencies with:" >&2
  echo "  sudo pacman -S --needed qt6-base qt6-declarative qt6-wayland layer-shell-qt grim pipewire wayland libxkbcommon" >&2
  echo ""
fi

if [[ "${NO_AUTOSTART}" -eq 0 ]]; then
  echo "[acu] Installing user systemd units in ${SYSTEMD_USER_DIR}..."
  mkdir -p "${SYSTEMD_USER_DIR}"

  cat > "${SYSTEMD_USER_DIR}/acu-daemon.service" <<'EOF'
[Unit]
Description=Antigravity Computer Use Daemon
Documentation=https://github.com/bobscheller/acu
PartOf=graphical-session.target
After=graphical-session.target

[Service]
Type=simple
ExecStart=%h/.local/bin/acu-daemon
Restart=on-failure
RestartSec=1

[Install]
WantedBy=graphical-session.target
EOF

  cat > "${SYSTEMD_USER_DIR}/acu-hud.service" <<'EOF'
[Unit]
Description=Antigravity Computer Use HUD Overlay
Documentation=https://github.com/bobscheller/acu
PartOf=graphical-session.target
After=graphical-session.target acu-daemon.service
Wants=acu-daemon.service

[Service]
Type=simple
ExecStart=%h/.local/bin/acu-hud
Restart=on-failure
RestartSec=1

[Install]
WantedBy=graphical-session.target
EOF

  if has_systemd_user; then
    systemctl --user daemon-reload
    systemctl --user enable acu-daemon.service acu-hud.service >/dev/null 2>&1 || true
    echo "[acu] Enabled automatic startup on login via systemd --user."
  else
    echo "[acu] Note: systemd --user is not reachable in this shell; units were written to ${SYSTEMD_USER_DIR}."
  fi
fi

if [[ "${NO_START}" -eq 0 ]]; then
  if [[ -n "${MISSING_LIBS}" ]]; then
    echo "[acu] Skipping service start until missing shared libraries are installed."
  elif has_systemd_user && [[ "${NO_AUTOSTART}" -eq 0 ]]; then
    echo "[acu] Starting acu-daemon.service and acu-hud.service..."
    systemctl --user restart acu-daemon.service acu-hud.service || true
  else
    echo "[acu] Starting acu-daemon and acu-hud..."
    "${INSTALL_BIN}/acu" start || true
  fi
fi

echo ""
echo "[acu] Installation complete!"
case ":${PATH}:" in
  *":${INSTALL_BIN}:"*) ;;
  *)
    echo "  - Note: ${INSTALL_BIN} is not on your current PATH."
    echo "    Add: export PATH=\"\$HOME/.local/bin:\$PATH\" to your shell profile."
    ;;
esac
echo "  - Enable the 'acu' plugin in Antigravity Plugins / Customizations (or restart Antigravity)."
echo "  - Click the gear icon on the HUD pill (or open Computer Use -> Settings) to add your Gemini API key or local llama.cpp/Ollama endpoint."
echo "  - Optional (Omarchy/Hyprland): run '${INSTALL_BIN}/acu shortcut install' to bind Ctrl+Space to toggle the HUD."
echo "  - Verify anytime with: ${INSTALL_BIN}/acu doctor"
