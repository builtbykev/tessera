#![forbid(unsafe_code)]

pub mod layout;
pub mod rules;
pub mod state;
pub mod types;

pub use layout::{compute_layout, find_neighbor, LayoutParams, MinSize};
pub use rules::{glob_match, RuleAction, RuleMatch, WindowRule};
pub use state::{EngineConfig, TesseraEngine};
pub use types::{
    Command, Direction, HideMethod, LayoutMode, MonitorId, MonitorInfo, Orientation,
    PlatformCommand, Rect, WindowId, WindowInfo, WindowPlacement,
};
