/// Clean, commented default `config.yaml` generated on first launch.
///
/// Notice that `alt+q` (`close_window`) is commented out (disabled by default)
/// and that no shell command execution exists anywhere in the schema.
pub const DEFAULT_CONFIG_YAML: &str = r##"# Tessera Configuration (https://github.com/YOUR_USERNAME/tessera)
# Strictly declarative: unknown fields are rejected and no external commands can be executed.
version: 1

general:
  # Fixed gaps in pixels (no smart-gap auto removal)
  inner_gap: 8
  outer_gap: 8
  # Fraction of the screen reserved for the master area (0.15 - 0.85)
  master_ratio: 0.55
  # Default number of master windows (1 - 8)
  master_count: 1
  # Ratio step when resizing master (0.01 - 0.40)
  resize_step: 0.05
  # How inactive workspace windows are hidden: "hide" (clean taskbar) or "minimize" (ultra-safe)
  hide_method: hide
  # Show lightweight system tray icon (Reload / Pause / Restore All / Quit)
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
      process: "CalculatorApp.exe"
    action: float
  - match:
      class: "#32770"
    action: float

keybindings:
  # Geometric focus (Vim-style HJKL)
  - keys: "alt+h"
    command: focus_left
  - keys: "alt+j"
    command: focus_down
  - keys: "alt+k"
    command: focus_up
  - keys: "alt+l"
    command: focus_right

  # Geometric swap / move window (works across all 4 rotations)
  - keys: "alt+shift+h"
    command: move_left
  - keys: "alt+shift+j"
    command: move_down
  - keys: "alt+shift+k"
    command: move_up
  - keys: "alt+shift+l"
    command: move_right

  # Krohnkite / dwm layout controls
  - keys: "alt+enter"
    command: swap_with_master
  - keys: "alt+r"
    command: rotate_layout
  - keys: "alt+m"
    command: toggle_monocle
  - keys: "alt+-"
    command: shrink_master
  - keys: "alt+="
    command: grow_master
  - keys: "alt+shift+f"
    command: toggle_floating

  # Switch workspaces (Alt + 1..4)
  - keys: "alt+1"
    command: focus_workspace
    arg: "1"
  - keys: "alt+2"
    command: focus_workspace
    arg: "2"
  - keys: "alt+3"
    command: focus_workspace
    arg: "3"
  - keys: "alt+4"
    command: focus_workspace
    arg: "4"

  # Move focused window to workspace AND follow (Alt + Shift + 1..4)
  - keys: "alt+shift+1"
    command: move_to_workspace_and_follow
    arg: "1"
  - keys: "alt+shift+2"
    command: move_to_workspace_and_follow
    arg: "2"
  - keys: "alt+shift+3"
    command: move_to_workspace_and_follow
    arg: "3"
  - keys: "alt+shift+4"
    command: move_to_workspace_and_follow
    arg: "4"

  # Move focused window to workspace WITHOUT following (Ctrl + Alt + 1..4)
  - keys: "ctrl+alt+1"
    command: move_to_workspace
    arg: "1"
  - keys: "ctrl+alt+2"
    command: move_to_workspace
    arg: "2"
  - keys: "ctrl+alt+3"
    command: move_to_workspace
    arg: "3"
  - keys: "ctrl+alt+4"
    command: move_to_workspace
    arg: "4"

  # Manager lifecycle
  - keys: "alt+shift+r"
    command: reload_config
  - keys: "alt+shift+p"
    command: toggle_pause
  - keys: "alt+shift+e"
    command: quit

  # Optional: Close focused window safely via WM_CLOSE (disabled by default).
  # Uncomment both lines below to enable Alt+Q:
  # - keys: "alt+q"
  #   command: close_window
"##;
