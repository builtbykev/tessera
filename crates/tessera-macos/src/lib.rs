pub mod cli;
pub mod defaults;
pub mod keymap;

#[cfg(target_os = "macos")]
mod macos;

use std::path::Path;

use tessera_config::TesseraConfig;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MacError {
    #[error("Accessibility permission required: grant access in System Settings -> Privacy & Security -> Accessibility")]
    AccessibilityDenied,
    #[error("another instance of tessera-macos is already running")]
    AlreadyRunning,
    #[error("macOS API error in {operation}: {detail}")]
    Platform {
        operation: &'static str,
        detail: String,
    },
    #[error("tessera-macos runtime is only supported on macOS")]
    UnsupportedPlatform,
}

/// Runs the blocking, event-driven macOS tiling loop (`AXUIElement` + Carbon `RegisterEventHotKey`).
pub fn run_event_loop(config: TesseraConfig, config_path: &Path) -> Result<(), MacError> {
    #[cfg(target_os = "macos")]
    {
        macos::runtime::run(config, config_path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (config, config_path);
        Err(MacError::UnsupportedPlatform)
    }
}

/// Installs a panic hook that unminimizes any windows hidden by Tessera before aborting.
pub fn install_emergency_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        #[cfg(target_os = "macos")]
        {
            macos::runtime::emergency_restore_all();
        }
        default_hook(info);
    }));
}
