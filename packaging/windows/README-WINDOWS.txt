Antigravity Computer Use (acu) — Windows x64
==============================================

No Python, Rust, Qt, Node.js, or Administrator privileges are required.

Install in 3 steps:
1. Extract this entire ZIP folder somewhere (e.g. Desktop or Downloads).
2. Right-click `install.ps1` -> "Run with PowerShell"
   (Or open PowerShell in this folder and run:
    powershell -ExecutionPolicy Bypass -File .\install.ps1)
3. Open Antigravity (or click the gear icon on the HUD pill) -> Settings,
   and paste your own Gemini API key (or configure a local Ollama / llama.cpp endpoint).

Notes:
- Safety override: Move the physical mouse or press Esc twice quickly (Esc Esc)
  to immediately pause automation and release all keys/buttons.
- Login startup: Enabled automatically under your user account (no UAC prompt).
- Uninstall: Run `uninstall.ps1` (pass `-RemoveSettings` to also delete saved keys/themes).
- Diagnostics: Open a new terminal and run `acu doctor` (or `acu doctor --check-api`).
