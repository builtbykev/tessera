# Tessera

A lightweight Master-Stack and Monocle tiling window manager for Windows 10/11, written in Rust.

[![CI](https://github.com/builtbykev/tessera/actions/workflows/ci.yml/badge.svg)](https://github.com/builtbykev/tessera/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Platform: Windows 10/11](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-0078D6.svg)](#installation)
[![Built with Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

Declarative YAML config, no open ports, no global keyboard hooks, and crash-safe window recovery.

## Why Tessera?

Most Windows tiling managers trade simplicity or security for extra features. Tessera keeps things minimal:

| Area | Typical Windows TWM | Tessera |
| :--- | :--- | :--- |
| Hotkeys | Global `WH_KEYBOARD_LL` hook (sees every keystroke) | Native `RegisterHotKey` (normal typing and passwords never touch Tessera) |
| Network / IPC | Local WebSocket or HTTP server | None. 100% offline, zero open ports |
| Config | Allows `shell-exec` commands in YAML | Passive YAML only (`deny_unknown_fields`, 64 KiB limit, no command execution) |
| Privileges | Often needs Admin or UIPI workarounds | Standard user only (ignores elevated windows) |
| Memory safety | FFI mixed with layout logic | `#![forbid(unsafe_code)]` in `core` and `config`; `unsafe` isolated in `tessera-win32` |
| Recovery | Crashes can leave windows hidden | Atomic `state.json` journal, panic hook, and `tessera restore` |
| Footprint | Status bars, WebViews, animations | Event-driven, 0% idle CPU, single standalone ~700 KB `.exe` |

## Installation

No installer or runtime dependencies required (statically linked):

1. Download `tessera.exe` from [Releases](https://github.com/builtbykev/tessera/releases). You can verify the file against `SHA256SUMS.txt`.
2. Double-click `tessera.exe`. It runs in the background with no console window and writes a default config to:
   ```text
   %USERPROFILE%\.tessera\config.yaml
   ```
3. *(Optional)* To start with Windows, right-click the tray icon and select **Autostart with Windows** (or run `.\tessera.exe autostart enable`). Tessera copies itself to `%USERPROFILE%\.tessera\tessera.exe` and registers that path under `HKCU\...\Run`, so you can delete the copy from `Downloads`.
4. **Updating:** Download the new `tessera.exe` and launch it. It stops the older running instance, updates the autostart binary if enabled, and keeps your `config.yaml`. Use **Reset Config to Default** from the tray menu if you want fresh defaults (backs up your old file to `.bak`).

Tip: Disabling **Animation effects** in Windows Settings (*Accessibility → Visual effects*) removes the fade/zoom animation when new windows tile.

### KDE Plasma 6 (Linux Wayland & X11)

Download `tessera-kwin.kwinscript` from [Releases](https://github.com/builtbykev/tessera/releases), then run:

```bash
kpackagetool6 -t KWin/Script -i tessera-kwin.kwinscript
```

Enable **Tessera** in *System Settings → Window Management → KWin Scripts* (see [integrations/tessera-kwin/README.md](integrations/tessera-kwin/README.md)).

### GNOME Shell 45+ (Fedora Workstation & Ubuntu)

Download `tessera-gnome.shell-extension.zip` from [Releases](https://github.com/builtbykev/tessera/releases), then run:

```bash
gnome-extensions install --force tessera-gnome.shell-extension.zip
```

Log out/in on Wayland and enable **Tessera** in the *Extensions* app (see [integrations/tessera-gnome/README.md](integrations/tessera-gnome/README.md)).

## Layout Modes

```text
  Master-Stack (default)       Rotated 90° (Alt+R)            Monocle (Alt+M)
  ┌───────────┬─────────┐      ┌─────────────────────┐        ┌─────────────────────┐
  │           │ Stack 1 │      │       Master        │        │                     │
  │  Master   ├─────────┤  ->  ├──────────┬──────────┤        │    Active Window    │
  │           │ Stack 2 │      │ Stack 1  │ Stack 2  │        │  (Alt+H/J/K/L)      │
  └───────────┴─────────┘      └──────────┴──────────┘        └─────────────────────┘
```

## Features

**Layout**
- Master-Stack with a **symmetric dwindle stack**: windows 1–6 keep Master full height (`W5` splits `W4`, `W6` splits `W3` into a clean 2x2 grid); from window 7 onward Master splits horizontally and balances overflow tiles fairly without moving existing windows. Resize via keyboard (`Alt+.` / `Alt+-`) or mouse border dragging, and drag a window by its titlebar onto another window to swap — or onto the top/bottom edge of Master to split Master horizontally.
- **Focused window border (Windows 11):** highlights the active window via native `DWMWA_BORDER_COLOR` (`#F97316` by default; customizable or comment out `focused_border_color` in `config.yaml` to disable). Zero overlays, zero injection, ignored silently on Windows 10.
- 90° rotation (`Alt+R`): `MasterLeft` -> `MasterTop` -> `MasterRight` -> `MasterBottom`.
- Monocle mode (`Alt+M`): active window fills the workspace; cycle with `Alt+H/J/K/L`.
- Geometric focus and swap (`Alt+H/J/K/L`, `Alt+Shift+H/J/K/L`) based on actual window positions.
- Fixed `inner_gap` and `outer_gap` with DWM drop-shadow compensation (`DWMWA_EXTENDED_FRAME_BOUNDS`).
- Minimum-size balancing: when apps like Word or PowerPoint enforce a hard Windows minimum size, Tessera does not use DLL injection to shrink them. It borrows spare height or width from flexible neighbors so windows do not overlap into the taskbar.
- Handles UWP/WinUI apps (Microsoft Store, Settings, Calculator) once they uncloak. Toggle floating on any window with `Alt+Shift+F`.

**Workspaces & Displays**
- Workspaces `1`-`4` active by default (`5`-`9` included commented out, up to 32 supported). Inactive windows are hidden, or minimized if `hide_method: minimize` is set.
- Multi-monitor with `PerMonitorV2` DPI scaling and live `WM_DISPLAYCHANGE` handling.
- Window rules matching process name, class, or title (`ignore`, `float`, `workspace`) using ReDoS-safe wildcards.

**Config & Safety**
- Hot-reload (`Alt+Shift+R`) with rollback on invalid YAML.
- Panic hook, shutdown handlers, startup orphan recovery, and `tessera restore`.
- Seamless handoff when launching a newer `tessera.exe`.
- Optional `close_window` (`Alt+Q` via `WM_CLOSE`), commented out by default.

## Keybindings

Defaults live in `%USERPROFILE%\.tessera\config.yaml` (tray icon -> **Open Config Folder**).

### Focus & Move

| Keys | Command | Action |
| :--- | :--- | :--- |
| `Alt + H/J/K/L` | `focus_left/down/up/right` | Focus neighbor (or cycle in Monocle) |
| `Alt + Shift + H/J/K/L` | `move_left/down/up/right` | Swap focused window in that direction |

### Layout

| Keys | Command | Action |
| :--- | :--- | :--- |
| `Alt + Enter` | `swap_with_master` | Swap focused window with Master |
| `Alt + R` | `rotate_layout` | Rotate layout 90° clockwise |
| `Alt + M` | `toggle_monocle` | Toggle Monocle mode |
| `Alt + .` / `Alt + -` | `shrink_master` / `grow_master` | Resize Master by `resize_step` (default 2.5%) |
| `Alt + Shift + F` | `toggle_floating` | Toggle floating for focused window |

### Workspaces

Workspaces `1`-`4` are enabled so `Alt+5..9` stay free for other apps. Uncomment `5`-`9` in `config.yaml` and press `Alt+Shift+R` to add them.

| Keys | Command | Action |
| :--- | :--- | :--- |
| `Alt + 1..4` | `focus_workspace` | Switch active monitor to workspace `1`-`4` |
| `Alt + Shift + 1..4` | `move_to_workspace_and_follow` | Move window and switch to workspace |
| `Ctrl + Win + 1..4` | `move_to_workspace` | Move window without following (avoids `AltGr` / `@` conflict) |

### Lifecycle

| Keys | Command | Action |
| :--- | :--- | :--- |
| `Alt + Shift + R` | `reload_config` | Hot-reload `config.yaml` |
| `Alt + Shift + P` | `toggle_pause` | Pause or resume tiling |
| `Alt + Shift + E` | `quit` | Restore hidden windows and exit |
| `Alt + Q` *(disabled)* | `close_window` | Send `WM_CLOSE` to focused window |

Also bindable in YAML: `increase_master_count`, `decrease_master_count`, `focus_monitor_{left,right,up,down}`, `move_to_monitor_{left,right,up,down}`.

## CLI

```text
tessera                               Start in background (%USERPROFILE%\.tessera\config.yaml)
tessera --config <path>               Start with a custom config file
tessera check-config [--config <p>]   Validate config.yaml without running
tessera reset-config [--config <p>]   Back up config to .bak and write defaults
tessera print-default-config          Print default config.yaml to stdout
tessera autostart enable|disable|status
tessera restore                       Unhide all windows recorded in state.json
tessera --version | --help
```

## Configuration

Minimal excerpt from `config.yaml` (the generated file has comments for every option):

```yaml
version: 1

general:
  inner_gap: 8
  outer_gap: 8
  master_ratio: 0.55
  master_count: 1
  resize_step: 0.025
  hide_method: hide        # "hide" or "minimize"
  focused_border_color: "#F97316"  # Comment out to disable (Windows 11)
  show_tray_icon: true

workspaces:
  - name: "1"
  - name: "2"
  - name: "3"
  - name: "4"
  # - name: "5"            # Uncomment to add more (up to 32)

rules:
  - match: { process: "Taskmgr.exe" }
    action: ignore
  - match: { class: "#32770" }
    action: float

keybindings:
  - keys: "alt+h"
    command: focus_left
  - keys: "alt+1"
    command: focus_workspace
    arg: "1"
  # - keys: "alt+q"
  #   command: close_window
```

Unknown fields are rejected (`deny_unknown_fields`).

## Issues & Scope

- **Bugs:** [Bug Report](https://github.com/builtbykev/tessera/issues/new?template=bug_report.yml)
- **Ideas:** [Feature Idea](https://github.com/builtbykev/tessera/issues/new?template=feature_idea.yml) (see [CONTRIBUTING.md](CONTRIBUTING.md) first; global keyboard hooks, admin requirements, network ports, shell execution, and UI extras are out of scope)
- **Security:** Report privately via [GitHub Security Advisories](https://github.com/builtbykev/tessera/security/advisories/new) ([SECURITY.md](SECURITY.md))

## Building from Source

`tessera-core` and `tessera-config` have zero Win32 dependencies (`#![forbid(unsafe_code)]`), so tests and lints run on Linux and Windows:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
cargo build --release --target x86_64-pc-windows-msvc --bin tessera
```

## Support

Tessera is free and open-source. If you find it useful and want to buy me a coffee: [buymeacoffee.com/builtbykev](https://buymeacoffee.com/builtbykev)

## Credits & License

Built by the author together with Antigravity (Google DeepMind) as an AI engineering partner.

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
