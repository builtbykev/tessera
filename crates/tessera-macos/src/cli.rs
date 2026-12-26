use std::path::PathBuf;

/// Parsed CLI command for the `tessera-macos` executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    Run { config_path: Option<PathBuf> },
    CheckConfig { config_path: Option<PathBuf> },
    ResetConfig { config_path: Option<PathBuf> },
    PrintDefaultConfig,
    Version,
    Help,
}

/// Parses command-line arguments (excluding `argv[0]`).
pub fn parse_args<I, S>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_owned()).collect();
    if items.is_empty() {
        return Ok(CliAction::Run { config_path: None });
    }

    match items[0].as_str() {
        "-h" | "--help" | "help" => Ok(CliAction::Help),
        "-V" | "--version" | "version" => Ok(CliAction::Version),
        "print-default-config" => {
            if items.len() > 1 {
                return Err(format!("unexpected argument `{}`", items[1]));
            }
            Ok(CliAction::PrintDefaultConfig)
        }
        "check-config" => Ok(CliAction::CheckConfig {
            config_path: parse_optional_config_flag(&items[1..])?,
        }),
        "reset-config" => Ok(CliAction::ResetConfig {
            config_path: parse_optional_config_flag(&items[1..])?,
        }),
        "--config" | "-c" => Ok(CliAction::Run {
            config_path: parse_optional_config_flag(&items)?,
        }),
        other => Err(format!(
            "unknown command or flag `{other}` (run `tessera-macos --help` for usage)"
        )),
    }
}

fn parse_optional_config_flag(slice: &[String]) -> Result<Option<PathBuf>, String> {
    if slice.is_empty() {
        return Ok(None);
    }
    if slice.len() == 2 && (slice[0] == "--config" || slice[0] == "-c") {
        let trimmed = slice[1].trim();
        if trimmed.is_empty() {
            return Err("config path cannot be empty".into());
        }
        return Ok(Some(PathBuf::from(trimmed)));
    }
    Err("expected `--config <path>`".into())
}

pub fn help_text() -> &'static str {
    "Tessera for macOS - Security-first Master-Stack & Dwindle Tiling Window Manager

USAGE:
    tessera-macos                              Start using ~/.tessera/config.yaml
    tessera-macos --config <path>              Start using a custom config.yaml
    tessera-macos check-config [--config <p>]  Validate config.yaml and exit
    tessera-macos reset-config [--config <p>]  Back up existing config (.bak) & write defaults
    tessera-macos print-default-config         Print default macOS config.yaml to stdout
    tessera-macos --version                    Print version information
    tessera-macos --help                       Print this help message"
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
            parse_args(["reset-config", "-c", "test.yaml"]),
            Ok(CliAction::ResetConfig {
                config_path: Some(PathBuf::from("test.yaml"))
            })
        );
        assert_eq!(parse_args(["--version"]), Ok(CliAction::Version));
        assert_eq!(parse_args(["--help"]), Ok(CliAction::Help));
    }

    #[test]
    fn rejects_invalid_cli_arguments() {
        assert!(parse_args(["--unknown"]).is_err());
        assert!(parse_args(["--config"]).is_err());
        assert!(parse_args(["print-default-config", "extra"]).is_err());
    }
}
