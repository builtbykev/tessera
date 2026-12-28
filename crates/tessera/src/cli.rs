use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// Parsed CLI command for the `tessera` executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CliAction {
    Run { config_path: Option<PathBuf> },
    CheckConfig { config_path: Option<PathBuf> },
    ResetConfig { config_path: Option<PathBuf> },
    PrintDefaultConfig,
    Autostart(AutostartSubcommand),
    Restore,
    Version,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutostartSubcommand {
    Enable,
    Disable,
    Status,
}

/// Parses command-line arguments (excluding `argv[0]`) without panicking on non-UTF-8 paths.
pub(crate) fn parse_args<I, S>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let items: Vec<OsString> = args
        .into_iter()
        .map(|s| s.as_ref().to_os_string())
        .collect();
    if items.is_empty() {
        return Ok(CliAction::Run { config_path: None });
    }

    let first = items[0].to_str().ok_or_else(|| {
        format!(
            "unknown command or flag `{}` (run `tessera --help` for usage)",
            items[0].to_string_lossy()
        )
    })?;

    match first {
        "-h" | "--help" | "help" => {
            if items.len() > 1 {
                return Err(format!(
                    "unexpected argument `{}`",
                    items[1].to_string_lossy()
                ));
            }
            Ok(CliAction::Help)
        }
        "-V" | "--version" | "version" => {
            if items.len() > 1 {
                return Err(format!(
                    "unexpected argument `{}`",
                    items[1].to_string_lossy()
                ));
            }
            Ok(CliAction::Version)
        }
        "print-default-config" => {
            if items.len() > 1 {
                return Err(format!(
                    "unexpected argument `{}`",
                    items[1].to_string_lossy()
                ));
            }
            Ok(CliAction::PrintDefaultConfig)
        }
        "restore" => {
            if items.len() > 1 {
                return Err(format!(
                    "unexpected argument `{}`",
                    items[1].to_string_lossy()
                ));
            }
            Ok(CliAction::Restore)
        }
        "check-config" => {
            let config_path = parse_optional_config_flag(&items[1..])?;
            Ok(CliAction::CheckConfig { config_path })
        }
        "reset-config" => {
            let config_path = parse_optional_config_flag(&items[1..])?;
            Ok(CliAction::ResetConfig { config_path })
        }
        "autostart" => {
            if items.len() != 2 {
                return Err("usage: tessera autostart <enable|disable|status>".into());
            }
            let sub = match items[1].to_str() {
                Some("enable") => AutostartSubcommand::Enable,
                Some("disable") => AutostartSubcommand::Disable,
                Some("status") => AutostartSubcommand::Status,
                _ => {
                    return Err(format!(
                        "unknown autostart subcommand `{}` (expected enable, disable, or status)",
                        items[1].to_string_lossy()
                    ));
                }
            };
            Ok(CliAction::Autostart(sub))
        }
        "--config" | "-c" => {
            let config_path = parse_optional_config_flag(&items)?;
            Ok(CliAction::Run { config_path })
        }
        other => Err(format!(
            "unknown command or flag `{other}` (run `tessera --help` for usage)"
        )),
    }
}

fn parse_optional_config_flag(slice: &[OsString]) -> Result<Option<PathBuf>, String> {
    if slice.is_empty() {
        return Ok(None);
    }
    if slice.len() == 2 && (slice[0] == "--config" || slice[0] == "-c") {
        let p = PathBuf::from(&slice[1]);
        if p.as_os_str().is_empty() || slice[1].to_str().is_some_and(|s| s.trim().is_empty()) {
            return Err("config path cannot be empty".into());
        }
        return Ok(Some(p));
    }
    Err("expected `--config <path>`".into())
}

pub(crate) fn help_text() -> &'static str {
    "Tessera - Security-first Master-Stack Tiling Window Manager for Windows

USAGE:
    tessera                              Start Tessera using default config.yaml
    tessera --config <path>              Start Tessera using a custom config.yaml
    tessera check-config [--config <p>]  Validate a config.yaml and exit
    tessera reset-config [--config <p>]  Back up existing config.yaml (.bak) & write fresh defaults
    tessera print-default-config         Print the default config.yaml to stdout
    tessera autostart enable             Enable user-level Windows autostart (HKCU\\...\\Run)
    tessera autostart disable            Disable user-level Windows autostart
    tessera autostart status             Check user-level Windows autostart status
    tessera restore                      Emergency restore all hidden windows from state.json
    tessera --version                    Print version information
    tessera --help                       Print this help message"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_valid_cli_invocations() {
        assert_eq!(
            parse_args::<[&str; 0], _>([]),
            Ok(CliAction::Run { config_path: None })
        );
        assert_eq!(
            parse_args(["--config", "custom.yaml"]),
            Ok(CliAction::Run {
                config_path: Some(PathBuf::from("custom.yaml"))
            })
        );
        assert_eq!(
            parse_args(["check-config"]),
            Ok(CliAction::CheckConfig { config_path: None })
        );
        assert_eq!(
            parse_args(["check-config", "--config", "my.yaml"]),
            Ok(CliAction::CheckConfig {
                config_path: Some(PathBuf::from("my.yaml"))
            })
        );
        assert_eq!(
            parse_args(["reset-config"]),
            Ok(CliAction::ResetConfig { config_path: None })
        );
        assert_eq!(
            parse_args(["autostart", "enable"]),
            Ok(CliAction::Autostart(AutostartSubcommand::Enable))
        );
        assert_eq!(
            parse_args(["autostart", "disable"]),
            Ok(CliAction::Autostart(AutostartSubcommand::Disable))
        );
        assert_eq!(
            parse_args(["autostart", "status"]),
            Ok(CliAction::Autostart(AutostartSubcommand::Status))
        );
        assert_eq!(parse_args(["restore"]), Ok(CliAction::Restore));
        assert_eq!(
            parse_args(["print-default-config"]),
            Ok(CliAction::PrintDefaultConfig)
        );
        assert_eq!(parse_args(["--version"]), Ok(CliAction::Version));
        assert_eq!(parse_args(["--help"]), Ok(CliAction::Help));
    }

    #[test]
    fn rejects_invalid_cli_arguments() {
        assert!(parse_args(["--bogus"]).is_err());
        assert!(parse_args(["autostart"]).is_err());
        assert!(parse_args(["autostart", "toggle"]).is_err());
        assert!(parse_args(["--config"]).is_err());
        assert!(parse_args(["restore", "extra"]).is_err());
    }
}
