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
| Hotkeys | Global keyboard hook (sees every keystroke) | Native `RegisterHotKey` (Windows), compositor shortcuts (KDE), Carbon `RegisterEventHotKey` (macOS) |
| Network / IPC | Local WebSocket or HTTP server | None. 100% offline, zero open ports |
| Config | Allows `shell-exec` commands in config | Passive YAML only (`deny_unknown_fields`, 64 KiB cap, no command execution) |
| Privileges | Often needs Admin/root or UIPI workarounds | Standard user only (no admin/root) |
| Memory safety | FFI mixed with layout logic | `#![forbid(unsafe_code)]` in `core`, `config` & entrypoints; `unsafe` isolated in OS crates |
| Recovery | Crashes can leave windows hidden | Atomic `state.json` journal & `tessera restore` (Windows); panic restore (Windows/macOS); native KWin (KDE) |
| Footprint | Status bars, WebViews, animations | Event-driven, 0% idle CPU, ~750 KB `.exe` (Windows), ~650 KB binary (macOS), native KWin script (KDE) |

## Installation

### Windows 10/11

Install via [Scoop](https://scoop.sh/):

```powershell
scoop bucket add builtbykev https://github.com/builtbykev/scoop-bucket
scoop install tessera
```

Or download `tessera.exe` from [Releases](https://github.com/builtbykev/tessera/releases) (static binary, no dependencies; verify with `SHA256SUMS.txt`):

1. Double-click `tessera.exe` — creates `%USERPROFILE%\.tessera\config.yaml` and runs silently in the tray.
2. *(Optional)* Tray menu → **Autostart with Windows** (or `.\tessera.exe autostart enable`).
3. **Updating:** Run `scoop update tessera` or launch the new `tessera.exe` (keeps your `config.yaml`). Use **Reset Config to Default** in the tray menu if needed (saves a `.bak`).

Tip: Disabling **Animation effects** (*Windows Settings → Accessibility → Visual effects*) removes fade/zoom transitions.

### KDE Plasma 6 (Linux Wayland)

Install from the [KDE Store](https://store.kde.org/p/2385378/) (*System Settings → Window Management → KWin Scripts → Get New...* → **Tessera**), or download `tessera-kwin.kwinscript` from [Releases](https://github.com/builtbykev/tessera/releases):

```bash
kpackagetool6 -t KWin/Script -i tessera-kwin.kwinscript
```

Enable **Tessera** in *KWin Scripts* (click the gear icon for gaps, ratio, and ignored classes; see [integrations/tessera-kwin/README.md](integrations/tessera-kwin/README.md)).

### macOS (Apple Silicon, Experimental)

Built 100% in Rust using native Accessibility (`AXUIElement`) and Carbon hotkeys (no `CGEventTap` keylogger, no root, no open ports). Community testing on real Apple hardware is welcome.

Download `tessera-macos-aarch64` from [Releases](https://github.com/builtbykev/tessera/releases), then run in Terminal:

```bash
xattr -dr com.apple.quarantine tessera-macos-aarch64
codesign --force -s - tessera-macos-aarch64
chmod +x tessera-macos-aarch64
./tessera-macos-aarch64
```

Grant Accessibility permission (*System Settings → Privacy & Security → Accessibility* — for the current standalone binary, enable **Terminal.app**). Config lives at `~/.tessera/config.yaml`.

## Layout Modes

```text
  Master-Stack               6 windows                  10 windows (7+ splits 1)
  ┌───────────┬─────────┐    ┌───────────┬─────────┐    ┌───────────┬─────────┐
  │           │    2    │    │           │    2    │    │     1     │    2    │
  │           │         │    │           ├────┬────┤    ├─────┬─────┼────┬────┤
  │     1     ├─────────┤ -> │     1     │ 3  │ 4  │ -> │  7  │  9  │ 3  │ 4  │
  │           │    3    │    │           ├────┼────┤    ├─────┼─────┼────┼────┤
  │           │         │    │           │ 6  │ 5  │    │  8  │ 10  │ 6  │ 5  │
  └───────────┴─────────┘    └───────────┴────┴────┘    └─────┴─────┴────┴────┘
```

## Features

- **Balanced Master-Stack + Dwindle:** Keeps window `1` full height up to 6 windows (2×2 grid below `2`). From window `7` onward, `1` splits dynamically without shifting existing stack panes.
- **Resize, rotate & Monocle:** Adjust splits with `Alt+.` / `Alt+-` or mouse dragging (stack resizes never shift Master); rotate 90° (`Alt+R`) or toggle Monocle (`Alt+M`).
- **Drag & floating:** Swap windows by dragging titlebars (or drop onto Master's top/bottom edge to split); toggle floating with `Alt+Shift+F`.
- **Smart spacing & borders:** Fixed `inner_gap` / `outer_gap`, minimum-size balancing, DWM shadow compensation, and native Windows 11 focus border (`#F97316`, optional).
- **Workspaces & displays:** Workspaces `1`-`4` enabled (`5`-`9` commented out, up to 32) on Windows/macOS; native Virtual Desktops & Activities on KDE; multi-monitor with DPI scaling.
- **Rules & hot-reload:** Wildcard rules (`ignore`, `float`, `workspace`) and instant config reload (`Alt+Shift+R`) with rollback on invalid YAML.

## Keybindings

On macOS, `Alt` = Option and `Win` = Command. All KDE shortcuts can be remapped in *System Settings → Shortcuts → Tessera*.

| Keys | Command | Action |
| :--- | :--- | :--- |
| `Alt + H/J/K/L` | `focus_left/down/up/right` | Focus neighbor (or cycle in Monocle) |
| `Alt + Shift + H/J/K/L` | `move_left/down/up/right` | Swap focused window in that direction |
| `Alt + Enter` | `swap_with_master` | Swap focused window with Master |
| `Alt + R` | `rotate_layout` | Rotate layout 90° clockwise |
| `Alt + M` | `toggle_monocle` | Toggle Monocle mode |
| `Alt + .` / `Alt + -` | `shrink_master` / `grow_master` | Resize Master by `resize_step` (default 2.5%) |
| `Alt + Shift + F` | `toggle_floating` | Toggle floating for focused window |
| `Alt + 1..4` | `focus_workspace` | Switch workspace *(Windows/macOS)* |
| `Alt + Shift + 1..4` | `move_to_workspace_and_follow` | Move window & switch *(Windows/macOS)* |
| `Ctrl + Win + 1..4` | `move_to_workspace` | Move window without following (avoids `AltGr` / `@` conflict) |
| `Alt + Shift + R` | `reload_config` | Reload config / retile active screen (KDE) |
| `Alt + Shift + P` | `toggle_pause` | Pause or resume tiling |
| `Alt + Shift + E` | `quit` | Restore hidden windows and exit *(Windows/macOS)* |
| `Alt + Q` *(disabled)* | `close_window` | Send close request *(Windows/macOS)* |

Also bindable in YAML: `increase_master_count`, `decrease_master_count`, `focus_monitor_{left,right,up,down}`, `move_to_monitor_{left,right,up,down}`.

## CLI

For Windows (`tessera`) and macOS (`tessera-macos`):

```text
tessera                               Start in background (~/.tessera/config.yaml)
tessera --config <path>               Start with a custom config file
tessera check-config [--config <p>]   Validate config.yaml without running
tessera reset-config [--config <p>]   Back up config to .bak and write defaults
tessera print-default-config          Print default config.yaml to stdout
tessera autostart enable|disable|status   (Windows)
tessera restore                       Unhide windows recorded in state.json (Windows)
tessera --version | --help
```

## Configuration

Windows and macOS read `~/.tessera/config.yaml` (macOS defaults to `hide_method: minimize`). KDE Plasma 6 uses its built-in settings UI inside *KWin Scripts*. Minimal excerpt:

```yaml
version: 1

general:
  inner_gap: 8
  outer_gap: 8
  master_ratio: 0.55
  master_count: 1
  resize_step: 0.025
  hide_method: hide        # "hide" or "minimize" (Windows)
  focused_border_color: "#F97316"  # Comment out to disable (Windows 11)
  show_tray_icon: true

workspaces:
  - name: "1"
  - name: "2"
  - name: "3"
  - name: "4"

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
