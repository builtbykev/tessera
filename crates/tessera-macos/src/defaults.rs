/// Default `config.yaml` generated on first launch on macOS.
///
/// Uses the exact same strictly validated schema as Windows (`tessera-config`):
/// `alt` maps to Option, `ctrl` to Control, `shift` to Shift, and `win`/`meta` to Command.
/// No shell execution, no open ports, no `CGEventTap` keylogger.
pub const DEFAULT_MACOS_CONFIG_YAML: &str = r#"# Tessera for macOS Configuration (https://github.com/builtbykev/tessera)
# Strictly declarative: unknown fields are rejected and no external commands can be executed.
version: 1

general:
  inner_gap: 8
  outer_gap: 8
  master_ratio: 0.55
  master_count: 1
  resize_step: 0.025
  # macOS uses AXMinimized cleanly for inactive workspaces (no private APIs).
  hide_method: minimize
  show_tray_icon: false

workspaces:
  - name: "1"
  - name: "2"
  - name: "3"
  - name: "4"

rules:
  - match:
      process: "System Settings"
    action: float
  - match:
      process: "Calculator"
    action: float
  - match:
      process: "Activity Monitor"
    action: ignore

keybindings:
  # Modifiers on macOS:
  #   alt   = Option
  #   ctrl  = Control
  #   shift = Shift
  #   win   = Command (aliases: super, meta)

  # --- Focus navigation ---
  - keys: "alt+h"
    command: focus_left
  - keys: "alt+j"
    command: focus_down
  - keys: "alt+k"
    command: focus_up
  - keys: "alt+l"
    command: focus_right

  # --- Window swapping / moving ---
  - keys: "alt+shift+h"
    command: move_left
  - keys: "alt+shift+j"
    command: move_down
  - keys: "alt+shift+k"
    command: move_up
  - keys: "alt+shift+l"
    command: move_right

  # --- Master-Stack, Dwindle & Monocle ---
  - keys: "alt+enter"
    command: swap_with_master
  - keys: "alt+r"
    command: rotate_layout
  - keys: "alt+m"
    command: toggle_monocle
  - keys: "alt+."
    command: shrink_master
  - keys: "alt+-"
    command: grow_master
  - keys: "alt+shift+f"
    command: toggle_floating

  # --- Workspaces (Option + 1..4) ---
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

  # --- Move window to workspace and follow (Option + Shift + 1..4) ---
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

  # --- Move window to workspace without following (Control + Command + 1..4) ---
  - keys: "ctrl+win+1"
    command: move_to_workspace
    arg: "1"
  - keys: "ctrl+win+2"
    command: move_to_workspace
    arg: "2"
  - keys: "ctrl+win+3"
    command: move_to_workspace
    arg: "3"
  - keys: "ctrl+win+4"
    command: move_to_workspace
    arg: "4"

  # --- Lifecycle ---
  - keys: "alt+shift+r"
    command: reload_config
  - keys: "alt+shift+p"
    command: toggle_pause
  - keys: "alt+shift+e"
    command: quit
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_config::TesseraConfig;

    #[test]
    fn default_macos_config_yaml_is_valid() {
        let cfg = TesseraConfig::parse_yaml(DEFAULT_MACOS_CONFIG_YAML);
        assert!(cfg.is_ok(), "invalid macOS default config: {:?}", cfg.err());
    }
}
