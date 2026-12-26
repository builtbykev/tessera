# Tessera

A lightweight Master-Stack, Dwindle, and Monocle tiling window manager for Windows, Linux (KDE Plasma 6), and macOS (experimental).

[![CI](https://github.com/builtbykev/tessera/actions/workflows/ci.yml/badge.svg)](https://github.com/builtbykev/tessera/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Platform: Windows, KDE & macOS](https://img.shields.io/badge/platform-Windows%2010%2F11%20%7C%20KDE%206%20%7C%20macOS%20(exp)-0078D6.svg)](#installation)
[![Built with Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

Declarative config, no open ports, no global keyboard hooks, and crash-safe window recovery.

![Tessera tiling layout on KDE Plasma 6 Wayland](assets/preview.jpg)

## Why Tessera?

Most tiling window managers trade simplicity or security for extra features. Tessera keeps things minimal:

| Area | Typical TWM | Tessera |
| :--- | :--- | :--- |
| Hotkeys | Global keyboard hook (sees every keystroke) | Native `RegisterHotKey` on Windows; compositor shortcuts on Linux |
| Network / IPC | Local WebSocket or HTTP server | None. 100% offline, zero open ports |
| Config | Allows `shell-exec` commands in config | Passive config only (`deny_unknown_fields`, 64 KiB cap, no command execution) |
| Privileges | Often needs Admin/root or UIPI workarounds | Standard user only (ignores elevated windows) |
| Memory safety | FFI mixed with layout logic | `#![forbid(unsafe_code)]` in `core` and `config`; `unsafe` isolated in `tessera-win32` |
| Recovery | Crashes can leave windows hidden | Atomic `state.json` journal, panic hook, and `tessera restore` |
| Footprint | Status bars, WebViews, animations | Event-driven, 0% idle CPU, standalone ~700 KB `.exe` (Windows) & native compositor scripts (Linux) |

## Installation

### Windows 10/11

Install via [Scoop](https://scoop.sh/):

```powershell
scoop bucket add builtbykev https://github.com/builtbykev/scoop-bucket
scoop install tessera
```

Or download `tessera.exe` directly from [Releases](https://github.com/builtbykev/tessera/releases) (no installer or runtime dependencies required, statically linked; verify with `SHA256SUMS.txt`):

1. Double-click `tessera.exe`. It runs silently in the background and creates:
   ```text
   %USERPROFILE%\.tessera\config.yaml
   ```
2. *(Optional)* Right-click the tray icon → **Autostart with Windows** (or run `.\tessera.exe autostart enable`). Tessera copies itself to `%USERPROFILE%\.tessera\tessera.exe` and registers `HKCU\...\Run`.
3. **Updating:** Launch the new `tessera.exe` (or run `scoop update tessera`). It replaces the older instance cleanly and keeps your `config.yaml`. Use **Reset Config to Default** from the tray menu to regenerate defaults (saves a `.bak`).

Tip: Disabling **Animation effects** in Windows Settings (*Accessibility → Visual effects*) removes fade/zoom transitions when windows tile.

### KDE Plasma 6 (Linux Wayland)

Install directly from the [KDE Store](https://store.kde.org/p/2385378/) (*System Settings → Window Management → KWin Scripts → Get New...* and search for **Tessera**).

Or download `tessera-kwin.kwinscript` from [Releases](https://github.com/builtbykev/tessera/releases), then run:

```bash
kpackagetool6 -t KWin/Script -i tessera-kwin.kwinscript
```

Enable **Tessera** in *System Settings → Window Management → KWin Scripts* (see [integrations/tessera-kwin/README.md](integrations/tessera-kwin/README.md)).

### macOS (Apple Silicon, Experimental)

Built 100% in Rust using native Accessibility (`AXUIElement`) and Carbon `RegisterEventHotKey` (no `CGEventTap` keylogger, no root, no open ports). CI-compiled on `macos-latest` — community testing on real Apple hardware welcome.

Download `tessera-macos-aarch64` from [Releases](https://github.com/builtbykev/tessera/releases), then run:

```bash
chmod +x tessera-macos-aarch64
./tessera-macos-aarch64
```

Grant Accessibility permission when prompted (*System Settings → Privacy & Security → Accessibility*). Config lives at `~/.tessera/config.yaml` (`alt` = Option, `ctrl` = Control, `shift` = Shift, `win` = Command).

## Layout Modes

```text
  Master-Stack (default)       Rotated 90° (Alt+R)            Monocle (Alt+M)
  ┌───────────┬─────────┐      ┌─────────────────────┐        ┌─────────────────────┐
  │           │ Stack 1 │      │       Master        │        │                     │
  │  Master   ├─────────┤  ->  ├──────────┬──────────┤        │    Active Window    │
  │           │ Stack 2 │      │ Stack 1  │ Stack 2  │        │  (Alt+H/J/K/L)      │
  └───────────┴─────────┘      └──────────┴──────────┘        └─────────────────────┘

  6 windows (symmetric grid)   10 windows (7+ balances Master)
  ┌───────────┬─────────┐      ┌───────────┬─────────┐
  │           │    2    │      │     1     │    2    │
  │           ├────┬────┤      ├─────┬─────┼────┬────┤
  │     1     │ 3  │ 4  │  ->  │  7  │  9  │ 3  │ 4  │
  │           ├────┼────┤      ├─────┼─────┼────┼────┤
  │           │ 6  │ 5  │      │  8  │ 10  │ 6  │ 5  │
  └───────────┴────┴────┘      └─────┴─────┴────┴────┘
```

## Features

**Layout**
- **Master-Stack + Dwindle:** Keeps Master full height up to 6 windows (clean 2×2 grid below `W2`). From window 7 onward, Master splits horizontally and balances overflow tiles without shifting existing windows.
- **Resize & drag:** Adjust splits with `Alt+.` / `Alt+-` or mouse border dragging; drag a titlebar onto another window to swap, or onto Master's top/bottom edge to split it.
- **Rotate & Monocle:** 90° clockwise rotation (`Alt+R`) and full-area Monocle mode (`Alt+M`).
- **Geometric navigation:** `Alt+H/J/K/L` focus and `Alt+Shift+H/J/K/L` swap based on actual screen position; `Alt+Shift+F` toggles floating.
- **Smart spacing:** Fixed `inner_gap` / `outer_gap`, DWM drop-shadow compensation, and minimum-size balancing (no DLL injection, no taskbar overlap).
- **Focus border (Windows 11):** Native `DWMWA_BORDER_COLOR` (`#F97316` default; customizable or comment out to disable; ignored on Windows 10).

**Workspaces & Displays**
- Workspaces `1`-`4` enabled (`5`-`9` commented out, up to 32 supported) with `hide` or `minimize` mode (Windows).
- Multi-monitor with `PerMonitorV2` DPI scaling and live display-change handling.
- App coverage for UWP/WinUI windows on Windows and native Wayland windows on KDE Plasma 6.
- Window rules by process, class, or title (`ignore`, `float`, `workspace`) using ReDoS-safe wildcards.

**Config & Safety**
- Hot-reload (`Alt+Shift+R`) with rollback on invalid YAML and seamless updates when launching a newer binary.
- Panic hook, shutdown handling, orphan recovery, and `tessera restore`.
- Optional `close_window` (`Alt+Q` via `WM_CLOSE`), disabled by default.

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

Tessera is free and open-source. If it makes your work a little better, feel free to support me: [buymeacoffee.com/builtbykev](https://buymeacoffee.com/builtbykev)

## Credits & License

Built by the author together with Antigravity (Google DeepMind) as an AI engineering partner.

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
