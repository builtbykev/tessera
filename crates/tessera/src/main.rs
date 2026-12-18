#![forbid(unsafe_code)]
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod cli;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cli::{parse_args, AutostartSubcommand, CliAction};
use tessera_config::{TesseraConfig, DEFAULT_CONFIG_YAML};
use tessera_win32::{
    attach_parent_console_if_present, autostart_status, disable_autostart,
    install_and_enable_autostart, install_emergency_panic_hook, restore_from_journal,
    run_event_loop, AutostartStatus,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let action = match parse_args(&args) {
        Ok(a) => a,
        Err(msg) => {
            attach_parent_console_if_present();
            eprintln!("error: {msg}");
            return ExitCode::FAILURE;
        }
    };

    // Only attach to a parent terminal for CLI commands (or errors), so running Tessera
    // via double-click or Windows Autostart never opens a black console window.
    if !matches!(action, CliAction::Run { .. }) {
        attach_parent_console_if_present();
    }

    let app_dir = default_app_dir();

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
                Ok(backed_up) => {
                    if backed_up {
                        println!(
                            "Backed up previous config to `{}.bak` and wrote fresh defaults to `{}`.",
                            path.display(),
                            path.display()
                        );
                    } else {
                        println!("Wrote fresh default config to `{}`.", path.display());
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("failed to reset config `{}`: {err}", path.display());
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Autostart(sub) => handle_autostart(sub, &app_dir),
        CliAction::Restore => {
            let journal_path = app_dir.join("state.json");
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
        CliAction::Run { config_path } => run_daemon(config_path, &app_dir),
    }
}

fn run_daemon(config_path: Option<PathBuf>, app_dir: &Path) -> ExitCode {
    let journal_path = app_dir.join("state.json");
    // Install the emergency panic hook before doing any window operations.
    install_emergency_panic_hook(journal_path.clone());

    let path = if let Some(p) = config_path {
        p
    } else {
        let target = app_dir.join("config.yaml");
        let legacy = legacy_v010_config_path();
        if let Err(err) = ensure_config_initialized(&target, legacy.as_deref()) {
            attach_parent_console_if_present();
            eprintln!(
                "failed to initialize config at `{}`: {err}",
                target.display()
            );
            return ExitCode::FAILURE;
        }
        target
    };

    let config = match TesseraConfig::load_from_path(&path) {
        Ok(c) => c,
        Err(err) => {
            attach_parent_console_if_present();
            eprintln!("failed to load config `{}`: {err}", path.display());
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = run_event_loop(config, app_dir, &path, &journal_path) {
        attach_parent_console_if_present();
        eprintln!("tessera runtime error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn handle_autostart(sub: AutostartSubcommand, app_dir: &Path) -> ExitCode {
    match sub {
        AutostartSubcommand::Enable => {
            let Ok(exe) = env::current_exe() else {
                eprintln!("error: could not determine current executable path");
                return ExitCode::FAILURE;
            };
            match install_and_enable_autostart(&exe, app_dir) {
                Ok(installed_path) => {
                    println!(
                        "Autostart enabled (HKCU\\...\\Run -> \"{}\").",
                        installed_path.display()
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

/// Unified, clean application folder storing `config.yaml`, `state.json`, and (when autostart
/// is enabled) `tessera.exe`:
/// - Windows: `%LOCALAPPDATA%\Tessera`
/// - Non-Windows: `$XDG_CONFIG_HOME/tessera` or `$HOME/.config/tessera`
fn default_app_dir() -> PathBuf {
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("Tessera");
    }
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("tessera");
    }
    env::var_os("HOME")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join(".config")
        .join("tessera")
}

/// Legacy v0.1.0 config location (`%USERPROFILE%\.tessera\config.yaml`) for seamless migration.
fn legacy_v010_config_path() -> Option<PathBuf> {
    env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".tessera").join("config.yaml"))
}

fn ensure_config_initialized(target: &Path, legacy: Option<&Path>) -> std::io::Result<()> {
    if target.exists() {
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Some(old) = legacy {
        if old.exists() {
            fs::copy(old, target)?;
            return Ok(());
        }
    }
    fs::write(target, DEFAULT_CONFIG_YAML)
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
    fs::write(target, DEFAULT_CONFIG_YAML)?;
    Ok(backed_up)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        env::temp_dir().join(format!("tessera_app_test_{label}_{nanos}"))
    }

    #[test]
    fn initializes_default_config_in_unified_folder() {
        let dir = temp_dir("init");
        let target = dir.join("Tessera").join("config.yaml");
        assert!(ensure_config_initialized(&target, None).is_ok());
        assert!(target.exists());
        assert!(TesseraConfig::load_from_path(&target).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_legacy_v010_config_into_unified_folder() {
        let dir = temp_dir("migrate");
        let legacy = dir.join("legacy").join("config.yaml");
        let target = dir.join("Tessera").join("config.yaml");
        let _ = fs::create_dir_all(legacy.parent().unwrap_or(&dir));
        let custom = "version: 1\ngeneral:\n  inner_gap: 14\nworkspaces:\n  - name: '1'\n";
        let _ = fs::write(&legacy, custom);

        assert!(ensure_config_initialized(&target, Some(&legacy)).is_ok());
        let cfg = TesseraConfig::load_from_path(&target);
        assert!(cfg.is_ok());
        if let Ok(cfg) = cfg {
            assert_eq!(cfg.engine.inner_gap, 14);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_config_file_backs_up_old_and_writes_fresh_default() {
        let dir = temp_dir("reset");
        let target = dir.join("Tessera").join("config.yaml");
        let _ = fs::create_dir_all(target.parent().unwrap_or(&dir));
        let _ = fs::write(&target, "old custom content");

        assert_eq!(reset_config_file(&target).ok(), Some(true));
        let backup = dir.join("Tessera").join("config.yaml.bak");
        assert!(backup.exists());
        assert_eq!(
            fs::read_to_string(&backup).ok().as_deref(),
            Some("old custom content")
        );
        assert!(TesseraConfig::load_from_path(&target).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
