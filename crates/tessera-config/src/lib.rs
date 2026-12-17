#![forbid(unsafe_code)]

pub mod defaults;
pub mod hotkey;
pub mod schema;

pub use defaults::DEFAULT_CONFIG_YAML;
pub use hotkey::{HotkeySpec, Modifiers, VirtualKey};
pub use schema::{
    ConfigError, KeybindingConfig, TesseraConfig, MAX_CONFIG_BYTES, SUPPORTED_CONFIG_VERSION,
};
