pub mod journal;

#[cfg(windows)]
mod win32;

use std::path::{Path, PathBuf};

use tessera_config::TesseraConfig;
use thiserror::Error;

pub use journal::{HiddenWindowEntry, JournalError, RecoveryJournal};

/// Current status of Tessera's user-level Windows autostart entry (`HKCU\...\Run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartStatus {
    Enabled(String),
    Disabled,
}

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("another instance of Tessera is already running")]
    AlreadyRunning,
    #[error("Win32 API error during {operation}: {detail}")]
    Win32 {
        operation: &'static str,
        detail: String,
    },
    #[error("recovery journal error: {0}")]
    Journal(#[from] JournalError),
    #[error("this operation is only supported on Windows")]
    UnsupportedPlatform,
}

/// Restores all windows recorded in `journal_path` (emergency CLI recovery).
/// Returns the number of window handles restored.
pub fn restore_from_journal(journal_path: &Path) -> Result<usize, PlatformError> {
    let journal = RecoveryJournal::new(journal_path.to_path_buf());
    let entries = journal.load_hidden()?;
    if entries.is_empty() {
        let _ = journal.clear();
        return Ok(0);
    }

    #[cfg(windows)]
    {
        let restored = win32::window::restore_windows_emergency(&entries);
        let _ = journal.clear();
        Ok(restored)
    }

    #[cfg(not(windows))]
    {
        let _ = entries;
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// Installs the global emergency panic hook that immediately unhides every hidden window
/// (both from live in-memory state and from `journal_path`) before the process aborts.
pub fn install_emergency_panic_hook(journal_path: std::path::PathBuf) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        #[cfg(windows)]
        {
            win32::runtime::emergency_restore_all(&journal_path);
        }
        #[cfg(not(windows))]
        {
            let _ = &journal_path;
        }
        default_hook(info);
    }));
}

/// Attaches stdout/stderr to the parent console (e.g. PowerShell/cmd) when Tessera is
/// compiled with `windows_subsystem = "windows"`, while keeping double-click and Autostart
/// launches 100% silent with zero terminal window.
pub fn attach_parent_console_if_present() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        // SAFETY: Safe Win32 call; harmlessly returns an error if there is no parent console.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

/// Installs `exe_path` into `install_dir\tessera.exe` (if not already running from there)
/// and registers Tessera in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (Option A only).
pub fn install_and_enable_autostart(
    exe_path: &Path,
    install_dir: &Path,
) -> Result<PathBuf, PlatformError> {
    #[cfg(windows)]
    {
        win32::autostart::install_and_enable_autostart(exe_path, install_dir)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe_path, install_dir);
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// Registers Tessera in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (Option A only).
pub fn enable_autostart(exe_path: &Path) -> Result<(), PlatformError> {
    #[cfg(windows)]
    {
        win32::autostart::enable_autostart(exe_path)
    }
    #[cfg(not(windows))]
    {
        let _ = exe_path;
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// Removes Tessera from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn disable_autostart() -> Result<(), PlatformError> {
    #[cfg(windows)]
    {
        win32::autostart::disable_autostart()
    }
    #[cfg(not(windows))]
    {
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// Queries whether Tessera is registered in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn autostart_status() -> Result<AutostartStatus, PlatformError> {
    #[cfg(windows)]
    {
        win32::autostart::autostart_status()
    }
    #[cfg(not(windows))]
    {
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// Runs the blocking, 100% event-driven Windows tiling manager loop.
pub fn run_event_loop(
    config: TesseraConfig,
    app_dir: &Path,
    config_path: &Path,
    journal_path: &Path,
) -> Result<(), PlatformError> {
    #[cfg(windows)]
    {
        win32::runtime::run(config, app_dir, config_path, journal_path)
    }
    #[cfg(not(windows))]
    {
        let _ = (config, app_dir, config_path, journal_path);
        Err(PlatformError::UnsupportedPlatform)
    }
}
