#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use tessera_config::TesseraConfig;
use tessera_macos::cli::{help_text, parse_args, CliAction};
use tessera_macos::defaults::DEFAULT_MACOS_CONFIG_YAML;
use tessera_macos::{install_emergency_panic_hook, run_event_loop};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let action = match parse_args(&args) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::FAILURE;
        }
    };

    let app_dir = default_app_dir();

    match action {
        CliAction::Help => {
            println!("{}", help_text());
            ExitCode::SUCCESS
        }
        CliAction::Version => {
            println!("tessera-macos {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliAction::PrintDefaultConfig => {
            print!("{DEFAULT_MACOS_CONFIG_YAML}");
            ExitCode::SUCCESS
        }
        CliAction::CheckConfig { config_path } => {
            let path = config_path.unwrap_or_else(|| app_dir.join("config.yaml"));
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
        CliAction::ResetConfig { config_path } => {
            let path = config_path.unwrap_or_else(|| app_dir.join("config.yaml"));
            match reset_config_file(&path) {
                Ok(true) => {
                    println!(
                        "Backed up previous config to `{}.bak` and wrote fresh defaults to `{}`.",
                        path.display(),
                        path.display()
                    );
                    ExitCode::SUCCESS
                }
                Ok(false) => {
                    println!("Wrote fresh default config to `{}`.", path.display());
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("failed to reset config `{}`: {err}", path.display());
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Run { config_path } => run_daemon(config_path, &app_dir),
    }
}

fn run_daemon(config_path: Option<PathBuf>, app_dir: &Path) -> ExitCode {
    install_emergency_panic_hook();

    let path = if let Some(p) = config_path {
        p
    } else {
        let target = app_dir.join("config.yaml");
        if let Err(err) = ensure_config_initialized(&target) {
            eprintln!("failed to initialize config `{}`: {err}", target.display());
            return ExitCode::FAILURE;
        }
        target
    };

    let config = match TesseraConfig::load_from_path(&path) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("failed to load config `{}`: {err}", path.display());
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = run_event_loop(config, &path) {
        eprintln!("tessera-macos error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn default_app_dir() -> PathBuf {
    env::var_os("HOME")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join(".tessera")
}

fn ensure_config_initialized(target: &Path) -> std::io::Result<()> {
    if target.exists() {
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(target, DEFAULT_MACOS_CONFIG_YAML)
}

fn reset_config_file(target: &Path) -> std::io::Result<bool> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let backed_up = if target.exists() {
        let mut backup = target.as_os_str().to_os_string();
        backup.push(".bak");
        fs::copy(target, PathBuf::from(backup))?;
        true
    } else {
        false
    };
    fs::write(target, DEFAULT_MACOS_CONFIG_YAML)?;
    Ok(backed_up)
}
