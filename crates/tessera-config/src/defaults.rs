/// Clean, commented default `config.yaml` generated on first launch.
///
/// Notice that `alt+q` (`close_window`) is commented out (disabled by default)
/// and that no shell command execution exists anywhere in the schema.
pub const DEFAULT_CONFIG_YAML: &str = r##"# Tessera Configuration (https://github.com/builtbykev/tessera)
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
  resize_step: 0.025
  # How inactive workspace windows are hidden: "hide" (clean taskbar) or "minimize" (ultra-safe)
  hide_method: hide
  # Colored border around the focused window (Windows 11 native DWMWA_BORDER_COLOR, hex "#RRGGBB").
  # Change to any hex color, or comment out this line to disable. Ignored silently on Windows 10.
  focused_border_color: "#F97316"
  # Show lightweight system tray icon (Reload / Pause / Restore All / Quit)
  show_tray_icon: true

workspaces:
  - name: "1"
  - name: "2"
  - name: "3"
  - name: "4"
  # Optional extra workspaces (up to 32 supported).
  # Uncomment any workspace below AND its matching keybindings to enable:
  # - name: "5"
  # - name: "6"
  # - name: "7"
  # - name: "8"
  # - name: "9"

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
  # Supported modifiers (combine with "+", case-insensitive):
  #   alt              - Alt key
  #   ctrl  (control)  - Control key
  #   shift            - Shift key
  #   win   (super/meta) - Windows key
  # Note: Avoid "ctrl+alt+<key>" on European/Swiss keyboards because Windows treats AltGr as Ctrl+Alt
  # (e.g. AltGr+2 types "@" on CH keyboards).

  # --- Focus navigation (geometric Vim-style HJKL; cycles windows in Monocle mode) ---
  - keys: "alt+h"                      # Focus the window to the left (or previous window in Monocle)
    command: focus_left
  - keys: "alt+j"                      # Focus the window below (or next window in Monocle)
    command: focus_down
  - keys: "alt+k"                      # Focus the window above (or previous window in Monocle)
    command: focus_up
  - keys: "alt+l"                      # Focus the window to the right (or next window in Monocle)
    command: focus_right

  # --- Window swapping / moving (geometric across all 4 rotations) ---
  - keys: "alt+shift+h"                # Move/swap focused window left (e.g. from stack into Master)
    command: move_left
  - keys: "alt+shift+j"                # Move/swap focused window down (e.g. swap down in the stack)
    command: move_down
  - keys: "alt+shift+k"                # Move/swap focused window up (e.g. swap up in the stack)
    command: move_up
  - keys: "alt+shift+l"                # Move/swap focused window right (e.g. from Master into stack)
    command: move_right

  # --- Master-Stack & Monocle layout controls ---
  - keys: "alt+enter"                  # Promote focused stack window to Master (or swap Master with first stack window)
    command: swap_with_master
  - keys: "alt+r"                      # Rotate layout 90 degrees clockwise (Master Left -> Top -> Right -> Bottom)
    command: rotate_layout
  - keys: "alt+m"                      # Toggle Monocle mode (focused window fills workspace; Alt+H/J/K/L cycle windows)
    command: toggle_monocle
  - keys: "alt+."                      # Shrink the Master area width/height by resize_step
    command: shrink_master
  - keys: "alt+-"                      # Grow the Master area width/height by resize_step
    command: grow_master
  - keys: "alt+shift+f"                # Toggle Floating mode for the focused window (detach from / reattach to tiling)
    command: toggle_floating

  # --- Switch workspaces (Alt + 1..4; uncomment 5..9 if enabled above) ---
  - keys: "alt+1"                      # Switch active monitor to Workspace 1
    command: focus_workspace
    arg: "1"
  - keys: "alt+2"                      # Switch active monitor to Workspace 2
    command: focus_workspace
    arg: "2"
  - keys: "alt+3"                      # Switch active monitor to Workspace 3
    command: focus_workspace
    arg: "3"
  - keys: "alt+4"                      # Switch active monitor to Workspace 4
    command: focus_workspace
    arg: "4"
  # - keys: "alt+5"                    # Switch active monitor to Workspace 5
  #   command: focus_workspace
  #   arg: "5"
  # - keys: "alt+6"                    # Switch active monitor to Workspace 6
  #   command: focus_workspace
  #   arg: "6"
  # - keys: "alt+7"                    # Switch active monitor to Workspace 7
  #   command: focus_workspace
  #   arg: "7"
  # - keys: "alt+8"                    # Switch active monitor to Workspace 8
  #   command: focus_workspace
  #   arg: "8"
  # - keys: "alt+9"                    # Switch active monitor to Workspace 9
  #   command: focus_workspace
  #   arg: "9"

  # --- Move focused window to workspace AND follow (Alt + Shift + 1..4; uncomment 5..9 if enabled) ---
  - keys: "alt+shift+1"                # Move focused window to Workspace 1 and switch to Workspace 1
    command: move_to_workspace_and_follow
    arg: "1"
  - keys: "alt+shift+2"                # Move focused window to Workspace 2 and switch to Workspace 2
    command: move_to_workspace_and_follow
    arg: "2"
  - keys: "alt+shift+3"                # Move focused window to Workspace 3 and switch to Workspace 3
    command: move_to_workspace_and_follow
    arg: "3"
  - keys: "alt+shift+4"                # Move focused window to Workspace 4 and switch to Workspace 4
    command: move_to_workspace_and_follow
    arg: "4"
  # - keys: "alt+shift+5"              # Move focused window to Workspace 5 and switch to Workspace 5
  #   command: move_to_workspace_and_follow
  #   arg: "5"
  # - keys: "alt+shift+6"              # Move focused window to Workspace 6 and switch to Workspace 6
  #   command: move_to_workspace_and_follow
  #   arg: "6"
  # - keys: "alt+shift+7"              # Move focused window to Workspace 7 and switch to Workspace 7
  #   command: move_to_workspace_and_follow
  #   arg: "7"
  # - keys: "alt+shift+8"              # Move focused window to Workspace 8 and switch to Workspace 8
  #   command: move_to_workspace_and_follow
  #   arg: "8"
  # - keys: "alt+shift+9"              # Move focused window to Workspace 9 and switch to Workspace 9
  #   command: move_to_workspace_and_follow
  #   arg: "9"

  # --- Move focused window to workspace WITHOUT following (Ctrl + Win + 1..4; avoids AltGr / @) ---
  - keys: "ctrl+win+1"                 # Send focused window to Workspace 1 while staying on current workspace
    command: move_to_workspace
    arg: "1"
  - keys: "ctrl+win+2"                 # Send focused window to Workspace 2 while staying on current workspace
    command: move_to_workspace
    arg: "2"
  - keys: "ctrl+win+3"                 # Send focused window to Workspace 3 while staying on current workspace
    command: move_to_workspace
    arg: "3"
  - keys: "ctrl+win+4"                 # Send focused window to Workspace 4 while staying on current workspace
    command: move_to_workspace
    arg: "4"
  # - keys: "ctrl+win+5"               # Send focused window to Workspace 5 while staying on current workspace
  #   command: move_to_workspace
  #   arg: "5"
  # - keys: "ctrl+win+6"               # Send focused window to Workspace 6 while staying on current workspace
  #   command: move_to_workspace
  #   arg: "6"
  # - keys: "ctrl+win+7"               # Send focused window to Workspace 7 while staying on current workspace
  #   command: move_to_workspace
  #   arg: "7"
  # - keys: "ctrl+win+8"               # Send focused window to Workspace 8 while staying on current workspace
  #   command: move_to_workspace
  #   arg: "8"
  # - keys: "ctrl+win+9"               # Send focused window to Workspace 9 while staying on current workspace
  #   command: move_to_workspace
  #   arg: "9"

  # --- Manager lifecycle ---
  - keys: "alt+shift+r"                # Hot-reload config.yaml without restarting (keeps old config on error)
    command: reload_config
  - keys: "alt+shift+p"                # Pause or resume tiling temporarily
    command: toggle_pause
  - keys: "alt+shift+e"                # Restore all hidden windows cleanly and quit Tessera
    command: quit

  # --- Optional: Close focused window (disabled by default) ---
  # Uncomment both lines below to enable Alt+Q (sends a safe WM_CLOSE so apps can prompt to save):
  # - keys: "alt+q"                    # Close the currently focused window cleanly via WM_CLOSE
  #   command: close_window
"##;
