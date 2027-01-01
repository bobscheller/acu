#!/usr/bin/env bash
set -euo pipefail

INSTALL_BIN="${HOME}/.local/bin"
SYSTEMD_USER_DIR="${HOME}/.config/systemd/user"
PLUGIN_DST="${HOME}/.gemini/config/plugins/acu"
CONFIG_DIR="${HOME}/.config/acu"

REMOVE_SETTINGS=0
for arg in "$@"; do
  case "$arg" in
    --remove-settings) REMOVE_SETTINGS=1 ;;
    -h|--help)
      echo "Usage: ./uninstall.sh [--remove-settings]"
      exit 0
      ;;
    *)
      echo "Unknown flag: $arg" >&2
      exit 1
      ;;
  esac
done

if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  systemctl --user disable --now acu-hud.service acu-daemon.service >/dev/null 2>&1 || true
fi

if [[ -x "${INSTALL_BIN}/acu" ]]; then
  "${INSTALL_BIN}/acu" stop >/dev/null 2>&1 || true
fi

rm -f "${SYSTEMD_USER_DIR}/acu-daemon.service" "${SYSTEMD_USER_DIR}/acu-hud.service"
if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  systemctl --user daemon-reload >/dev/null 2>&1 || true
fi

for bin_name in acu acu-daemon acu-mcp acu-hud; do
  rm -f "${INSTALL_BIN}/${bin_name}"
done

rm -rf "${PLUGIN_DST}"

if [[ "${REMOVE_SETTINGS}" -eq 1 ]]; then
  rm -rf "${CONFIG_DIR}"
  echo "[acu] Removed binaries, user services, plugin, and ${CONFIG_DIR}."
else
  echo "[acu] Removed binaries, user services, and plugin (kept ${CONFIG_DIR}/settings.json)."
fi
