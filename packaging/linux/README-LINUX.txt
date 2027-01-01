Antigravity Computer Use (acu) — Linux x86_64 (Omarchy / Arch / Hyprland)
==========================================================================

No Python, Rust, Qt build tools, Node.js, or sudo required for the user-local install.

Install in 3 steps:
1. Extract this archive:
     tar -xzf acu-linux-x86_64.tar.gz -C acu-linux
     cd acu-linux
2. Run the user-local installer:
     ./install.sh
   This installs binaries to ~/.local/bin, user systemd services to
   ~/.config/systemd/user, and the Antigravity plugin to ~/.gemini/config/plugins/acu.
   (If acu-hud reports missing runtime libraries such as layer-shell-qt, install
   them with the printed `sudo pacman -S --needed ...` command.)
3. Enable the `acu` plugin in Antigravity Plugins / Customizations (or restart
   Antigravity), then open Settings (HUD gear icon or Control Center) to add your
   Gemini API key or configure a local Ollama / llama.cpp endpoint.

Notes:
- Safety override: Move the physical mouse or press Esc twice quickly (Esc Esc)
  to immediately pause automation and release all keys/buttons.
- Optional Hyprland shortcut: `~/.local/bin/acu shortcut install` binds Ctrl+Space.
- Diagnostics: `~/.local/bin/acu doctor` (or `acu doctor --check-api`).
- Uninstall: Run `./uninstall.sh` (pass `--remove-settings` to delete saved keys/themes).
