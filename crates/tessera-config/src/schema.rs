use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use tessera_core::layout::{MAX_MASTER_RATIO, MIN_MASTER_RATIO};
use tessera_core::{
    Command, Direction, EngineConfig, HideMethod, RuleAction, RuleMatch, WindowRule,
};
use thiserror::Error;

use crate::hotkey::{parse_hotkey, HotkeyParseError, HotkeySpec};

/// Maximum permitted `config.yaml` file size (64 KiB) to guard against `DoS` / YAML bombs.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;
/// Currently supported configuration schema version.
pub const SUPPORTED_CONFIG_VERSION: u32 = 1;

const MAX_WORKSPACES: usize = 32;
const MAX_RULES: usize = 256;
const MAX_KEYBINDINGS: usize = 256;
const MAX_GAP_PX: i32 = 200;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file `{path}`: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "config exceeds maximum allowed size of {MAX_CONFIG_BYTES} bytes (got {actual} bytes)"
    )]
    TooLarge { actual: usize },
    #[error("invalid YAML syntax or unknown field: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("unsupported config version {found}; expected {SUPPORTED_CONFIG_VERSION}")]
    UnsupportedVersion { found: u32 },
    #[error("validation error: {0}")]
    Validation(String),
    #[error("invalid hotkey: {0}")]
    Hotkey(#[from] HotkeyParseError),
}

const MAX_STRING_BYTES: usize = 512;

fn deserialize_bounded_vec<'de, D, T, const MAX: usize>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct BoundedVecVisitor<T, const MAX: usize>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const MAX: usize> serde::de::Visitor<'de>
        for BoundedVecVisitor<T, MAX>
    {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "a sequence with at most {MAX} items")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut out = Vec::new();
            while let Some(item) = seq.next_element()? {
                if out.len() >= MAX {
                    return Err(serde::de::Error::custom(format!(
                        "sequence exceeds maximum of {MAX} items"
                    )));
                }
                out.push(item);
            }
            Ok(out)
        }
    }

    d.deserialize_seq(BoundedVecVisitor::<T, MAX>(std::marker::PhantomData))
}

fn deserialize_bounded_string<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct BoundedStringVisitor;

    impl serde::de::Visitor<'_> for BoundedStringVisitor {
        type Value = String;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "a string of at most {MAX_STRING_BYTES} bytes")
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<String, E> {
            if v.len() > MAX_STRING_BYTES {
                return Err(E::custom(format!(
                    "string exceeds maximum of {MAX_STRING_BYTES} bytes"
                )));
            }
            Ok(v.to_owned())
        }

        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<String, E> {
            if v.len() > MAX_STRING_BYTES {
                return Err(E::custom(format!(
                    "string exceeds maximum of {MAX_STRING_BYTES} bytes"
                )));
            }
            Ok(v)
        }
    }

    d.deserialize_string(BoundedStringVisitor)
}

fn deserialize_bounded_opt_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct OptBoundedStringVisitor;

    impl<'de> serde::de::Visitor<'de> for OptBoundedStringVisitor {
        type Value = Option<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "an optional string of at most {MAX_STRING_BYTES} bytes")
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Option<String>, E> {
            Ok(None)
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Option<String>, E> {
            Ok(None)
        }

        fn visit_some<D2: serde::Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Option<String>, D2::Error> {
            deserialize_bounded_string(deserializer).map(Some)
        }
    }

    d.deserialize_option(OptBoundedStringVisitor)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    version: u32,
    #[serde(default)]
    general: RawGeneral,
    #[serde(deserialize_with = "deserialize_bounded_vec::<_, _, MAX_WORKSPACES>")]
    workspaces: Vec<RawWorkspace>,
    #[serde(
        default,
        deserialize_with = "deserialize_bounded_vec::<_, _, MAX_RULES>"
    )]
    rules: Vec<RawRule>,
    #[serde(
        default,
        deserialize_with = "deserialize_bounded_vec::<_, _, MAX_KEYBINDINGS>"
    )]
    keybindings: Vec<RawKeybinding>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGeneral {
    #[serde(default = "default_gap")]
    inner_gap: i32,
    #[serde(default = "default_gap")]
    outer_gap: i32,
    #[serde(default = "default_master_ratio")]
    master_ratio: f32,
    #[serde(default = "default_master_count")]
    master_count: usize,
    #[serde(default = "default_resize_step")]
    resize_step: f32,
    #[serde(default)]
    hide_method: RawHideMethod,
    #[serde(default, deserialize_with = "deserialize_bounded_opt_string")]
    focused_border_color: Option<String>,
    #[serde(default = "default_true")]
    show_tray_icon: bool,
}

impl Default for RawGeneral {
    fn default() -> Self {
        Self {
            inner_gap: default_gap(),
            outer_gap: default_gap(),
            master_ratio: default_master_ratio(),
            master_count: default_master_count(),
            resize_step: default_resize_step(),
            hide_method: RawHideMethod::Hide,
            focused_border_color: None,
            show_tray_icon: true,
        }
    }
}

const fn default_gap() -> i32 {
    8
}
const fn default_master_ratio() -> f32 {
    0.55
}
const fn default_master_count() -> usize {
    1
}
const fn default_resize_step() -> f32 {
    0.025
}
const fn default_true() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawHideMethod {
    #[default]
    Hide,
    Minimize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkspace {
    #[serde(deserialize_with = "deserialize_bounded_string")]
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    #[serde(rename = "match")]
    matcher: RawRuleMatch,
    action: RawRuleAction,
    #[serde(default, deserialize_with = "deserialize_bounded_opt_string")]
    workspace: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRuleMatch {
    #[serde(default, deserialize_with = "deserialize_bounded_opt_string")]
    process: Option<String>,
    #[serde(default, deserialize_with = "deserialize_bounded_opt_string")]
    class: Option<String>,
    #[serde(default, deserialize_with = "deserialize_bounded_opt_string")]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawRuleAction {
    Ignore,
    Float,
    Workspace,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKeybinding {
    #[serde(deserialize_with = "deserialize_bounded_string")]
    keys: String,
    command: RawCommandName,
    #[serde(default, deserialize_with = "deserialize_bounded_opt_string")]
    arg: Option<String>,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum RawCommandName {
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    SwapWithMaster,
    RotateLayout,
    ToggleMonocle,
    GrowMaster,
    ShrinkMaster,
    IncreaseMasterCount,
    DecreaseMasterCount,
    ToggleFloating,
    FocusWorkspace,
    MoveToWorkspace,
    MoveToWorkspaceAndFollow,
    FocusMonitorLeft,
    FocusMonitorRight,
    FocusMonitorUp,
    FocusMonitorDown,
    MoveToMonitorLeft,
    MoveToMonitorRight,
    MoveToMonitorUp,
    MoveToMonitorDown,
    CloseWindow,
    ReloadConfig,
    TogglePause,
    Quit,
}

/// Validated keybinding linking a [`HotkeySpec`] to a core [`Command`].
#[derive(Debug, Clone, PartialEq)]
pub struct KeybindingConfig {
    pub raw_keys: String,
    pub hotkey: HotkeySpec,
    pub command: Command,
}

/// Fully validated, ready-to-use Tessera configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct TesseraConfig {
    pub engine: EngineConfig,
    pub workspaces: Vec<String>,
    pub keybindings: Vec<KeybindingConfig>,
    pub show_tray_icon: bool,
}

impl TesseraConfig {
    /// Loads and strictly validates a YAML config from disk with a 64 KiB read cap.
    /// Reads via a bounded handle to prevent TOCTOU races and unbounded reads on special files.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let mut opts = fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            #[cfg(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd"
            ))]
            const O_NONBLOCK: i32 = 0x0004;
            #[cfg(not(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd"
            )))]
            const O_NONBLOCK: i32 = 0o4000;
            opts.custom_flags(O_NONBLOCK);
        }
        let file = opts.open(path).map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let meta = file.metadata().map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if !meta.file_type().is_file() {
            return Err(ConfigError::Io {
                path: path.display().to_string(),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "config path is not a regular file",
                ),
            });
        }
        let mut raw = Vec::new();
        file.take((MAX_CONFIG_BYTES as u64) + 1)
            .read_to_end(&mut raw)
            .map_err(|source| ConfigError::Io {
                path: path.display().to_string(),
                source,
            })?;
        if raw.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge { actual: raw.len() });
        }
        let content = String::from_utf8(raw).map_err(|e| ConfigError::Io {
            path: path.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, e),
        })?;
        Self::parse_yaml(&content)
    }

    /// Parses and strictly validates YAML content from memory.
    pub fn parse_yaml(yaml: &str) -> Result<Self, ConfigError> {
        if yaml.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge { actual: yaml.len() });
        }

        let raw: RawConfig = serde_yaml_ng::from_str(yaml)?;

        if raw.version != SUPPORTED_CONFIG_VERSION {
            return Err(ConfigError::UnsupportedVersion { found: raw.version });
        }

        validate_general(&raw.general)?;
        let workspaces = validate_workspaces(&raw.workspaces)?;
        let ws_set: HashSet<&str> = workspaces.iter().map(String::as_str).collect();
        let rules = validate_rules(&raw.rules, &ws_set)?;
        let keybindings = validate_keybindings(&raw.keybindings, &ws_set, raw.general.resize_step)?;

        let hide_method = match raw.general.hide_method {
            RawHideMethod::Hide => HideMethod::Hide,
            RawHideMethod::Minimize => HideMethod::Minimize,
        };

        let focused_border_color =
            parse_optional_hex_color(raw.general.focused_border_color.as_deref())?;

        Ok(Self {
            engine: EngineConfig {
                inner_gap: raw.general.inner_gap,
                outer_gap: raw.general.outer_gap,
                default_master_ratio: raw.general.master_ratio,
                default_master_count: raw.general.master_count,
                resize_step: raw.general.resize_step,
                hide_method,
                focused_border_color,
                rules,
            },
            workspaces,
            keybindings,
            show_tray_icon: raw.general.show_tray_icon,
        })
    }
}

fn parse_optional_hex_color(raw: Option<&str>) -> Result<Option<[u8; 3]>, ConfigError> {
    let Some(s) = raw.map(str::trim) else {
        return Ok(None);
    };
    if s.is_empty() || s.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ConfigError::Validation(format!(
            "general.focused_border_color must be a \"#RRGGBB\" hex color or empty (got `{s}`)"
        )));
    }
    let r = u8::from_str_radix(&hex[0..2], 16)
        .map_err(|_| ConfigError::Validation("invalid red hex component".into()))?;
    let g = u8::from_str_radix(&hex[2..4], 16)
        .map_err(|_| ConfigError::Validation("invalid green hex component".into()))?;
    let b = u8::from_str_radix(&hex[4..6], 16)
        .map_err(|_| ConfigError::Validation("invalid blue hex component".into()))?;
    Ok(Some([r, g, b]))
}

fn validate_general(g: &RawGeneral) -> Result<(), ConfigError> {
    if !(0..=MAX_GAP_PX).contains(&g.inner_gap) {
        return Err(ConfigError::Validation(format!(
            "general.inner_gap must be between 0 and {MAX_GAP_PX} (got {})",
            g.inner_gap
        )));
    }
    if !(0..=MAX_GAP_PX).contains(&g.outer_gap) {
        return Err(ConfigError::Validation(format!(
            "general.outer_gap must be between 0 and {MAX_GAP_PX} (got {})",
            g.outer_gap
        )));
    }
    if !g.master_ratio.is_finite()
        || !(MIN_MASTER_RATIO..=MAX_MASTER_RATIO).contains(&g.master_ratio)
    {
        return Err(ConfigError::Validation(format!(
            "general.master_ratio must be between {MIN_MASTER_RATIO} and {MAX_MASTER_RATIO} (got {})",
            g.master_ratio
        )));
    }
    if !(1..=8).contains(&g.master_count) {
        return Err(ConfigError::Validation(format!(
            "general.master_count must be between 1 and 8 (got {})",
            g.master_count
        )));
    }
    if !g.resize_step.is_finite() || !(0.01..=0.40).contains(&g.resize_step) {
        return Err(ConfigError::Validation(format!(
            "general.resize_step must be between 0.01 and 0.40 (got {})",
            g.resize_step
        )));
    }
    Ok(())
}

fn validate_workspaces(raw: &[RawWorkspace]) -> Result<Vec<String>, ConfigError> {
    if raw.is_empty() {
        return Err(ConfigError::Validation(
            "at least one workspace must be defined".into(),
        ));
    }
    if raw.len() > MAX_WORKSPACES {
        return Err(ConfigError::Validation(format!(
            "too many workspaces (max {MAX_WORKSPACES})"
        )));
    }

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for ws in raw {
        let name = ws.name.trim();
        if name.is_empty() || name.chars().count() > 32 {
            return Err(ConfigError::Validation(format!(
                "workspace name `{}` must be 1..=32 characters",
                ws.name
            )));
        }
        if !seen.insert(name.to_owned()) {
            return Err(ConfigError::Validation(format!(
                "duplicate workspace name `{name}`"
            )));
        }
        out.push(name.to_owned());
    }
    Ok(out)
}

fn validate_rules(raw: &[RawRule], ws_set: &HashSet<&str>) -> Result<Vec<WindowRule>, ConfigError> {
    if raw.len() > MAX_RULES {
        return Err(ConfigError::Validation(format!(
            "too many rules (max {MAX_RULES})"
        )));
    }

    let mut out = Vec::with_capacity(raw.len());
    for (idx, r) in raw.iter().enumerate() {
        let process = clean_non_empty(r.matcher.process.as_deref());
        let class = clean_non_empty(r.matcher.class.as_deref());
        let title = clean_non_empty(r.matcher.title.as_deref());

        if process.is_none() && class.is_none() && title.is_none() {
            return Err(ConfigError::Validation(format!(
                "rules[{idx}].match must specify at least one of process, class, or title"
            )));
        }

        let action = match r.action {
            RawRuleAction::Ignore => {
                if r.workspace.is_some() {
                    return Err(ConfigError::Validation(format!(
                        "rules[{idx}]: `workspace` is only allowed when action is `workspace`"
                    )));
                }
                RuleAction::Ignore
            }
            RawRuleAction::Float => {
                if r.workspace.is_some() {
                    return Err(ConfigError::Validation(format!(
                        "rules[{idx}]: `workspace` is only allowed when action is `workspace`"
                    )));
                }
                RuleAction::Float
            }
            RawRuleAction::Workspace => {
                let Some(ws_name) = clean_non_empty(r.workspace.as_deref()) else {
                    return Err(ConfigError::Validation(format!(
                        "rules[{idx}]: action `workspace` requires a `workspace` field"
                    )));
                };
                if !ws_set.contains(ws_name.as_str()) {
                    return Err(ConfigError::Validation(format!(
                        "rules[{idx}]: unknown workspace `{ws_name}`"
                    )));
                }
                RuleAction::AssignWorkspace(ws_name)
            }
        };

        out.push(WindowRule {
            matcher: RuleMatch {
                process,
                class,
                title,
            },
            action,
        });
    }
    Ok(out)
}

fn validate_keybindings(
    raw: &[RawKeybinding],
    ws_set: &HashSet<&str>,
    resize_step: f32,
) -> Result<Vec<KeybindingConfig>, ConfigError> {
    if raw.len() > MAX_KEYBINDINGS {
        return Err(ConfigError::Validation(format!(
            "too many keybindings (max {MAX_KEYBINDINGS})"
        )));
    }

    let mut seen_hotkeys = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());

    for (idx, kb) in raw.iter().enumerate() {
        let hotkey = parse_hotkey(&kb.keys)?;
        if !seen_hotkeys.insert(hotkey) {
            return Err(ConfigError::Validation(format!(
                "duplicate keybinding `{}` at keybindings[{idx}]",
                kb.keys
            )));
        }

        let command = resolve_command(kb.command, kb.arg.as_deref(), ws_set, resize_step, idx)?;
        out.push(KeybindingConfig {
            raw_keys: kb.keys.clone(),
            hotkey,
            command,
        });
    }

    Ok(out)
}

fn resolve_command(
    name: RawCommandName,
    arg: Option<&str>,
    ws_set: &HashSet<&str>,
    resize_step: f32,
    idx: usize,
) -> Result<Command, ConfigError> {
    let require_ws = |arg: Option<&str>| -> Result<String, ConfigError> {
        let Some(ws) = clean_non_empty(arg) else {
            return Err(ConfigError::Validation(format!(
                "keybindings[{idx}] requires `arg` naming a configured workspace"
            )));
        };
        if !ws_set.contains(ws.as_str()) {
            return Err(ConfigError::Validation(format!(
                "keybindings[{idx}] references unknown workspace `{ws}`"
            )));
        }
        Ok(ws)
    };

    if let Some(cmd) = map_no_arg_command(name, resize_step) {
        if arg.is_some() {
            return Err(ConfigError::Validation(format!(
                "keybindings[{idx}] does not accept an `arg` field"
            )));
        }
        return Ok(cmd);
    }

    match name {
        RawCommandName::FocusWorkspace => Ok(Command::FocusWorkspace(require_ws(arg)?)),
        RawCommandName::MoveToWorkspace => Ok(Command::MoveToWorkspace {
            workspace: require_ws(arg)?,
            follow: false,
        }),
        RawCommandName::MoveToWorkspaceAndFollow => Ok(Command::MoveToWorkspace {
            workspace: require_ws(arg)?,
            follow: true,
        }),
        _ => Err(ConfigError::Validation(format!(
            "keybindings[{idx}] has unsupported command"
        ))),
    }
}

const fn map_no_arg_command(name: RawCommandName, resize_step: f32) -> Option<Command> {
    Some(match name {
        RawCommandName::FocusLeft => Command::Focus(Direction::Left),
        RawCommandName::FocusRight => Command::Focus(Direction::Right),
        RawCommandName::FocusUp => Command::Focus(Direction::Up),
        RawCommandName::FocusDown => Command::Focus(Direction::Down),
        RawCommandName::MoveLeft => Command::Move(Direction::Left),
        RawCommandName::MoveRight => Command::Move(Direction::Right),
        RawCommandName::MoveUp => Command::Move(Direction::Up),
        RawCommandName::MoveDown => Command::Move(Direction::Down),
        RawCommandName::SwapWithMaster => Command::SwapWithMaster,
        RawCommandName::RotateLayout => Command::RotateLayout,
        RawCommandName::ToggleMonocle => Command::ToggleMonocle,
        RawCommandName::GrowMaster => Command::ResizeMaster(resize_step),
        RawCommandName::ShrinkMaster => Command::ResizeMaster(-resize_step),
        RawCommandName::IncreaseMasterCount => Command::ChangeMasterCount(1),
        RawCommandName::DecreaseMasterCount => Command::ChangeMasterCount(-1),
        RawCommandName::ToggleFloating => Command::ToggleFloating,
        RawCommandName::FocusMonitorLeft => Command::FocusMonitor(Direction::Left),
        RawCommandName::FocusMonitorRight => Command::FocusMonitor(Direction::Right),
        RawCommandName::FocusMonitorUp => Command::FocusMonitor(Direction::Up),
        RawCommandName::FocusMonitorDown => Command::FocusMonitor(Direction::Down),
        RawCommandName::MoveToMonitorLeft => Command::MoveToMonitor(Direction::Left),
        RawCommandName::MoveToMonitorRight => Command::MoveToMonitor(Direction::Right),
        RawCommandName::MoveToMonitorUp => Command::MoveToMonitor(Direction::Up),
        RawCommandName::MoveToMonitorDown => Command::MoveToMonitor(Direction::Down),
        RawCommandName::CloseWindow => Command::CloseWindow,
        RawCommandName::ReloadConfig => Command::ReloadConfig,
        RawCommandName::TogglePause => Command::TogglePause,
        RawCommandName::Quit => Command::Quit,
        RawCommandName::FocusWorkspace
        | RawCommandName::MoveToWorkspace
        | RawCommandName::MoveToWorkspaceAndFollow => return None,
    })
}

fn clean_non_empty(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defaults::DEFAULT_CONFIG_YAML;

    #[test]
    fn default_config_yaml_parses_and_has_close_window_disabled_by_default() {
        let cfg = TesseraConfig::parse_yaml(DEFAULT_CONFIG_YAML);
        assert!(cfg.is_ok(), "default config failed: {:?}", cfg.err());
        let Ok(cfg) = cfg else { return };

        assert_eq!(cfg.workspaces, vec!["1", "2", "3", "4"]);
        assert_eq!(cfg.engine.inner_gap, 8);
        assert_eq!(cfg.engine.outer_gap, 8);
        assert_eq!(cfg.engine.hide_method, HideMethod::Hide);

        // Alt+Q / close_window MUST be disabled by default
        assert!(
            !cfg.keybindings
                .iter()
                .any(|kb| kb.command == Command::CloseWindow),
            "close_window must be disabled by default"
        );

        // Verify Alt+R -> RotateLayout, Alt+M -> ToggleMonocle, Alt+Shift+F -> ToggleFloating
        assert!(cfg
            .keybindings
            .iter()
            .any(|kb| kb.raw_keys == "alt+r" && kb.command == Command::RotateLayout));
        assert!(cfg
            .keybindings
            .iter()
            .any(|kb| kb.raw_keys == "alt+m" && kb.command == Command::ToggleMonocle));
        assert!(cfg
            .keybindings
            .iter()
            .any(|kb| kb.raw_keys == "alt+shift+f" && kb.command == Command::ToggleFloating));

        // Verify default resize step (0.025), Rust-Orange border, and resize bindings
        assert_eq!(cfg.engine.focused_border_color, Some([0xF9, 0x73, 0x16]));
        assert!((cfg.engine.resize_step - 0.025).abs() < f32::EPSILON);
        assert!(cfg
            .keybindings
            .iter()
            .any(|kb| kb.raw_keys == "alt+." && kb.command == Command::ResizeMaster(-0.025)));
        assert!(cfg
            .keybindings
            .iter()
            .any(|kb| kb.raw_keys == "alt+-" && kb.command == Command::ResizeMaster(0.025)));

        // Verify no active ctrl+alt bindings (Windows treats AltGr as Ctrl+Alt)
        assert!(
            !cfg.keybindings
                .iter()
                .any(|kb| kb.hotkey.modifiers.ctrl && kb.hotkey.modifiers.alt),
            "default config must not use ctrl+alt (conflicts with AltGr)"
        );

        // Verify move with follow (alt+shift+1) and without follow (ctrl+win+1)
        assert!(cfg.keybindings.iter().any(|kb| {
            kb.raw_keys == "alt+shift+1"
                && kb.command
                    == Command::MoveToWorkspace {
                        workspace: "1".into(),
                        follow: true,
                    }
        }));
        assert!(cfg.keybindings.iter().any(|kb| {
            kb.raw_keys == "ctrl+win+1"
                && kb.command
                    == Command::MoveToWorkspace {
                        workspace: "1".into(),
                        follow: false,
                    }
        }));
    }

    #[test]
    fn enabling_close_window_in_yaml_works_cleanly() {
        let yaml = r#"
version: 1
workspaces:
  - name: "1"
keybindings:
  - keys: "alt+q"
    command: close_window
"#;
        let cfg = TesseraConfig::parse_yaml(yaml);
        assert!(cfg.is_ok());
        if let Ok(cfg) = cfg {
            assert_eq!(cfg.keybindings.len(), 1);
            assert_eq!(cfg.keybindings[0].command, Command::CloseWindow);
        }
    }

    #[test]
    fn rejects_unknown_fields_and_shell_exec_attempts() {
        let malicious = r#"
version: 1
workspaces:
  - name: "1"
keybindings:
  - keys: "alt+x"
    command: shell_exec
    arg: "powershell.exe -enc ..."
"#;
        assert!(matches!(
            TesseraConfig::parse_yaml(malicious),
            Err(ConfigError::Yaml(_))
        ));

        let typo = r#"
version: 1
general:
  iner_gap: 10
workspaces:
  - name: "1"
"#;
        assert!(matches!(
            TesseraConfig::parse_yaml(typo),
            Err(ConfigError::Yaml(_))
        ));
    }

    #[test]
    fn rejects_oversized_config_files() {
        let huge = " ".repeat(MAX_CONFIG_BYTES + 1);
        assert!(matches!(
            TesseraConfig::parse_yaml(&huge),
            Err(ConfigError::TooLarge { .. })
        ));
    }

    #[test]
    fn rejects_duplicate_hotkeys_and_unknown_workspaces() {
        let dup = r#"
version: 1
workspaces:
  - name: "1"
keybindings:
  - keys: "alt+r"
    command: rotate_layout
  - keys: "ALT + R"
    command: toggle_monocle
"#;
        assert!(matches!(
            TesseraConfig::parse_yaml(dup),
            Err(ConfigError::Validation(_))
        ));

        let bad_ws = r#"
version: 1
workspaces:
  - name: "1"
keybindings:
  - keys: "alt+2"
    command: focus_workspace
    arg: "2"
"#;
        assert!(matches!(
            TesseraConfig::parse_yaml(bad_ws),
            Err(ConfigError::Validation(_))
        ));
    }

    #[test]
    fn rejects_invalid_gaps_ratio_and_version() {
        let bad_ver = "version: 99\nworkspaces:\n  - name: '1'\n";
        assert!(matches!(
            TesseraConfig::parse_yaml(bad_ver),
            Err(ConfigError::UnsupportedVersion { found: 99 })
        ));

        let neg_gap = "version: 1\ngeneral:\n  inner_gap: -5\nworkspaces:\n  - name: '1'\n";
        assert!(matches!(
            TesseraConfig::parse_yaml(neg_gap),
            Err(ConfigError::Validation(_))
        ));

        let bad_ratio = "version: 1\ngeneral:\n  master_ratio: 0.99\nworkspaces:\n  - name: '1'\n";
        assert!(matches!(
            TesseraConfig::parse_yaml(bad_ratio),
            Err(ConfigError::Validation(_))
        ));
    }

    #[test]
    fn validates_workspace_rules_and_minimize_hide_method() {
        let yaml = r#"
version: 1
general:
  hide_method: minimize
workspaces:
  - name: "1"
  - name: "2"
rules:
  - match:
      process: "slack.exe"
    action: workspace
    workspace: "2"
"#;
        let cfg = TesseraConfig::parse_yaml(yaml);
        assert!(cfg.is_ok());
        if let Ok(cfg) = cfg {
            assert_eq!(cfg.engine.hide_method, HideMethod::Minimize);
            assert_eq!(cfg.engine.rules.len(), 1);
            assert_eq!(
                cfg.engine.rules[0].action,
                RuleAction::AssignWorkspace("2".into())
            );
        }

        let bad_rule = r#"
version: 1
workspaces:
  - name: "1"
rules:
  - match:
      process: "slack.exe"
    action: workspace
    workspace: "99"
"#;
        assert!(matches!(
            TesseraConfig::parse_yaml(bad_rule),
            Err(ConfigError::Validation(_))
        ));
    }

    #[test]
    fn load_from_path_reads_valid_file_and_rejects_oversized_file() {
        let dir = std::env::temp_dir().join("tessera_cfg_test_disk");
        let _ = fs::create_dir_all(&dir);
        let valid_path = dir.join("valid.yaml");
        let _ = fs::write(&valid_path, DEFAULT_CONFIG_YAML);
        assert!(TesseraConfig::load_from_path(&valid_path).is_ok());

        let huge_path = dir.join("huge.yaml");
        let _ = fs::write(&huge_path, " ".repeat(MAX_CONFIG_BYTES + 10));
        assert!(matches!(
            TesseraConfig::load_from_path(&huge_path),
            Err(ConfigError::TooLarge { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uncommenting_optional_workspaces_5_to_9_in_default_config_is_valid() {
        // Simulate a user uncommenting the pre-configured workspaces 5..9 and their keybindings.
        let uncommented: String = DEFAULT_CONFIG_YAML
            .lines()
            .map(|line| {
                let trimmed = line.trim_start();
                if trimmed.starts_with("# - name:")
                    || trimmed.starts_with("# - keys: \"alt+5")
                    || trimmed.starts_with("# - keys: \"alt+6")
                    || trimmed.starts_with("# - keys: \"alt+7")
                    || trimmed.starts_with("# - keys: \"alt+8")
                    || trimmed.starts_with("# - keys: \"alt+9")
                    || trimmed.starts_with("# - keys: \"alt+shift+5")
                    || trimmed.starts_with("# - keys: \"alt+shift+6")
                    || trimmed.starts_with("# - keys: \"alt+shift+7")
                    || trimmed.starts_with("# - keys: \"alt+shift+8")
                    || trimmed.starts_with("# - keys: \"alt+shift+9")
                    || trimmed.starts_with("# - keys: \"ctrl+win+5")
                    || trimmed.starts_with("# - keys: \"ctrl+win+6")
                    || trimmed.starts_with("# - keys: \"ctrl+win+7")
                    || trimmed.starts_with("# - keys: \"ctrl+win+8")
                    || trimmed.starts_with("# - keys: \"ctrl+win+9")
                    || trimmed.starts_with("#   command: focus_workspace")
                    || trimmed.starts_with("#   command: move_to_workspace")
                    || trimmed.starts_with("#   arg: \"")
                {
                    line.replacen("# ", "", 1)
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        let cfg = TesseraConfig::parse_yaml(&uncommented);
        assert!(cfg.is_ok(), "uncommented 5..9 failed: {:?}", cfg.err());
        if let Ok(cfg) = cfg {
            assert_eq!(
                cfg.workspaces,
                vec!["1", "2", "3", "4", "5", "6", "7", "8", "9"]
            );
            assert!(cfg
                .keybindings
                .iter()
                .any(|kb| kb.raw_keys == "alt+9"
                    && kb.command == Command::FocusWorkspace("9".into())));
            assert!(cfg.keybindings.iter().any(|kb| {
                kb.raw_keys == "alt+shift+9"
                    && kb.command
                        == Command::MoveToWorkspace {
                            workspace: "9".into(),
                            follow: true,
                        }
            }));
            assert!(cfg.keybindings.iter().any(|kb| {
                kb.raw_keys == "ctrl+win+9"
                    && kb.command
                        == Command::MoveToWorkspace {
                            workspace: "9".into(),
                            follow: false,
                        }
            }));
        }
    }

    #[test]
    fn validates_and_disables_focused_border_color() {
        let disabled = "version: 1\nworkspaces:\n  - name: \"1\"\n";
        let cfg = TesseraConfig::parse_yaml(disabled);
        assert!(cfg.is_ok());
        assert_eq!(cfg.ok().and_then(|c| c.engine.focused_border_color), None);

        let custom = "version: 1\ngeneral:\n  focused_border_color: \"#38BDF8\"\nworkspaces:\n  - name: \"1\"\n";
        let cfg2 = TesseraConfig::parse_yaml(custom);
        assert_eq!(
            cfg2.ok().and_then(|c| c.engine.focused_border_color),
            Some([0x38, 0xBD, 0xF8])
        );

        let invalid =
            "version: 1\ngeneral:\n  focused_border_color: \"orange\"\nworkspaces:\n  - name: \"1\"\n";
        assert!(TesseraConfig::parse_yaml(invalid).is_err());
    }

    #[test]
    fn rejects_yaml_alias_amplification_and_oversized_strings() {
        // Hundreds of alias references well under 64 KiB must abort during deserialization.
        let mut alias_yaml = String::from(
            "version: 1\nworkspaces:\n  - name: \"1\"\nrules:\n  - &r\n    match: { process: \"a.exe\" }\n    action: float\n",
        );
        for _ in 0..300 {
            alias_yaml.push_str("  - *r\n");
        }
        assert!(alias_yaml.len() < MAX_CONFIG_BYTES);
        assert!(TesseraConfig::parse_yaml(&alias_yaml).is_err());

        // Oversized string value (> MAX_STRING_BYTES) must abort during deserialization.
        let long = "a".repeat(MAX_STRING_BYTES + 10);
        let long_yaml = format!(
            "version: 1\nworkspaces:\n  - name: \"1\"\nrules:\n  - match: {{ process: \"{long}\" }}\n    action: float\n"
        );
        assert!(long_yaml.len() < MAX_CONFIG_BYTES);
        assert!(TesseraConfig::parse_yaml(&long_yaml).is_err());
    }
}
