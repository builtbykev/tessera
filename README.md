# Tessera

**A security-first, ultra-lightweight Master-Stack tiling window manager for Windows — built in Rust.**

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Platform: Windows 10/11](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-0078D6.svg)](#installation)
[![Built with Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

> Inspired by the crisp ergonomics of **Krohnkite** and **dwm**, paired with clean **YAML configuration** like GlazeWM — without the bloat, without keylogger hooks, without open network ports, and without lost windows.

---

## Why Tessera?

Most tiling window managers on Windows trade away security, stability, or efficiency for unnecessary extras. Tessera takes the opposite approach:

| Feature / Property | Traditional Windows TWMs | **Tessera** |
| :--- | :--- | :--- |
| **Hotkey Engine** | Global `WH_KEYBOARD_LL` hook (intercepts every keystroke, can freeze input, triggers AV heuristics) | **Native `RegisterHotKey`** (normal typing & passwords never pass through Tessera) |
| **Network / IPC** | Local WebSocket / HTTP servers on open ports | **Zero ports, zero server, 100% offline** |
| **Config Safety** | Arbitrary `shell-exec` commands inside YAML | **Strictly passive YAML** (`deny_unknown_fields`, 64 KiB cap, zero command execution) |
| **Privileges** | Often requires Admin / UIPI workarounds | **Standard user only** (gracefully ignores elevated windows) |
| **Memory Safety** | Mixed FFI and state logic | **`#![forbid(unsafe_code)]`** in `core` & `config`; audited RAII `unsafe` isolated in `tessera-win32` |
| **Crash Recovery** | Hidden windows stay invisible after crashes | **Atomic recovery journal + panic hook + `tessera restore`** |
| **Footprint** | Bundled status bars, WebViews, animations | **100% event-driven, 0% idle CPU, single tiny `.exe`** |

---

## Features

- **Master-Stack Layout (Krohnkite / dwm style):** One primary master window plus a clean stack of secondary windows.
- **90° Layout Rotation (`Alt+R`):** Cycle seamlessly through `MasterLeft` → `MasterTop` → `MasterRight` → `MasterBottom`.
- **Monocle Mode (`Alt+M`):** Maximize the active window cleanly inside the work area and flip through workspace windows with focus keys.
- **Geometric Navigation & Swapping (`Alt+H/J/K/L` & `Alt+Shift+H/J/K/L`):** Spatial neighbor resolution automatically moves focus or swaps windows intuitively across all 4 rotations (e.g., moving left from the stack promotes into Master, moving up/down reorders within the stack).
- **Workspaces (`1`–`4` by default, configurable):**
  - Switch workspace (`Alt+1..4`)
  - Move window **and follow** (`Alt+Shift+1..4`)
  - Move window **without following** (`Ctrl+Alt+1..4`)
  - Clean hiding of inactive workspaces (plus optional `minimize` ultra-safe mode).
- **Fixed Gaps:** Configurable `inner_gap` and `outer_gap` in YAML, with accurate Windows 10/11 invisible drop-shadow compensation (`DWMWA_EXTENDED_FRAME_BOUNDS`).
- **Multi-Monitor & Per-Monitor DPI (`PerMonitorV2`):** Handles mixed scaling (e.g., 100% + 150%) and live monitor connect/disconnect (`WM_DISPLAYCHANGE`).
- **Floating Toggle (`Alt+Shift+F`)** & **Window Rules** (`ignore`, `float`, `workspace`) by process name, window class, or title.
- **Hot-Reload (`Alt+Shift+R`):** Reload `config.yaml` on the fly with atomic rollback if a syntax error is detected.
- **Crash Recovery:** Custom panic hook, shutdown handlers, startup recovery, and `tessera restore`.
- **Transparent Autostart:** Native user-level autostart via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` — starts **only** Tessera itself.
- **Optional Close Window (`Alt+Q`):** Supported via safe `WM_CLOSE`, **disabled by default** in `config.yaml`.

---

## Installation

Tessera runs **100% locally without any server or installer**:

1. Download the latest `tessera.exe` from the [GitHub Releases](../../releases) page (or verify it against `SHA256SUMS.txt`).
2. Place `tessera.exe` in a folder of your choice (e.g., `%LOCALAPPDATA%\Programs\Tessera\`).
3. Run `tessera.exe`. On first launch, Tessera creates a clean default configuration at:
   ```text
   %USERPROFILE%\.tessera\config.yaml
   ```
4. *(Optional)* Enable Windows autostart for your user account:
   ```powershell
   .\tessera.exe autostart enable
   ```

---

## Default Keybindings

All keybindings are fully customizable in `%USERPROFILE%\.tessera\config.yaml`.

| Shortcut | Action |
| :--- | :--- |
| `Alt + H / J / K / L` | Focus Left / Down / Up / Right |
| `Alt + Shift + H / J / K / L` | Swap/Move window Left / Down / Up / Right |
| `Alt + Enter` | Promote / Swap active window with Master |
| `Alt + R` | Rotate layout 90° (`Left → Top → Right → Bottom`) |
| `Alt + M` | Toggle Monocle mode |
| `Alt + -` / `Alt + =` | Decrease / Increase Master ratio |
| `Alt + Shift + F` | Toggle Floating for focused window |
| `Alt + 1..4` | Switch to Workspace `1`–`4` |
| `Alt + Shift + 1..4` | Move focused window to Workspace `1`–`4` **and follow** |
| `Ctrl + Alt + 1..4` | Move focused window to Workspace `1`–`4` **without following** |
| `Alt + Shift + R` | Hot-reload `config.yaml` |
| `Alt + Shift + P` | Pause / Resume tiling |
| `Alt + Shift + E` | Restore all windows and quit Tessera |
| `Alt + Q` *(disabled by default)* | Close focused window (`WM_CLOSE`) — uncomment in `config.yaml` to enable |

---

## CLI Commands

```text
tessera                               Run Tessera (uses %USERPROFILE%\.tessera\config.yaml)
tessera --config <path>               Run Tessera with a custom YAML config path
tessera check-config [--config <p>]   Validate a config.yaml without starting Tessera
tessera print-default-config          Print the default config.yaml to stdout
tessera autostart enable              Register Tessera in HKCU\...\Run (no Admin required)
tessera autostart disable             Remove Tessera from Windows user autostart
tessera autostart status              Check whether autostart is currently enabled
tessera restore                       Emergency command: unhide all windows from state.json
tessera --version                     Print version information
tessera --help                        Print help message
```

---

## Configuration (`config.yaml`)

```yaml
version: 1

general:
  inner_gap: 8
  outer_gap: 8
  master_ratio: 0.55
  master_count: 1
  resize_step: 0.05
  hide_method: hide        # "hide" (clean taskbar) or "minimize" (ultra-safe)
  show_tray_icon: true

workspaces:
  - name: "1"
  - name: "2"
  - name: "3"
  - name: "4"

rules:
  - match:
      process: "Taskmgr.exe"
    action: ignore
  - match:
      class: "#32770"      # Standard Windows dialogs
    action: float

keybindings:
  - keys: "alt+r"
    command: rotate_layout
  - keys: "alt+m"
    command: toggle_monocle
  - keys: "alt+shift+f"
    command: toggle_floating
  # Uncomment to enable closing the focused window with Alt+Q:
  # - keys: "alt+q"
  #   command: close_window
```

> Unknown YAML fields are rejected immediately (`deny_unknown_fields`), so typos never silently break your setup.

---

## Building from Source & Running Tests

Tessera's architecture separates the pure-Rust core & config crates (`#![forbid(unsafe_code)]`) from the minimal Win32 platform layer, so the entire core and configuration test suite runs on both **Linux** and **Windows**:

```bash
# Run all unit & integration tests (Linux or Windows)
cargo test --workspace

# Run strict Clippy lints
cargo clippy --workspace --all-targets

# Build optimized Windows release binary (on Windows)
cargo build --release --bin tessera
```

See [SECURITY.md](SECURITY.md) for our complete security architecture and vulnerability reporting policy.

---

## Support the Project

If Tessera makes your daily Windows workflow faster, cleaner, and safer, consider supporting its development:

- **Buy Me a Coffee:** [Link einfügen]

---

## Credits & Co-Creation

Tessera was designed, architected, and built collaboratively by the repository author together with **Antigravity (Google DeepMind)** as an AI engineering partner.

---

## License

Dual-licensed under either of:

- **MIT License** ([LICENSE-MIT](LICENSE-MIT))
- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE))

at your option.
