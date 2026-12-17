/// Platform-independent window identifier (maps cleanly to Win32 `HWND`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub isize);

/// Platform-independent monitor identifier (maps cleanly to Win32 `HMONITOR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MonitorId(pub isize);

/// Screen-space rectangle in virtual desktop pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    /// Returns `(center_x, center_y)` scaled by 2 (`2 * x + width`) to avoid integer truncation loss.
    pub const fn center_x2(self) -> (i64, i64) {
        (
            (self.x as i64) * 2 + (self.width as i64),
            (self.y as i64) * 2 + (self.height as i64),
        )
    }

    pub const fn is_valid(self) -> bool {
        self.width > 0 && self.height > 0
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// Cardinal directions for focus, movement, and multi-monitor navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// 4-way Krohnkite-style rotation of the Master-Stack layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Orientation {
    /// Master on the left, stack vertically on the right (0 deg).
    #[default]
    MasterLeft,
    /// Master on top, stack horizontally on the bottom (90 deg).
    MasterTop,
    /// Master on the right, stack vertically on the left (180 deg).
    MasterRight,
    /// Master on the bottom, stack horizontally on the top (270 deg).
    MasterBottom,
}

impl Orientation {
    /// Rotates the layout 90 degrees clockwise:
    /// `MasterLeft -> MasterTop -> MasterRight -> MasterBottom -> MasterLeft`.
    #[must_use]
    pub const fn rotate_cw(self) -> Self {
        match self {
            Self::MasterLeft => Self::MasterTop,
            Self::MasterTop => Self::MasterRight,
            Self::MasterRight => Self::MasterBottom,
            Self::MasterBottom => Self::MasterLeft,
        }
    }
}

/// Active tiling mode for a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LayoutMode {
    #[default]
    MasterStack,
    Monocle,
}

/// Method used to hide windows belonging to inactive workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HideMethod {
    /// Cleanly hides inactive windows (`SW_HIDE`) for a clutter-free taskbar.
    #[default]
    Hide,
    /// Minimizes inactive windows (`SW_SHOWMINNOACTIVE`) so they remain in the taskbar.
    Minimize,
}

/// Metadata supplied by the platform layer when a window is discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub process: String,
    pub class: String,
    pub title: String,
    pub monitor: MonitorId,
    /// True if the platform layer detected this window should float by default
    /// (e.g., dialog frame or non-resizable window).
    pub floating_hint: bool,
}

/// Information about an attached monitor and its usable work area (excluding taskbar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorInfo {
    pub id: MonitorId,
    pub work_area: Rect,
    pub primary: bool,
}

/// Computed target rectangle for a single window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPlacement {
    pub id: WindowId,
    pub rect: Rect,
}

/// High-level user or hotkey commands handled by the core engine.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Focus(Direction),
    Move(Direction),
    SwapWithMaster,
    RotateLayout,
    ToggleMonocle,
    ResizeMaster(f32),
    ChangeMasterCount(i32),
    ToggleFloating,
    FocusWorkspace(String),
    MoveToWorkspace { workspace: String, follow: bool },
    FocusMonitor(Direction),
    MoveToMonitor(Direction),
    CloseWindow,
    TogglePause,
    ReloadConfig,
    Quit,
}

/// Concrete side-effect commands emitted by the pure core engine for the platform layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformCommand {
    ApplyLayout(Vec<WindowPlacement>),
    ShowWindow(WindowId),
    HideWindow { id: WindowId, method: HideMethod },
    FocusWindow(WindowId),
    RaiseWindow(WindowId),
    CloseWindow(WindowId),
}
