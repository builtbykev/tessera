#![forbid(unsafe_code)]

mod cli;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cli::{parse_args, AutostartSubcommand, CliAction};
use tessera_config::{TesseraConfig, DEFAULT_CONFIG_YAML};
use tessera_win32::{
    autostart_status, disable_autostart, enable_autostart, install_emergency_panic_hook,
    restore_from_journal, run_event_loop, AutostartStatus,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let action = match parse_args(&args) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::FAILURE;
        }
    };

    match action {
        CliAction::Help => {
            println!("{}", cli::help_text());
            ExitCode::SUCCESS
        }
        CliAction::Version => {
            println!("tessera {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliAction::PrintDefaultConfig => {
            print!("{DEFAULT_CONFIG_YAML}");
            ExitCode::SUCCESS
        }
        CliAction::CheckConfig { config_path } => {
            let path = config_path.unwrap_or_else(default_config_path);
            match TesseraConfig::load_from_path(&path) {
                Ok(cfg) => {
                    println!(
                        "OK: `{}` is valid ({} workspaces, {} rules, {} keybindings).",
                        path.display(),
                        cfg.workspaces.len(),
                        cfg.engine.rules.len(),
                        cfg.keybindings.len()
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("config error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Autostart(sub) => handle_autostart(sub),
        CliAction::Restore => {
            let journal_path = default_journal_path();
            match restore_from_journal(&journal_path) {
                Ok(count) => {
                    println!("Restored {count} hidden window(s) from recovery journal.");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("restore failed: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Run { config_path } => {
            let journal_path = default_journal_path();
            // Install the emergency panic hook before doing any window operations.
            install_emergency_panic_hook(journal_path.clone());

            let path = if let Some(p) = config_path {
                p
            } else {
                let p = default_config_path();
                if let Err(err) = ensure_default_config_exists(&p) {
                    eprintln!(
                        "failed to create default config at `{}`: {err}",
                        p.display()
                    );
                    return ExitCode::FAILURE;
                }
                p
            };

            let config = match TesseraConfig::load_from_path(&path) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("failed to load config `{}`: {err}", path.display());
                    return ExitCode::FAILURE;
                }
            };

            if let Err(err) = run_event_loop(config, &path, &journal_path) {
                eprintln!("tessera runtime error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
    }
}

fn handle_autostart(sub: AutostartSubcommand) -> ExitCode {
    match sub {
        AutostartSubcommand::Enable => {
            let Ok(exe) = env::current_exe() else {
                eprintln!("error: could not determine current executable path");
                return ExitCode::FAILURE;
            };
            match enable_autostart(&exe) {
                Ok(()) => {
                    println!(
                        "Autostart enabled (HKCU\\...\\Run -> \"{}\").",
                        exe.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("autostart enable failed: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        AutostartSubcommand::Disable => match disable_autostart() {
            Ok(()) => {
                println!("Autostart disabled.");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("autostart disable failed: {err}");
                ExitCode::FAILURE
            }
        },
        AutostartSubcommand::Status => match autostart_status() {
            Ok(AutostartStatus::Enabled(cmd)) => {
                println!("Autostart is ENABLED: {cmd}");
                ExitCode::SUCCESS
            }
            Ok(AutostartStatus::Disabled) => {
                println!("Autostart is DISABLED.");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("autostart status failed: {err}");
                ExitCode::FAILURE
            }
        },
    }
}

fn default_config_path() -> PathBuf {
    let base = env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join(".tessera").join("config.yaml")
}

fn default_journal_path() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .or_else(|| env::var_os("XDG_STATE_HOME"))
        .or_else(|| env::var_os("HOME"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("tessera").join("state.json")
}

fn ensure_default_config_exists(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, DEFAULT_CONFIG_YAML)
}
