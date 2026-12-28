#![forbid(unsafe_code)]
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod cli;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cli::{parse_args, AutostartSubcommand, CliAction};
use tessera_config::{TesseraConfig, DEFAULT_CONFIG_YAML};
use tessera_win32::{
    attach_parent_console_if_present, autostart_status, disable_autostart,
    install_and_enable_autostart, install_emergency_panic_hook, restore_from_journal,
    run_event_loop, AutostartStatus,
};

const MAX_CONFIG_BYTES: u64 = 64 * 1024;

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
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

    let Some(app_dir) = default_app_dir() else {
        attach_parent_console_if_present();
        eprintln!("error: neither USERPROFILE nor HOME is set to a non-empty path");
        return ExitCode::FAILURE;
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
        let legacy = legacy_localappdata_config_path();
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

fn non_empty_env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Unified, user-visible application folder storing `config.yaml`, `state.json`, and
/// (when autostart is enabled) `tessera.exe`:
/// - Windows: `%USERPROFILE%\.tessera`
/// - Non-Windows: `$HOME/.tessera`
fn default_app_dir() -> Option<PathBuf> {
    non_empty_env_path("USERPROFILE")
        .or_else(|| non_empty_env_path("HOME"))
        .map(|p| p.join(".tessera"))
}

/// Previous v0.1.1-v0.1.3 config location (`%LOCALAPPDATA%\Tessera\config.yaml`) for seamless migration.
fn legacy_localappdata_config_path() -> Option<PathBuf> {
    non_empty_env_path("LOCALAPPDATA").map(|p| p.join("Tessera").join("config.yaml"))
}

fn ensure_parent_dir(target: &Path) -> std::io::Result<()> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn read_regular_bounded(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    let mut buf = Vec::new();
    file.take(limit + 1).read_to_end(&mut buf)?;
    if (buf.len() as u64) > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds maximum allowed size",
        ));
    }
    Ok(buf)
}

fn write_atomic_no_symlink(target: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to overwrite symbolic link",
            ));
        }
    }
    let mut tmp = target.as_os_str().to_os_string();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp_path = PathBuf::from(tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;
    let write_res = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn ensure_config_initialized(target: &Path, legacy: Option<&Path>) -> std::io::Result<()> {
    if fs::symlink_metadata(target).is_ok() {
        return Ok(());
    }
    ensure_parent_dir(target)?;
    let contents = legacy
        .filter(|old| old.exists())
        .and_then(|old| read_regular_bounded(old, MAX_CONFIG_BYTES).ok())
        .unwrap_or_else(|| DEFAULT_CONFIG_YAML.as_bytes().to_vec());
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
    {
        Ok(mut file) => {
            if let Err(err) = file.write_all(&contents).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(target);
                return Err(err);
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn reset_config_file(target: &Path) -> std::io::Result<bool> {
    ensure_parent_dir(target)?;
    let backed_up = match fs::symlink_metadata(target) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to reset symbolic link",
            ));
        }
        Ok(_) => {
            let existing = read_regular_bounded(target, MAX_CONFIG_BYTES)?;
            let mut backup = target.as_os_str().to_os_string();
            backup.push(".bak");
            let backup_path = PathBuf::from(backup);
            write_atomic_no_symlink(&backup_path, &existing)?;
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    write_atomic_no_symlink(target, DEFAULT_CONFIG_YAML.as_bytes())?;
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
