#![forbid(unsafe_code)]

use std::env;
use std::io::Write;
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

    let Some(app_dir) = default_app_dir() else {
        eprintln!("error: HOME is not set to a non-empty path");
        return ExitCode::FAILURE;
    };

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

fn default_app_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|p| PathBuf::from(p).join(".tessera"))
}

fn ensure_parent_dir(target: &Path) -> std::io::Result<()> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn ensure_config_initialized(target: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(target).is_ok() {
        return Ok(());
    }
    ensure_parent_dir(target)?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
    {
        Ok(mut f) => {
            if let Err(err) = f
                .write_all(DEFAULT_MACOS_CONFIG_YAML.as_bytes())
                .and_then(|()| f.sync_all())
            {
                drop(f);
                let _ = std::fs::remove_file(target);
                return Err(err);
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn write_atomic_no_symlink(target: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(target) {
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
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;
    let write_res = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn reset_config_file(target: &Path) -> std::io::Result<bool> {
    ensure_parent_dir(target)?;
    let backed_up = match std::fs::symlink_metadata(target) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to reset symbolic link",
            ));
        }
        Ok(_) => {
            let existing = std::fs::read(target)?;
            let mut backup = target.as_os_str().to_os_string();
            backup.push(".bak");
            write_atomic_no_symlink(&PathBuf::from(backup), &existing)?;
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    write_atomic_no_symlink(target, DEFAULT_MACOS_CONFIG_YAML.as_bytes())?;
    Ok(backed_up)
}
