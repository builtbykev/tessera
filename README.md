# Tessera

**A security-first, ultra-lightweight Master-Stack & Monocle tiling window manager for Windows — built in Rust.**

[![CI](https://github.com/fjhwajda/tessera/actions/workflows/ci.yml/badge.svg)](https://github.com/fjhwajda/tessera/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Platform: Windows 10/11](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-0078D6.svg)](#installation)
[![Built with Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

> Crisp **Master-Stack & Monocle** tiling with clean declarative **YAML configuration** — built without bloat, without keylogger hooks, without open network ports, and without lost windows.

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
| **Footprint** | Bundled status bars, WebViews, animations | **100% event-driven, 0% idle CPU, single standalone ~600 KB `.exe`** |

---

## Layout Modes at a Glance

```text
  Master-Stack (Default)       Rotated 90° (Alt + R)          Monocle Mode (Alt + M)
  ┌───────────┬─────────┐      ┌─────────────────────┐        ┌─────────────────────┐
  │           │ Stack 1 │      │       Master        │        │                     │
  │  Master   ├─────────┤  ──► ├──────────┬──────────┤        │    Active Window    │
  │           │ Stack 2 │      │ Stack 1  │ Stack 2  │        │  (Alt+J/K to cycle) │
  └───────────┴─────────┘      └──────────┴──────────┘        └─────────────────────┘
```

---

## Features

### Layout & Ergonomics
- **Master-Stack Tiling:** Primary master window alongside an evenly divided stack, with live master ratio resizing via keyboard (`Alt+-` / `Alt+=`) or **direct mouse border dragging** (resize Master ↔ Stack and Stack ↔ Stack across all 4 rotations) and master promotion (`Alt+Enter`).
- **90° Layout Rotation (`Alt+R`):** Cycle smoothly through `MasterLeft` → `MasterTop` → `MasterRight` → `MasterBottom`.
- **Monocle Mode (`Alt+M`):** Give the active window the full usable workspace area and cycle through windows with `Alt+H/J/K/L`.
- **Geometric Focus & Swapping (`Alt+H/J/K/L` & `Alt+Shift+H/J/K/L`):** Spatial neighbor resolution automatically moves focus or swaps windows intuitively across all 4 rotations.
- **Fixed Gaps & Smart Minimum-Size Balancing:** Configurable `inner_gap` and `outer_gap` in YAML with accurate Windows 10/11 drop-shadow compensation (`DWMWA_EXTENDED_FRAME_BOUNDS`). When apps like Microsoft Word or PowerPoint enforce a native Windows minimum height, Tessera **never uses unsafe DLL injection** to force-shrink them — instead, it safely borrows spare height/width from flexible neighboring tiles so gaps stay crisp and windows never overlap into the taskbar.
- **UWP / WinUI & Floating Toggle (`Alt+Shift+F`):** Tiles modern Windows apps (such as Microsoft Store, Settings, and Calculator) automatically upon uncloaking, while letting you detach any window to Floating mode (`Alt+Shift+F`) whenever you want.

### Workspaces & Multi-Monitor
- **Workspaces (`1`–`4` enabled by default, `5`–`9` pre-configured & commented out, up to 32 supported):**
  - Switch workspace (`Alt+1..4`)
  - Move window **and follow** (`Alt+Shift+1..4`)
  - Move window **without following** (`Ctrl+Alt+1..4`)
  - Clean hiding of inactive workspaces (plus optional `minimize` ultra-safe mode).
- **Multi-Monitor & Per-Monitor DPI (`PerMonitorV2`):** Handles mixed scaling (e.g., 100% + 150%) and live monitor connect/disconnect (`WM_DISPLAYCHANGE`).
- **Declarative Window Rules:** Match by process name, window class, or title (`ignore`, `float`, `workspace`) with ReDoS-safe wildcard matching.

### Security & Reliability
- **Hot-Reload (`Alt+Shift+R`):** Reload `config.yaml` live with atomic rollback if a typo or syntax error is detected.
- **Crash-Safe Recovery:** Custom panic hook, Windows shutdown handlers, startup orphan recovery, and emergency `tessera restore`.
- **Transparent Autostart:** Native user-level autostart via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` — starts **only** Tessera itself.
- **Seamless Updates:** Launching a newer `tessera.exe` cleanly hands off from any older running instance and refreshes the autostart binary automatically.
- **Optional Close Window (`Alt+Q`):** Supported via safe `WM_CLOSE`, **disabled by default** in `config.yaml`.

---

## Installation

Tessera runs **100% locally without any server or installer**:

1. Download the latest `tessera.exe` from the [GitHub Releases](https://github.com/fjhwajda/tessera/releases) page (or verify it against `SHA256SUMS.txt`). Zero dependencies — statically linked (no Visual C++ Redistributable required).
2. Double-click `tessera.exe` — it runs silently in the background (no console window) and automatically creates its folder with a clean default configuration at:
   ```text
   %USERPROFILE%\.tessera\config.yaml
   ```
3. *(Optional)* Enable Windows autostart — right-click the **Tessera tray icon** and click **Autostart with Windows** (or run `.\tessera.exe autostart enable`). Tessera automatically copies itself to `%USERPROFILE%\.tessera\tessera.exe` and registers that permanent path in `HKCU\...\Run`, so you can safely delete the downloaded copy from `Downloads`.
4. **Updating Tessera:** Download a newer `tessera.exe` and double-click it — it cleanly hands off from any older running version, automatically refreshes the autostart binary if enabled, and preserves your `config.yaml` (or use **Tray Icon → Reset Config to Default** to back up your config to `.bak` and load fresh defaults).
5. *(Tip for ultra-snappy tiling)* In Windows Settings → *Accessibility → Visual effects*, turning off **Animation effects** eliminates Windows' built-in fade/zoom open animation so new windows snap into their tiled slot instantaneously.

---

## Default Keybindings

All keybindings are fully customizable in `%USERPROFILE%\.tessera\config.yaml` (accessible via **Tray Icon → Open Config Folder**, and every entry in the generated `config.yaml` is documented inline).

### Focus & Window Movement

| Shortcut | YAML Command | What it does |
| :--- | :--- | :--- |
| `Alt + H` | `focus_left` | Focus the window to the left (or previous window in Monocle mode) |
| `Alt + J` | `focus_down` | Focus the window below (or next window in Monocle mode) |
| `Alt + K` | `focus_up` | Focus the window above (or previous window in Monocle mode) |
| `Alt + L` | `focus_right` | Focus the window to the right (or next window in Monocle mode) |
| `Alt + Shift + H` | `move_left` | Move/swap the focused window left (e.g., promote from stack into Master) |
| `Alt + Shift + J` | `move_down` | Move/swap the focused window down (e.g., swap downward inside the stack) |
| `Alt + Shift + K` | `move_up` | Move/swap the focused window up (e.g., swap upward inside the stack) |
| `Alt + Shift + L` | `move_right` | Move/swap the focused window right (e.g., move from Master into the stack) |

### Layout Controls (Master-Stack & Monocle)

| Shortcut | YAML Command | What it does |
| :--- | :--- | :--- |
| `Alt + Enter` | `swap_with_master` | Promote focused stack window to Master (or swap Master with the first stack window) |
| `Alt + R` | `rotate_layout` | Rotate the entire Master-Stack layout 90° clockwise (`Master Left → Top → Right → Bottom`) |
| `Alt + M` | `toggle_monocle` | Toggle Monocle mode (focused window fills the workspace; `Alt+H/J/K/L` cycle through windows) |
| `Alt + -` | `shrink_master` | Shrink the Master area by `resize_step` (default `5%`) |
| `Alt + =` | `grow_master` | Grow the Master area by `resize_step` (default `5%`) |
| `Alt + Shift + F` | `toggle_floating` | Toggle Floating mode for the focused window (detach from or reattach to tiling) |

### Workspaces

Workspaces `1`–`4` are active by default so `Alt+5..9` stay free for other apps. Workspaces `5`–`9` are already pre-written (commented out) in `config.yaml` — just uncomment them and press `Alt+Shift+R` to enable (up to **32 workspaces** supported).

| Shortcut | YAML Command | What it does |
| :--- | :--- | :--- |
| `Alt + 1` .. `Alt + 4` *(5–9 optional)* | `focus_workspace` (`arg: "1"`..`"4"`) | Switch the active monitor to Workspace `1`–`4` (cleanly hides inactive workspace windows) |
| `Alt + Shift + 1` .. `Alt + Shift + 4` *(5–9 optional)* | `move_to_workspace_and_follow` (`arg: "1"`..`"4"`) | Move the focused window to Workspace `1`–`4` **and follow** it there |
| `Ctrl + Alt + 1` .. `Ctrl + Alt + 4` *(5–9 optional)* | `move_to_workspace` (`arg: "1"`..`"4"`) | Send the focused window to Workspace `1`–`4` **without following** (stay on current workspace) |

### Manager Lifecycle & Optional Commands

| Shortcut | YAML Command | What it does |
| :--- | :--- | :--- |
| `Alt + Shift + R` | `reload_config` | Hot-reload `config.yaml` immediately (automatically keeps the active config if YAML has errors) |
| `Alt + Shift + P` | `toggle_pause` | Pause or resume tiling temporarily |
| `Alt + Shift + E` | `quit` | Cleanly restore all hidden windows and exit Tessera |
| `Alt + Q` *(disabled by default)* | `close_window` | Close the focused window safely via `WM_CLOSE` — uncomment in `config.yaml` to enable |

> **Additional bindable YAML commands:** `increase_master_count`, `decrease_master_count`, `focus_monitor_left`, `focus_monitor_right`, `focus_monitor_up`, `focus_monitor_down`, `move_to_monitor_left`, `move_to_monitor_right`, `move_to_monitor_up`, `move_to_monitor_down`.

---

## CLI Commands

```text
tessera                               Run Tessera silently (uses %USERPROFILE%\.tessera\config.yaml)
tessera --config <path>               Run Tessera with a custom YAML config path
tessera check-config [--config <p>]   Validate a config.yaml without starting Tessera
tessera reset-config [--config <p>]   Back up config.yaml to .bak and write fresh defaults
tessera print-default-config          Print the default config.yaml to stdout
tessera autostart enable              Install to %USERPROFILE%\.tessera\tessera.exe & register HKCU\...\Run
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
  # Uncomment to add Workspaces 5-9 (up to 32 supported):
  # - name: "5"

rules:
  - match:
      process: "Taskmgr.exe"
    action: ignore
  - match:
      class: "#32770"      # Standard Windows dialogs
    action: float

keybindings:
  - keys: "alt+h"                      # Focus the window to the left (or previous in Monocle)
    command: focus_left
  - keys: "alt+shift+h"                # Move/swap focused window left (e.g. from stack into Master)
    command: move_left
  - keys: "alt+r"                      # Rotate layout 90° clockwise (Master Left -> Top -> Right -> Bottom)
    command: rotate_layout
  - keys: "alt+m"                      # Toggle Monocle mode (active window fills workspace)
    command: toggle_monocle
  - keys: "alt+shift+f"                # Toggle Floating mode for the focused window
    command: toggle_floating
  - keys: "alt+1"                      # Switch active monitor to Workspace 1
    command: focus_workspace
    arg: "1"
  - keys: "alt+shift+1"                # Move focused window to Workspace 1 and follow
    command: move_to_workspace_and_follow
    arg: "1"
  - keys: "ctrl+alt+1"                 # Send focused window to Workspace 1 without following
    command: move_to_workspace
    arg: "1"
  # Uncomment to enable closing the focused window cleanly via WM_CLOSE:
  # - keys: "alt+q"                    # Close the currently focused window (disabled by default)
  #   command: close_window
```

> Unknown YAML fields are rejected immediately (`deny_unknown_fields`), so typos never silently break your setup.

---

## Bugs, Feature Ideas & Scope Policy

Tessera is intentionally focused on **security, reliability, and minimalism**.

- **Found a bug?** Open a [Bug Report](https://github.com/fjhwajda/tessera/issues/new?template=bug_report.yml).
- **Have an idea?** Submit a [Feature Idea](https://github.com/fjhwajda/tessera/issues/new?template=feature_idea.yml) — please read [CONTRIBUTING.md](CONTRIBUTING.md) first. Ideas that require global keyboard hooks (`WH_KEYBOARD_LL`), elevated privileges, open network ports, shell execution, or UI bloat are intentionally out of scope.
- **Security issue?** Report it privately via [GitHub Security Advisories](https://github.com/fjhwajda/tessera/security/advisories/new) (see [SECURITY.md](SECURITY.md)).

---

## Building from Source & Running Tests

Tessera's architecture separates the pure-Rust core & config crates (`#![forbid(unsafe_code)]`) from the minimal Win32 platform layer, so the entire core and configuration test suite runs on both **Linux** and **Windows**:

```bash
# Run all unit & integration tests (Linux or Windows)
cargo test --workspace

# Run strict Clippy lints
cargo clippy --workspace --all-targets

# Build optimized standalone Windows release binary (on Windows)
cargo build --release --target x86_64-pc-windows-msvc --bin tessera
```

---

## Support

Tessera is completely free and open-source. If you find it useful and ever feel like buying me a coffee, it's always appreciated:

- **Buy Me a Coffee:** [buymeacoffee.com/fjhw](https://buymeacoffee.com/fjhw)

---

## Credits & Co-Creation

Tessera was designed, architected, and built collaboratively by the repository author together with **Antigravity (Google DeepMind)** as an AI engineering partner.

---

## License

Dual-licensed under either of:

- **MIT License** ([LICENSE-MIT](LICENSE-MIT))
- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE))

at your option.
