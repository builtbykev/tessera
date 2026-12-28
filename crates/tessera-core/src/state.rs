use std::collections::HashMap;

use crate::layout::{
    compute_layout_with_splits, find_neighbor, find_neighbor_rect, partition_master_stack,
    usable_area, LayoutParams, MinSize, MAX_MASTER_RATIO, MAX_STACK_SPLIT_RATIO, MIN_MASTER_RATIO,
    MIN_STACK_SPLIT_RATIO,
};
use crate::rules::{RuleAction, WindowRule};
use crate::types::{
    Command, Direction, HideMethod, LayoutMode, MonitorId, MonitorInfo, Orientation,
    PlatformCommand, Rect, WindowId, WindowInfo, WindowPlacement,
};

/// Runtime configuration passed into [`TesseraEngine`].
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    pub inner_gap: i32,
    pub outer_gap: i32,
    pub default_master_ratio: f32,
    pub default_master_count: usize,
    pub resize_step: f32,
    pub hide_method: HideMethod,
    /// Optional RGB focus border color applied natively via Windows 11 `DWMWA_BORDER_COLOR`.
    pub focused_border_color: Option<[u8; 3]>,
    pub rules: Vec<WindowRule>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            inner_gap: 8,
            outer_gap: 8,
            default_master_ratio: 0.55,
            default_master_count: 1,
            resize_step: 0.025,
            hide_method: HideMethod::Hide,
            focused_border_color: None,
            rules: Vec::new(),
        }
    }
}

/// Minimum pixel delta required before treating a mouse drag as a deliberate resize
/// (avoids reacting to 1-2 px DWM rounding jitter during normal titlebar drags).
const MOUSE_RESIZE_THRESHOLD_PX: i32 = 3;

#[derive(Debug, Clone)]
struct Workspace {
    name: String,
    monitor: Option<MonitorId>,
    tiled: Vec<WindowId>,
    floating: Vec<WindowId>,
    focused: Option<WindowId>,
    orientation: Orientation,
    mode: LayoutMode,
    master_ratio: f32,
    master_count: usize,
    /// `true` when `master_count` was temporarily bumped to 2 by dragging a stack window onto
    /// the top/bottom edge of the sole Master (resets cleanly if the workspace drops to `<= 2`).
    drag_split_master: bool,
    /// Independent split ratio `(0.15..=0.85)` for each internal node inside the dwindle stack
    /// (length `stack_count.saturating_sub(1)`).
    stack_splits: Vec<f32>,
    /// Heap-indexed split ratios for overflow windows inside Master (`W7..W14+`):
    /// index `0` is hero `W1` vs tail (`W7+`); children of `i` sit at `2*i + 1` and `2*i + 2`.
    /// Entries `<= 0.0` mean "use default fair ratio (`mid / len`)".
    master_splits: Vec<f32>,
}

fn sanitize_master_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO)
    } else {
        0.55
    }
}

impl Workspace {
    fn new(name: String, config: &EngineConfig) -> Self {
        Self {
            name,
            monitor: None,
            tiled: Vec::new(),
            floating: Vec::new(),
            focused: None,
            orientation: Orientation::MasterLeft,
            mode: LayoutMode::MasterStack,
            master_ratio: sanitize_master_ratio(config.default_master_ratio),
            master_count: config.default_master_count.clamp(1, 8),
            drag_split_master: false,
            stack_splits: Vec::new(),
            master_splits: Vec::new(),
        }
    }

    fn reset_stack_weights(&mut self) {
        let stack_len = partition_master_stack(self.master_count, self.tiled.len())
            .1
            .len();
        self.stack_splits = vec![0.5; stack_len.saturating_sub(1)];
        self.master_splits.clear();
    }

    fn ensure_stack_splits(&mut self) {
        let stack_len = partition_master_stack(self.master_count, self.tiled.len())
            .1
            .len();
        let needed = stack_len.saturating_sub(1);
        if self.stack_splits.len() != needed {
            self.stack_splits = vec![0.5; needed];
        }
    }

    fn layout_params(&self, config: &EngineConfig) -> LayoutParams {
        LayoutParams {
            inner_gap: config.inner_gap,
            outer_gap: config.outer_gap,
            master_ratio: self.master_ratio,
            master_count: self.master_count,
            orientation: self.orientation,
            mode: self.mode,
        }
    }

    fn all_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.tiled.iter().chain(self.floating.iter()).copied()
    }

    fn remove_window(&mut self, id: WindowId, config: &EngineConfig) -> bool {
        let mut removed = false;
        if let Some(pos) = self.tiled.iter().position(|&w| w == id) {
            self.tiled.remove(pos);
            if self.tiled.is_empty() {
                self.master_ratio = sanitize_master_ratio(config.default_master_ratio);
                self.master_count = config.default_master_count.clamp(1, 8);
                self.drag_split_master = false;
                self.stack_splits.clear();
                self.master_splits.clear();
            } else if self.drag_split_master && self.tiled.len() <= 2 {
                self.master_count = 1;
                self.drag_split_master = false;
            }
            self.reset_stack_weights();
            removed = true;
            if self.focused == Some(id) {
                self.focused = self
                    .tiled
                    .get(pos)
                    .or_else(|| pos.checked_sub(1).and_then(|p| self.tiled.get(p)))
                    .or_else(|| self.floating.first())
                    .copied();
            }
        } else if let Some(pos) = self.floating.iter().position(|&w| w == id) {
            self.floating.remove(pos);
            removed = true;
            if self.focused == Some(id) {
                self.focused = self
                    .floating
                    .get(pos)
                    .or_else(|| self.tiled.first())
                    .or_else(|| self.floating.first())
                    .copied();
            }
        }
        removed
    }
}

#[derive(Debug, Clone)]
struct ManagedWindow {
    workspace_idx: usize,
    floating: bool,
    /// `true` when the window floated automatically from `floating_hint` (e.g. a startup splash
    /// window without `WS_THICKFRAME`) rather than a user rule or manual `toggle_floating`.
    auto_floated: bool,
    hidden: bool,
    min_size: MinSize,
}

/// Core deterministic state machine for Tessera.
///
/// Consumes window/monitor events and user commands and emits side-effect-free
/// [`PlatformCommand`] batches for the Win32 platform layer to execute.
#[derive(Debug)]
pub struct TesseraEngine {
    config: EngineConfig,
    monitors: Vec<MonitorInfo>,
    active_monitor: Option<MonitorId>,
    workspaces: Vec<Workspace>,
    active_workspace_by_monitor: HashMap<MonitorId, usize>,
    windows: HashMap<WindowId, ManagedWindow>,
    focused_window: Option<WindowId>,
    paused: bool,
}

impl TesseraEngine {
    /// Creates a new engine initialized with the given monitors, workspace names, and config.
    pub fn new(
        monitors: Vec<MonitorInfo>,
        workspace_names: &[String],
        config: EngineConfig,
    ) -> Self {
        let names: Vec<String> = if workspace_names.is_empty() {
            vec!["1".into(), "2".into(), "3".into(), "4".into()]
        } else {
            workspace_names.to_vec()
        };

        let mut workspaces: Vec<Workspace> = names
            .into_iter()
            .map(|n| Workspace::new(n, &config))
            .collect();

        // Ensure at least as many workspaces as monitors so every monitor starts active.
        while workspaces.len() < monitors.len() {
            let next_name = next_unique_workspace_name(&workspaces);
            workspaces.push(Workspace::new(next_name, &config));
        }

        let mut active_workspace_by_monitor = HashMap::new();
        for (idx, mon) in monitors.iter().enumerate() {
            active_workspace_by_monitor.insert(mon.id, idx);
            workspaces[idx].monitor = Some(mon.id);
        }

        let active_monitor = monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| monitors.first())
            .map(|m| m.id);

        Self {
            config,
            monitors,
            active_monitor,
            workspaces,
            active_workspace_by_monitor,
            windows: HashMap::new(),
            focused_window: None,
            paused: false,
        }
    }

    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    pub const fn focused_window(&self) -> Option<WindowId> {
        self.focused_window
    }

    pub const fn focused_border_color(&self) -> Option<[u8; 3]> {
        self.config.focused_border_color
    }

    pub const fn active_monitor(&self) -> Option<MonitorId> {
        self.active_monitor
    }

    /// Returns the active workspace name for the currently active monitor.
    pub fn active_workspace_name(&self) -> Option<&str> {
        let mon = self.active_monitor?;
        let &ws_idx = self.active_workspace_by_monitor.get(&mon)?;
        self.workspaces.get(ws_idx).map(|w| w.name.as_str())
    }

    /// Returns the orientation of the currently active workspace.
    pub fn active_orientation(&self) -> Option<Orientation> {
        let ws_idx = self.active_workspace_idx()?;
        self.workspaces.get(ws_idx).map(|w| w.orientation)
    }

    /// Returns the layout mode of the currently active workspace.
    pub fn active_mode(&self) -> Option<LayoutMode> {
        let ws_idx = self.active_workspace_idx()?;
        self.workspaces.get(ws_idx).map(|w| w.mode)
    }

    /// Returns `true` if `id` is currently tracked by Tessera (tiled, floating, or hidden).
    pub fn contains_window(&self, id: WindowId) -> bool {
        self.windows.contains_key(&id)
    }

    /// Returns `true` if `id` is currently hidden by Tessera (O(1), allocation-free).
    pub fn is_window_hidden(&self, id: WindowId) -> bool {
        self.windows.get(&id).is_some_and(|w| w.hidden)
    }

    /// Returns `true` if `id` was auto-floated via `floating_hint` (eligible for promotion if
    /// the app later adds a resizable window frame, e.g., browser startup splash windows).
    pub fn is_auto_floated(&self, id: WindowId) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|w| w.floating && w.auto_floated)
    }

    /// Returns the expected screen-space target rectangle if `id` is currently a visible tiled
    /// window on an active monitor (used to re-snap startup windows that overwrite their own
    /// geometry shortly after opening).
    pub fn expected_tiled_rect(&self, id: WindowId) -> Option<Rect> {
        if self.paused {
            return None;
        }
        let managed = self.windows.get(&id)?;
        if managed.floating || managed.hidden {
            return None;
        }
        let mon_id = self.monitor_showing_workspace(managed.workspace_idx)?;
        self.compute_monitor_placements(mon_id, managed.workspace_idx)
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.rect)
    }

    /// Emits an `ApplyLayout` command for the monitor displaying `id`'s workspace if `id` is a
    /// visible tiled window.
    pub fn reapply_layout_for_window(&self, id: WindowId) -> Vec<PlatformCommand> {
        if self.paused {
            return Vec::new();
        }
        let Some(managed) = self.windows.get(&id) else {
            return Vec::new();
        };
        if managed.floating || managed.hidden {
            return Vec::new();
        }
        let Some(mon_id) = self.monitor_showing_workspace(managed.workspace_idx) else {
            return Vec::new();
        };
        let mut cmds = Vec::new();
        self.push_layout_for_monitor(mon_id, &mut cmds);
        cmds
    }

    /// Promotes an auto-floated window (`floating_hint == true` at startup) into tiling once the
    /// application upgrades it to a resizable frame. Never overrides manual `toggle_floating` or
    /// explicit `float` / `ignore` YAML rules.
    pub fn promote_if_resizable(&mut self, info: &WindowInfo) -> Vec<PlatformCommand> {
        if info.floating_hint {
            return Vec::new();
        }
        let Some(managed) = self.windows.get(&info.id) else {
            return Vec::new();
        };
        if !managed.floating || !managed.auto_floated {
            return Vec::new();
        }
        for rule in &self.config.rules {
            if rule.matcher.matches(info)
                && matches!(rule.action, RuleAction::Ignore | RuleAction::Float)
            {
                return Vec::new();
            }
        }

        let ws_idx = managed.workspace_idx;
        let is_hidden = managed.hidden;
        if let Some(m) = self.windows.get_mut(&info.id) {
            m.floating = false;
            m.auto_floated = false;
        }
        let ws = &mut self.workspaces[ws_idx];
        ws.floating.retain(|&w| w != info.id);
        if !ws.tiled.contains(&info.id) {
            ws.tiled.push(info.id);
            ws.reset_stack_weights();
        }

        let mut cmds = Vec::new();
        if !self.paused && !is_hidden {
            if let Some(mon_id) = self.monitor_showing_workspace(ws_idx) {
                self.push_layout_for_monitor(mon_id, &mut cmds);
            }
        }
        cmds
    }

    /// Returns all currently hidden window IDs (used to persist the crash-recovery journal).
    pub fn hidden_windows(&self) -> Vec<WindowId> {
        let mut ids: Vec<WindowId> = self
            .windows
            .iter()
            .filter_map(|(&id, w)| w.hidden.then_some(id))
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Returns the ordered tiled windows for a workspace by name (useful for inspection & tests).
    pub fn workspace_tiled_windows(&self, name: &str) -> Option<&[WindowId]> {
        let idx = self.find_workspace_idx(name)?;
        Some(&self.workspaces[idx].tiled)
    }

    /// Returns the floating windows for a workspace by name.
    pub fn workspace_floating_windows(&self, name: &str) -> Option<&[WindowId]> {
        let idx = self.find_workspace_idx(name)?;
        Some(&self.workspaces[idx].floating)
    }

    /// Handles a newly created or discovered window.
    pub fn add_window(&mut self, info: &WindowInfo) -> Vec<PlatformCommand> {
        if self.windows.contains_key(&info.id) {
            return Vec::new();
        }

        let mut should_float = info.floating_hint;
        let mut rule_floated = false;
        let mut assigned_ws_idx: Option<usize> = None;

        for rule in &self.config.rules {
            if rule.matcher.matches(info) {
                match &rule.action {
                    RuleAction::Ignore => return Vec::new(),
                    RuleAction::Float => {
                        should_float = true;
                        rule_floated = true;
                    }
                    RuleAction::AssignWorkspace(ws_name) => {
                        if let Some(idx) = self.find_workspace_idx(ws_name) {
                            assigned_ws_idx = Some(idx);
                        }
                    }
                }
            }
        }

        let auto_floated = should_float && !rule_floated;

        let target_ws_idx = if let Some(idx) = assigned_ws_idx {
            idx
        } else if let Some(&idx) = self.active_workspace_by_monitor.get(&info.monitor) {
            idx
        } else if let Some(idx) = self.active_workspace_idx() {
            idx
        } else {
            return Vec::new();
        };

        let is_visible = self.is_workspace_visible(target_ws_idx);
        let id = info.id;

        if should_float {
            self.workspaces[target_ws_idx].floating.push(id);
        } else {
            self.workspaces[target_ws_idx].tiled.push(id);
            self.workspaces[target_ws_idx].reset_stack_weights();
        }

        self.windows.insert(
            id,
            ManagedWindow {
                workspace_idx: target_ws_idx,
                floating: should_float,
                auto_floated,
                hidden: !is_visible && !self.paused,
                min_size: MinSize::default(),
            },
        );

        let mut cmds = Vec::new();
        if is_visible {
            if !self.paused {
                self.workspaces[target_ws_idx].focused = Some(id);
                self.focused_window = Some(id);
                if let Some(mon_id) = self.monitor_showing_workspace(target_ws_idx) {
                    self.active_monitor = Some(mon_id);
                    if !should_float {
                        self.push_layout_for_monitor(mon_id, &mut cmds);
                    }
                }
                if self.workspaces[target_ws_idx].mode == LayoutMode::Monocle && !should_float {
                    cmds.push(PlatformCommand::RaiseWindow(id));
                }
            }
        } else if !self.paused {
            cmds.push(PlatformCommand::HideWindow {
                id,
                method: self.config.hide_method,
            });
        }

        cmds
    }

    /// Handles a closed or destroyed window.
    pub fn remove_window(&mut self, id: WindowId) -> Vec<PlatformCommand> {
        let Some(managed) = self.windows.remove(&id) else {
            return Vec::new();
        };

        let ws_idx = managed.workspace_idx;
        if let Some(ws) = self.workspaces.get_mut(ws_idx) {
            ws.remove_window(id, &self.config);
        }

        let mut cmds = Vec::new();
        let was_global_focus = self.focused_window == Some(id);
        let new_focus = self.workspaces.get(ws_idx).and_then(|w| w.focused);
        if was_global_focus {
            self.focused_window = new_focus;
        }

        if !self.paused {
            if let Some(mon_id) = self.monitor_showing_workspace(ws_idx) {
                if !managed.floating {
                    self.push_layout_for_monitor(mon_id, &mut cmds);
                }
                if let Some(next_id) = new_focus {
                    if self.workspaces[ws_idx].mode == LayoutMode::Monocle {
                        cmds.push(PlatformCommand::RaiseWindow(next_id));
                    }
                    if was_global_focus {
                        cmds.push(PlatformCommand::FocusWindow(next_id));
                    }
                }
            }
        }

        cmds
    }

    /// Synchronizes engine focus state when the user focuses a window externally (e.g. mouse click).
    pub fn on_window_focused(&mut self, id: WindowId) -> Vec<PlatformCommand> {
        if self.paused {
            return Vec::new();
        }
        let Some(managed) = self.windows.get(&id).cloned() else {
            return Vec::new();
        };
        let ws_idx = managed.workspace_idx;

        if self.is_workspace_visible(ws_idx) {
            self.workspaces[ws_idx].focused = Some(id);
            self.focused_window = Some(id);
            if let Some(mon_id) = self.monitor_showing_workspace(ws_idx) {
                self.active_monitor = Some(mon_id);
            }
            return Vec::new();
        }

        // A window on an inactive workspace was activated externally (e.g. taskbar/app notification).
        // Switch the active monitor cleanly to that workspace so state never desynchronizes.
        let ws_name = self.workspaces[ws_idx].name.clone();
        self.workspaces[ws_idx].focused = Some(id);
        self.focused_window = Some(id);
        self.focus_workspace(&ws_name)
    }

    /// Updates monitor topology (e.g., on `WM_DISPLAYCHANGE` or DPI change).
    pub fn update_monitors(&mut self, new_monitors: Vec<MonitorInfo>) -> Vec<PlatformCommand> {
        if new_monitors.is_empty() {
            return Vec::new();
        }

        self.monitors = new_monitors;
        let primary_id = self
            .monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| self.monitors.first())
            .map(|m| m.id);

        // Remove stale monitor entries.
        let valid_ids: Vec<MonitorId> = self.monitors.iter().map(|m| m.id).collect();
        self.active_workspace_by_monitor
            .retain(|mon_id, _| valid_ids.contains(mon_id));

        for ws in &mut self.workspaces {
            if let Some(m) = ws.monitor {
                if !valid_ids.contains(&m) {
                    ws.monitor = primary_id;
                }
            }
        }

        // Ensure every monitor has an active workspace assigned.
        for &mon_id in &valid_ids {
            if !self.active_workspace_by_monitor.contains_key(&mon_id) {
                let candidate = (0..self.workspaces.len())
                    .find(|idx| !self.is_workspace_visible(*idx))
                    .unwrap_or_else(|| {
                        let next_name = next_unique_workspace_name(&self.workspaces);
                        self.workspaces
                            .push(Workspace::new(next_name, &self.config));
                        self.workspaces.len() - 1
                    });
                self.active_workspace_by_monitor.insert(mon_id, candidate);
                self.workspaces[candidate].monitor = Some(mon_id);
            }
        }

        if !self.active_monitor.is_some_and(|m| valid_ids.contains(&m)) {
            self.active_monitor = primary_id;
        }

        // Clear cached per-window minimum sizes because monitor resolution or DPI may have changed.
        for managed in self.windows.values_mut() {
            managed.min_size = MinSize::default();
        }

        let mut cmds = Vec::new();
        if !self.paused {
            // Hide windows belonging to workspaces that are no longer visible on any monitor
            // (e.g., when a secondary monitor is unplugged).
            for ws_idx in 0..self.workspaces.len() {
                if !self.is_workspace_visible(ws_idx) {
                    let ids: Vec<WindowId> = self.workspaces[ws_idx].all_windows().collect();
                    for win_id in ids {
                        if let Some(m) = self.windows.get_mut(&win_id) {
                            if !m.hidden {
                                m.hidden = true;
                                cmds.push(PlatformCommand::HideWindow {
                                    id: win_id,
                                    method: self.config.hide_method,
                                });
                            }
                        }
                    }
                }
            }

            // Ensure windows on visible workspaces are shown and laid out cleanly.
            for &mon_id in &valid_ids {
                if let Some(&ws_idx) = self.active_workspace_by_monitor.get(&mon_id) {
                    let ids: Vec<WindowId> = self.workspaces[ws_idx].all_windows().collect();
                    for win_id in ids {
                        if let Some(m) = self.windows.get_mut(&win_id) {
                            if m.hidden {
                                m.hidden = false;
                                cmds.push(PlatformCommand::ShowWindow(win_id));
                            }
                        }
                    }
                }
                self.push_layout_for_monitor(mon_id, &mut cmds);
            }

            // If the previously focused window became hidden due to monitor disconnect,
            // move focus cleanly to the active monitor's visible workspace.
            let focus_is_hidden = self
                .focused_window
                .is_some_and(|id| self.windows.get(&id).map_or(true, |w| w.hidden));
            if focus_is_hidden {
                let fallback = self.active_workspace_idx().and_then(|ws_idx| {
                    self.workspaces[ws_idx]
                        .focused
                        .or_else(|| self.workspaces[ws_idx].tiled.first().copied())
                        .or_else(|| self.workspaces[ws_idx].floating.first().copied())
                });
                self.focused_window = fallback;
                if let Some(fid) = fallback {
                    cmds.push(PlatformCommand::FocusWindow(fid));
                }
            }
        }

        cmds
    }

    /// Handles the end of a mouse move/resize drag on `id`.
    ///
    /// - Floating windows remain completely free.
    /// - Tiled windows dragged to another monitor move cleanly to that monitor's active workspace.
    /// - Tiled windows resized via border drag on the same monitor update `master_ratio` (for
    ///   Master ↔ Stack resizes) and/or `stack_weights` (for adjacent Stack ↔ Stack resizes),
    ///   then re-layout all neighbors cleanly to the new shared border!
    /// - Tiled windows dragged by titlebar onto another window swap positions; dropping a stack
    ///   window onto the bottom/top edge of the sole Master (with 3+ windows) splits Master
    ///   horizontally into 2 stacked tiles!
    pub fn on_window_move_size_end(
        &mut self,
        id: WindowId,
        new_monitor: MonitorId,
        new_rect: Option<Rect>,
        drop_point: Option<(i32, i32)>,
    ) -> Vec<PlatformCommand> {
        if self.paused {
            return Vec::new();
        }
        let Some(managed) = self.windows.get(&id).cloned() else {
            return Vec::new();
        };
        if managed.floating {
            return Vec::new();
        }

        let src_ws_idx = managed.workspace_idx;
        let src_mon = self.monitor_showing_workspace(src_ws_idx);

        if let Some(&target_ws_idx) = self.active_workspace_by_monitor.get(&new_monitor) {
            if target_ws_idx != src_ws_idx {
                self.workspaces[src_ws_idx].remove_window(id, &self.config);
                self.workspaces[target_ws_idx].tiled.push(id);
                self.workspaces[target_ws_idx].reset_stack_weights();
                self.workspaces[target_ws_idx].focused = Some(id);
                if let Some(m) = self.windows.get_mut(&id) {
                    m.workspace_idx = target_ws_idx;
                    m.hidden = false;
                }
                self.active_monitor = Some(new_monitor);
                self.focused_window = Some(id);

                let mut cmds = Vec::new();
                if let Some(smon) = src_mon {
                    self.push_layout_for_monitor(smon, &mut cmds);
                }
                self.push_layout_for_monitor(new_monitor, &mut cmds);
                return cmds;
            }
        }

        let Some(smon) = src_mon else {
            return Vec::new();
        };

        let resized = new_rect
            .filter(|r| r.is_valid())
            .is_some_and(|actual| self.apply_mouse_resize(smon, src_ws_idx, id, actual));

        if !resized {
            if let Some(cursor) = drop_point {
                self.apply_mouse_drop(smon, src_ws_idx, id, cursor);
            }
        }

        let mut cmds = Vec::new();
        self.push_layout_for_monitor(smon, &mut cmds);
        cmds
    }

    /// Records observed Windows minimum sizes (`WM_GETMINMAXINFO`) for tiled windows that refused
    /// to shrink to their target slot and returns a single redistributed layout if any constraint
    /// increased.
    ///
    /// Monotonic and idempotent: reporting the same or smaller minimum sizes again returns an empty
    /// command vector so layout feedback can never loop.
    pub fn report_window_min_sizes(
        &mut self,
        reported: &[(WindowId, MinSize)],
    ) -> Vec<PlatformCommand> {
        if self.paused || reported.is_empty() {
            return Vec::new();
        }

        let mut dirty_monitors: Vec<MonitorId> = Vec::new();

        for &(id, obs) in reported {
            let Some((ws_idx, floating, hidden)) = self
                .windows
                .get(&id)
                .map(|m| (m.workspace_idx, m.floating, m.hidden))
            else {
                continue;
            };
            if floating || hidden {
                continue;
            }
            let Some(mon_id) = self.monitor_showing_workspace(ws_idx) else {
                continue;
            };
            let Some(work_area) = self.monitor_rect(mon_id) else {
                continue;
            };
            let usable = usable_area(work_area, self.config.outer_gap);
            // Cap any single window's learned minimum to 75% of the usable axis so a misbehaving
            // window can never claim the entire monitor and crush sibling windows.
            let max_w = (usable.width * 3) / 4;
            let max_h = (usable.height * 3) / 4;

            let Some(managed) = self.windows.get_mut(&id) else {
                continue;
            };
            let mut changed = false;
            if obs.width > 0 {
                let clamped_w = obs.width.min(max_w);
                if clamped_w > managed.min_size.width {
                    managed.min_size.width = clamped_w;
                    changed = true;
                }
            }
            if obs.height > 0 {
                let clamped_h = obs.height.min(max_h);
                if clamped_h > managed.min_size.height {
                    managed.min_size.height = clamped_h;
                    changed = true;
                }
            }
            if changed && !dirty_monitors.contains(&mon_id) {
                dirty_monitors.push(mon_id);
            }
        }

        let mut cmds = Vec::new();
        for mon_id in dirty_monitors {
            self.push_layout_for_monitor(mon_id, &mut cmds);
        }
        cmds
    }

    fn apply_mouse_resize(
        &mut self,
        mon_id: MonitorId,
        ws_idx: usize,
        id: WindowId,
        actual: Rect,
    ) -> bool {
        let Some(work_area) = self.monitor_rect(mon_id) else {
            return false;
        };
        if self.workspaces[ws_idx].mode != LayoutMode::MasterStack {
            return false;
        }
        let tiled_len = self.workspaces[ws_idx].tiled.len();
        if tiled_len < 2 {
            return false;
        }
        let Some(win_pos) = self.workspaces[ws_idx].tiled.iter().position(|&w| w == id) else {
            return false;
        };

        let old_placements = self.compute_monitor_placements(mon_id, ws_idx);
        let Some(old_rect) = old_placements.iter().find(|p| p.id == id).map(|p| p.rect) else {
            return false;
        };

        let mut did_resize = false;
        let usable = usable_area(work_area, self.config.outer_gap);
        let inner = self.config.inner_gap.max(0);
        let orientation = self.workspaces[ws_idx].orientation;
        let (master_indices, stack_indices) =
            partition_master_stack(self.workspaces[ws_idx].master_count, tiled_len);
        let is_master = master_indices.contains(&win_pos);
        let stack_pos = stack_indices.iter().position(|&i| i == win_pos);
        let has_stack = !stack_indices.is_empty();

        // 1. Primary-axis resize (Master <-> Stack divider)
        // Only react when the *shared* Master/Stack border moved (e.g., Master's right edge or
        // Stack's left edge in `MasterLeft`), so resizing a nested vertical dwindle split inside
        // the stack (like `W3 | W4`) never accidentally moves Master!
        if has_stack {
            let is_horizontal = matches!(
                orientation,
                Orientation::MasterLeft | Orientation::MasterRight
            );
            let usable_primary = if is_horizontal {
                usable.width
            } else {
                usable.height
            };
            let (old_primary, actual_primary) = if is_horizontal {
                (old_rect.width, actual.width)
            } else {
                (old_rect.height, actual.height)
            };
            let touches_divider = window_touches_divider(
                orientation,
                &old_placements,
                &master_indices,
                &stack_indices,
                old_rect,
                is_master,
            );
            let shared_edge_moved =
                touches_divider && is_shared_edge_moved(orientation, old_rect, actual, is_master);

            if shared_edge_moved
                && (actual_primary - old_primary).abs() >= MOUSE_RESIZE_THRESHOLD_PX
            {
                did_resize = true;
                // Clear stale cached `min_size` on the dragged axis across this workspace so a
                // transient animation spike never locks out manual mouse resizing; if any window
                // genuinely enforces a Windows minimum size, `apply_layout` re-measures it live.
                self.clear_workspace_axis_min_sizes(ws_idx, is_horizontal);

                let eff_gap = inner.clamp(0, (usable_primary - 2).max(0));
                let avail_primary = (usable_primary - eff_gap).max(2);
                let new_master_px =
                    shared_border_master_px(orientation, usable, actual, is_master, eff_gap);
                let new_ratio = (new_master_px as f32) / (avail_primary as f32);
                if new_ratio.is_finite() {
                    self.workspaces[ws_idx].master_ratio =
                        new_ratio.clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO);
                }
            }
        }

        // 2. Secondary-axis resize (independent split nodes inside Stack or Master W7..W14+)
        if let Some(stack_idx) = stack_pos {
            did_resize |= self.apply_stack_mouse_resize(
                ws_idx,
                orientation,
                inner,
                &old_placements,
                &stack_indices,
                stack_idx,
                old_rect,
                actual,
            );
        } else if is_master && has_stack && master_indices.len() >= 2 {
            if let Some(m_pos) = master_indices.iter().position(|&i| i == win_pos) {
                did_resize |= self.apply_master_tree_mouse_resize(
                    ws_idx,
                    orientation,
                    inner,
                    &old_placements,
                    &master_indices,
                    m_pos,
                    old_rect,
                    actual,
                );
            }
        }

        did_resize
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_master_tree_mouse_resize(
        &mut self,
        ws_idx: usize,
        orientation: Orientation,
        inner: i32,
        old_placements: &[WindowPlacement],
        master_indices: &[usize],
        m_pos: usize,
        old_rect: Rect,
        actual: Rect,
    ) -> bool {
        let first_tb = matches!(
            orientation,
            Orientation::MasterLeft | Orientation::MasterRight
        );
        let mut nodes: Vec<(usize, bool, i32, f32, bool)> = Vec::new();
        // Node 0: hero W1 (m_pos 0) vs tail W7+ (m_pos 1..)
        let all_rects: Vec<Rect> = master_indices
            .iter()
            .filter_map(|&i| old_placements.get(i).map(|p| p.rect))
            .collect();
        if all_rects.len() == master_indices.len() {
            let avail = rect_group_span(&all_rects, first_tb, inner);
            let cur_r = self.workspaces[ws_idx]
                .master_splits
                .first()
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(0.5);
            if m_pos == 0 {
                nodes.push((0, first_tb, avail, cur_r, true));
            } else {
                let tail_rects = &all_rects[1..];
                let divider = if first_tb {
                    tail_rects.iter().map(|r| r.y).min().unwrap_or(0)
                } else {
                    tail_rects.iter().map(|r| r.x).min().unwrap_or(0)
                };
                let start = if first_tb { old_rect.y } else { old_rect.x };
                if (start - divider).abs() <= 2 {
                    nodes.push((0, first_tb, avail, cur_r, false));
                }
                if master_indices.len() >= 3 && self.workspaces[ws_idx].master_count == 1 {
                    collect_balanced_master_nodes(
                        &master_indices[1..],
                        old_placements,
                        inner,
                        !first_tb,
                        1,
                        &self.workspaces[ws_idx].master_splits,
                        master_indices[m_pos],
                        old_rect,
                        &mut nodes,
                    );
                }
            }
        }

        let mut changed = false;
        for (node_idx, axis_tb, avail, cur_ratio, is_trailing) in nodes {
            let (delta, len_delta) = rect_edge_delta(old_rect, actual, axis_tb, is_trailing);
            if delta.abs() < MOUSE_RESIZE_THRESHOLD_PX
                || len_delta.abs() < MOUSE_RESIZE_THRESHOLD_PX
            {
                continue;
            }
            let signed_delta = if is_trailing { delta } else { -delta };
            let next = cur_ratio + (signed_delta as f32) / (avail as f32);
            if !next.is_finite() {
                continue;
            }
            self.clear_workspace_axis_min_sizes(ws_idx, !axis_tb);
            let splits = &mut self.workspaces[ws_idx].master_splits;
            if splits.len() <= node_idx {
                splits.resize(node_idx + 1, 0.0);
            }
            splits[node_idx] = next.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO);
            changed = true;
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_stack_mouse_resize(
        &mut self,
        ws_idx: usize,
        orientation: Orientation,
        inner: i32,
        old_placements: &[WindowPlacement],
        stack_indices: &[usize],
        stack_idx: usize,
        old_rect: Rect,
        actual: Rect,
    ) -> bool {
        if stack_indices.len() == 5 {
            self.apply_symmetric_5_stack_mouse_resize(
                ws_idx,
                orientation,
                inner,
                old_placements,
                stack_indices,
                stack_idx,
                old_rect,
                actual,
            )
        } else {
            stack_indices.len() >= 2
                && self.apply_dwindle_stack_mouse_resize(
                    ws_idx,
                    orientation,
                    inner,
                    old_placements,
                    stack_indices,
                    stack_idx,
                    old_rect,
                    actual,
                )
        }
    }

    fn update_stack_split(
        &mut self,
        ws_idx: usize,
        split_idx: usize,
        deltas: (i32, i32),
        avail: i32,
        axis_tb: bool,
        from_len: Option<i32>,
    ) -> bool {
        let (delta, len_delta) = deltas;
        if delta.abs() < MOUSE_RESIZE_THRESHOLD_PX || len_delta.abs() < MOUSE_RESIZE_THRESHOLD_PX {
            return false;
        }
        self.clear_workspace_axis_min_sizes(ws_idx, !axis_tb);
        self.workspaces[ws_idx].ensure_stack_splits();
        let ratio = if let Some(len) = from_len {
            (len as f32) / (avail as f32)
        } else {
            self.workspaces[ws_idx].stack_splits[split_idx] - (delta as f32) / (avail as f32)
        };
        if !ratio.is_finite() {
            return false;
        }
        self.workspaces[ws_idx].stack_splits[split_idx] =
            ratio.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO);
        true
    }

    /// Handles border resizes inside the symmetric 5-window stack (`[W2 / ([W3/W6] | [W4/W5])]`).
    /// Split slots: `0` = outer `W2` vs 2x2 grid, `1` = leading col vs trailing col,
    /// `2` = trailing col `W4` vs `W5`, `3` = leading col `W3` vs `W6`.
    #[allow(clippy::too_many_arguments)]
    fn apply_symmetric_5_stack_mouse_resize(
        &mut self,
        ws_idx: usize,
        orientation: Orientation,
        inner: i32,
        old_placements: &[WindowPlacement],
        stack_indices: &[usize],
        stack_idx: usize,
        old_rect: Rect,
        actual: Rect,
    ) -> bool {
        let tb = matches!(
            orientation,
            Orientation::MasterLeft | Orientation::MasterRight
        );
        let rect_of = |s: usize| old_placements.get(stack_indices[s]).map(|p| p.rect);
        let (Some(r0), Some(r1), Some(r2), Some(r3), Some(r4)) =
            (rect_of(0), rect_of(1), rect_of(2), rect_of(3), rect_of(4))
        else {
            return false;
        };
        let mut changed = false;
        let full_main = rect_group_span(&[r0, r1, r2, r3, r4], tb, inner);
        let grid_cross = rect_group_span(&[r1, r2, r3, r4], !tb, inner);
        let leading_col_main = rect_group_span(&[r1, r4], tb, inner);
        let trailing_col_main = rect_group_span(&[r2, r3], tb, inner);
        let act_main = if tb { actual.height } else { actual.width };
        let act_cross = if tb { actual.width } else { actual.height };

        // Outer split 0 (`W2` vs 2x2 grid)
        if matches!(stack_idx, 0..=2) {
            let trailing = stack_idx == 0;
            let d = rect_edge_delta(old_rect, actual, tb, trailing);
            let len = trailing.then_some(act_main);
            changed |= self.update_stack_split(ws_idx, 0, d, full_main, tb, len);
        }
        // Cross split 1 (`colA [W3/W6]` vs `colB [W4/W5]`)
        if matches!(stack_idx, 1..=4) {
            let trailing = stack_idx == 1 || stack_idx == 4;
            let d = rect_edge_delta(old_rect, actual, !tb, trailing);
            let len = trailing.then_some(act_cross);
            changed |= self.update_stack_split(ws_idx, 1, d, grid_cross, !tb, len);
        }
        // Column splits 2 (`W4/W5`) and 3 (`W3/W6`)
        let col_spec = match stack_idx {
            1 => Some((3, true, leading_col_main)),
            4 => Some((3, false, leading_col_main)),
            2 => Some((2, true, trailing_col_main)),
            3 => Some((2, false, trailing_col_main)),
            _ => None,
        };
        if let Some((split_idx, trailing, avail)) = col_spec {
            let d = rect_edge_delta(old_rect, actual, tb, trailing);
            let len = trailing.then_some(act_main);
            changed |= self.update_stack_split(ws_idx, split_idx, d, avail, tb, len);
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_dwindle_stack_mouse_resize(
        &mut self,
        ws_idx: usize,
        orientation: Orientation,
        inner: i32,
        old_placements: &[crate::types::WindowPlacement],
        stack_indices: &[usize],
        stack_idx: usize,
        old_rect: Rect,
        actual: Rect,
    ) -> bool {
        let stack_count = stack_indices.len();
        let first_top_bottom = matches!(
            orientation,
            Orientation::MasterLeft | Orientation::MasterRight
        );
        let container_span = |depth: usize| {
            let (mut min_c, mut max_c) = (i32::MAX, i32::MIN);
            let tb = if depth % 2 == 0 {
                first_top_bottom
            } else {
                !first_top_bottom
            };
            for &w_idx in &stack_indices[depth..] {
                if let Some(r) = old_placements.get(w_idx).map(|p| p.rect) {
                    let (s, e) = if tb {
                        (r.y, r.bottom())
                    } else {
                        (r.x, r.right())
                    };
                    min_c = min_c.min(s);
                    max_c = max_c.max(e);
                }
            }
            (max_c - min_c - inner).max(2)
        };

        let mut stack_did_resize = false;
        // Trailing edge of stack[stack_idx] controls split node `stack_idx` (vs tail).
        if stack_idx + 1 < stack_count {
            let tb = if stack_idx % 2 == 0 {
                first_top_bottom
            } else {
                !first_top_bottom
            };
            let (old_end, act_end, old_len, act_len) = if tb {
                (
                    old_rect.bottom(),
                    actual.bottom(),
                    old_rect.height,
                    actual.height,
                )
            } else {
                (
                    old_rect.right(),
                    actual.right(),
                    old_rect.width,
                    actual.width,
                )
            };
            if (act_end - old_end).abs() >= MOUSE_RESIZE_THRESHOLD_PX
                && (act_len - old_len).abs() >= MOUSE_RESIZE_THRESHOLD_PX
            {
                self.clear_workspace_axis_min_sizes(ws_idx, !tb);
                let avail = container_span(stack_idx);
                let ratio = (act_len as f32) / (avail as f32);
                if ratio.is_finite() {
                    self.workspaces[ws_idx].ensure_stack_splits();
                    self.workspaces[ws_idx].stack_splits[stack_idx] =
                        ratio.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO);
                    stack_did_resize = true;
                }
            }
        }

        // Leading edge of stack[stack_idx] controls parent (`stack_idx - 1`) or grandparent
        // (`stack_idx - 2`, the perpendicular leading edge in alternating dwindle stacks).
        for offset in [1usize, 2usize] {
            if stack_idx < offset {
                continue;
            }
            let parent = stack_idx - offset;
            let tb = if parent % 2 == 0 {
                first_top_bottom
            } else {
                !first_top_bottom
            };
            let (old_start, act_start, old_len, act_len) = if tb {
                (old_rect.y, actual.y, old_rect.height, actual.height)
            } else {
                (old_rect.x, actual.x, old_rect.width, actual.width)
            };
            let start_delta = old_start - act_start; // > 0 means grew toward parent slot
            if start_delta.abs() >= MOUSE_RESIZE_THRESHOLD_PX
                && (act_len - old_len).abs() >= MOUSE_RESIZE_THRESHOLD_PX
            {
                self.clear_workspace_axis_min_sizes(ws_idx, !tb);
                let avail = container_span(parent);
                self.workspaces[ws_idx].ensure_stack_splits();
                let cur = self.workspaces[ws_idx].stack_splits[parent];
                let next = cur - (start_delta as f32) / (avail as f32);
                if next.is_finite() {
                    self.workspaces[ws_idx].stack_splits[parent] =
                        next.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO);
                    stack_did_resize = true;
                }
            }
        }

        stack_did_resize
    }

    /// Repositions a tiled window dropped by titlebar drag onto another tiled window:
    /// - Dropping a stack window onto the top/bottom 30% of the sole Master (with 3+ windows)
    ///   splits Master horizontally into 2 stacked tiles.
    /// - Dropping onto the center of Master (or onto any other window) swaps the two tiles.
    fn apply_mouse_drop(
        &mut self,
        mon_id: MonitorId,
        ws_idx: usize,
        id: WindowId,
        (cx, cy): (i32, i32),
    ) {
        if self.workspaces[ws_idx].mode != LayoutMode::MasterStack {
            return;
        }
        let tiled_len = self.workspaces[ws_idx].tiled.len();
        if tiled_len < 2 {
            return;
        }
        let placements = self.compute_monitor_placements(mon_id, ws_idx);
        let Some(target) = placements.iter().find(|p| {
            p.id != id
                && cx >= p.rect.x
                && cx < p.rect.right()
                && cy >= p.rect.y
                && cy < p.rect.bottom()
        }) else {
            return;
        };

        let orientation = self.workspaces[ws_idx].orientation;
        let eff_master = partition_master_stack(self.workspaces[ws_idx].master_count, tiled_len)
            .0
            .len();
        let ws = &mut self.workspaces[ws_idx];
        let Some(src_pos) = ws.tiled.iter().position(|&w| w == id) else {
            return;
        };
        let Some(target_pos) = ws.tiled.iter().position(|&w| w == target.id) else {
            return;
        };

        // Special drop zone: dragging a stack window onto the top/bottom (or left/right when rotated)
        // edge of the sole Master splits Master horizontally into 2 tiles.
        if tiled_len >= 3 && eff_master == 1 && target_pos == 0 && src_pos >= 1 {
            let (rel, span) = match orientation {
                Orientation::MasterLeft | Orientation::MasterRight => {
                    (cy - target.rect.y, target.rect.height)
                }
                Orientation::MasterTop | Orientation::MasterBottom => {
                    (cx - target.rect.x, target.rect.width)
                }
            };
            let zone = (span * 3) / 10;
            if span > 0 && rel >= span - zone {
                ws.tiled.remove(src_pos);
                ws.tiled.insert(1, id);
                ws.master_count = 2;
                ws.drag_split_master = true;
                ws.reset_stack_weights();
                ws.focused = Some(id);
                self.focused_window = Some(id);
                return;
            } else if span > 0 && rel < zone {
                ws.tiled.remove(src_pos);
                ws.tiled.insert(0, id);
                ws.master_count = 2;
                ws.drag_split_master = true;
                ws.reset_stack_weights();
                ws.focused = Some(id);
                self.focused_window = Some(id);
                return;
            }
        }

        ws.tiled.swap(src_pos, target_pos);
        ws.focused = Some(id);
        self.focused_window = Some(id);
    }

    fn clear_workspace_axis_min_sizes(&mut self, ws_idx: usize, horizontal: bool) {
        let ids: Vec<WindowId> = self.workspaces[ws_idx].tiled.clone();
        for win_id in ids {
            if let Some(m) = self.windows.get_mut(&win_id) {
                if horizontal {
                    m.min_size.width = 0;
                } else {
                    m.min_size.height = 0;
                }
            }
        }
    }

    /// Hot-reloads configuration while preserving all currently managed windows and workspaces.
    pub fn reload_config(
        &mut self,
        new_config: EngineConfig,
        workspace_names: &[String],
    ) -> Vec<PlatformCommand> {
        let ratio_changed = !self.config.default_master_ratio.is_finite()
            || !new_config.default_master_ratio.is_finite()
            || (self.config.default_master_ratio - new_config.default_master_ratio).abs()
                > f32::EPSILON;
        let count_changed = self.config.default_master_count != new_config.default_master_count;

        self.config = new_config;
        let clamped_ratio = sanitize_master_ratio(self.config.default_master_ratio);
        let clamped_count = self.config.default_master_count.clamp(1, 8);

        for ws in &mut self.workspaces {
            if ratio_changed {
                ws.master_ratio = clamped_ratio;
            }
            if count_changed {
                ws.master_count = clamped_count;
                ws.drag_split_master = false;
                ws.reset_stack_weights();
            }
        }

        for name in workspace_names {
            if self.find_workspace_idx(name).is_none() {
                self.workspaces
                    .push(Workspace::new(name.clone(), &self.config));
            }
        }

        let mut cmds = Vec::new();
        if !self.paused {
            let mon_ids: Vec<MonitorId> = self.monitors.iter().map(|m| m.id).collect();
            for mon_id in mon_ids {
                self.push_layout_for_monitor(mon_id, &mut cmds);
            }
        }
        cmds
    }

    /// Emits `ShowWindow` for every hidden window so shutdown / panic never leaves lost windows.
    pub fn restore_all_commands(&mut self) -> Vec<PlatformCommand> {
        let hidden = self.hidden_windows();
        let mut cmds = Vec::with_capacity(hidden.len());
        for id in hidden {
            if let Some(w) = self.windows.get_mut(&id) {
                w.hidden = false;
            }
            cmds.push(PlatformCommand::ShowWindow(id));
        }
        cmds
    }

    /// Executes a high-level user command and returns resulting platform commands.
    pub fn execute(&mut self, command: Command) -> Vec<PlatformCommand> {
        if matches!(command, Command::TogglePause) {
            self.paused = !self.paused;
            let mut cmds = Vec::new();
            if !self.paused {
                let visible_ws: Vec<bool> = self
                    .workspaces
                    .iter()
                    .map(|w| {
                        w.monitor
                            .is_some_and(|mid| self.monitors.iter().any(|m| m.id == mid))
                    })
                    .collect();
                let hide_method = self.config.hide_method;
                for (&id, managed) in &mut self.windows {
                    let should_show = visible_ws
                        .get(managed.workspace_idx)
                        .copied()
                        .unwrap_or(false);
                    if should_show && managed.hidden {
                        managed.hidden = false;
                        cmds.push(PlatformCommand::ShowWindow(id));
                    } else if !should_show && !managed.hidden {
                        managed.hidden = true;
                        cmds.push(PlatformCommand::HideWindow {
                            id,
                            method: hide_method,
                        });
                    }
                }
                let mon_ids: Vec<MonitorId> = self.monitors.iter().map(|m| m.id).collect();
                for mon_id in mon_ids {
                    self.push_layout_for_monitor(mon_id, &mut cmds);
                }
            }
            return cmds;
        }

        if self.paused {
            return Vec::new();
        }

        match command {
            Command::Focus(dir) => self.focus_direction(dir),
            Command::Move(dir) => self.move_direction(dir),
            Command::SwapWithMaster => self.swap_with_master(),
            Command::RotateLayout => self.rotate_layout(),
            Command::ToggleMonocle => self.toggle_monocle(),
            Command::ResizeMaster(delta) => self.resize_master(delta),
            Command::ChangeMasterCount(delta) => self.change_master_count(delta),
            Command::ToggleFloating => self.toggle_floating(),
            Command::FocusWorkspace(name) => self.focus_workspace(&name),
            Command::MoveToWorkspace { workspace, follow } => {
                self.move_to_workspace(&workspace, follow)
            }
            Command::FocusMonitor(dir) => self.focus_monitor(dir),
            Command::MoveToMonitor(dir) => self.move_to_monitor(dir),
            Command::CloseWindow => self
                .focused_window
                .map(|id| vec![PlatformCommand::CloseWindow(id)])
                .unwrap_or_default(),
            Command::TogglePause | Command::ReloadConfig | Command::Quit => Vec::new(),
        }
    }

    fn focus_direction(&mut self, dir: Direction) -> Vec<PlatformCommand> {
        let Some((mon_id, ws_idx)) = self.active_monitor_and_workspace() else {
            return Vec::new();
        };
        let ws = &self.workspaces[ws_idx];
        if ws.tiled.is_empty() {
            return Vec::new();
        }

        let current = self
            .focused_window
            .filter(|id| ws.tiled.contains(id))
            .or_else(|| ws.focused.filter(|id| ws.tiled.contains(id)))
            .or_else(|| ws.tiled.first().copied());

        let Some(from_id) = current else {
            return Vec::new();
        };

        let target = if ws.mode == LayoutMode::Monocle {
            let pos = ws.tiled.iter().position(|&id| id == from_id).unwrap_or(0);
            let len = ws.tiled.len();
            if len <= 1 {
                return Vec::new();
            }
            let next_pos = match dir {
                Direction::Right | Direction::Down => (pos + 1) % len,
                Direction::Left | Direction::Up => (pos + len - 1) % len,
            };
            Some(ws.tiled[next_pos])
        } else {
            let placements = self.compute_monitor_placements(mon_id, ws_idx);
            find_neighbor(&placements, from_id, dir)
        };

        let Some(target_id) = target else {
            return Vec::new();
        };

        self.workspaces[ws_idx].focused = Some(target_id);
        self.focused_window = Some(target_id);

        let mut cmds = Vec::new();
        if self.workspaces[ws_idx].mode == LayoutMode::Monocle {
            cmds.push(PlatformCommand::RaiseWindow(target_id));
        }
        cmds.push(PlatformCommand::FocusWindow(target_id));
        cmds
    }

    fn move_direction(&mut self, dir: Direction) -> Vec<PlatformCommand> {
        let Some((mon_id, ws_idx)) = self.active_monitor_and_workspace() else {
            return Vec::new();
        };

        let Some(from_id) = self.focused_tiled_window(ws_idx) else {
            return Vec::new();
        };

        let target_id = if self.workspaces[ws_idx].mode == LayoutMode::Monocle {
            let tiled = &self.workspaces[ws_idx].tiled;
            let len = tiled.len();
            if len <= 1 {
                return Vec::new();
            }
            let pos = tiled.iter().position(|&id| id == from_id).unwrap_or(0);
            let next_pos = match dir {
                Direction::Right | Direction::Down => (pos + 1) % len,
                Direction::Left | Direction::Up => (pos + len - 1) % len,
            };
            Some(tiled[next_pos])
        } else {
            let placements = self.compute_monitor_placements(mon_id, ws_idx);
            find_neighbor(&placements, from_id, dir)
        };

        let Some(target_id) = target_id else {
            return Vec::new();
        };

        let tiled = &mut self.workspaces[ws_idx].tiled;
        let Some(a) = tiled.iter().position(|&id| id == from_id) else {
            return Vec::new();
        };
        let Some(b) = tiled.iter().position(|&id| id == target_id) else {
            return Vec::new();
        };
        tiled.swap(a, b);

        self.workspaces[ws_idx].focused = Some(from_id);
        self.focused_window = Some(from_id);

        let mut cmds = Vec::new();
        self.push_layout_for_monitor(mon_id, &mut cmds);
        cmds.push(PlatformCommand::FocusWindow(from_id));
        cmds
    }

    fn swap_with_master(&mut self) -> Vec<PlatformCommand> {
        let Some((mon_id, ws_idx)) = self.active_monitor_and_workspace() else {
            return Vec::new();
        };
        let Some(from_id) = self.focused_tiled_window(ws_idx) else {
            return Vec::new();
        };

        let tiled = &mut self.workspaces[ws_idx].tiled;
        if tiled.len() < 2 {
            return Vec::new();
        }
        let Some(pos) = tiled.iter().position(|&id| id == from_id) else {
            return Vec::new();
        };

        if pos == 0 {
            tiled.swap(0, 1);
        } else {
            tiled.swap(0, pos);
        }

        self.workspaces[ws_idx].focused = Some(from_id);
        self.focused_window = Some(from_id);

        let mut cmds = Vec::new();
        self.push_layout_for_monitor(mon_id, &mut cmds);
        cmds.push(PlatformCommand::FocusWindow(from_id));
        cmds
    }

    fn rotate_layout(&mut self) -> Vec<PlatformCommand> {
        let Some((mon_id, ws_idx)) = self.active_monitor_and_workspace() else {
            return Vec::new();
        };
        self.workspaces[ws_idx].orientation = self.workspaces[ws_idx].orientation.rotate_cw();
        let mut cmds = Vec::new();
        self.push_layout_for_monitor(mon_id, &mut cmds);
        cmds
    }

    fn toggle_monocle(&mut self) -> Vec<PlatformCommand> {
        let Some((mon_id, ws_idx)) = self.active_monitor_and_workspace() else {
            return Vec::new();
        };
        let ws = &mut self.workspaces[ws_idx];
        ws.mode = match ws.mode {
            LayoutMode::MasterStack => LayoutMode::Monocle,
            LayoutMode::Monocle => LayoutMode::MasterStack,
        };
        let focus = ws.focused.or_else(|| ws.tiled.first().copied());
        let is_monocle = ws.mode == LayoutMode::Monocle;

        let mut cmds = Vec::new();
        self.push_layout_for_monitor(mon_id, &mut cmds);
        if let Some(fid) = focus {
            if is_monocle {
                cmds.push(PlatformCommand::RaiseWindow(fid));
            }
            cmds.push(PlatformCommand::FocusWindow(fid));
        }
        cmds
    }

    fn resize_master(&mut self, delta: f32) -> Vec<PlatformCommand> {
        if !delta.is_finite() {
            return Vec::new();
        }
        let Some((mon_id, ws_idx)) = self.active_monitor_and_workspace() else {
            return Vec::new();
        };
        let ws = &mut self.workspaces[ws_idx];
        ws.master_ratio = (ws.master_ratio + delta).clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO);
        let mut cmds = Vec::new();
        self.push_layout_for_monitor(mon_id, &mut cmds);
        cmds
    }

    fn change_master_count(&mut self, delta: i32) -> Vec<PlatformCommand> {
        let Some((mon_id, ws_idx)) = self.active_monitor_and_workspace() else {
            return Vec::new();
        };
        let ws = &mut self.workspaces[ws_idx];
        let next = if delta >= 0 {
            ws.master_count.saturating_add(delta as usize)
        } else {
            ws.master_count
                .saturating_sub(delta.unsigned_abs() as usize)
        };
        ws.master_count = next.clamp(1, 8);
        ws.drag_split_master = false;
        ws.reset_stack_weights();
        let mut cmds = Vec::new();
        self.push_layout_for_monitor(mon_id, &mut cmds);
        cmds
    }

    fn toggle_floating(&mut self) -> Vec<PlatformCommand> {
        let Some(win_id) = self.focused_window else {
            return Vec::new();
        };
        let Some(managed) = self.windows.get_mut(&win_id) else {
            return Vec::new();
        };

        let ws_idx = managed.workspace_idx;
        let ws = &mut self.workspaces[ws_idx];
        if managed.floating {
            ws.floating.retain(|&id| id != win_id);
            ws.tiled.push(win_id);
            ws.reset_stack_weights();
            managed.floating = false;
            managed.auto_floated = false;
        } else {
            ws.tiled.retain(|&id| id != win_id);
            ws.reset_stack_weights();
            ws.floating.push(win_id);
            managed.floating = true;
            managed.auto_floated = false;
        }

        let mut cmds = Vec::new();
        if let Some(mon_id) = self.monitor_showing_workspace(ws_idx) {
            self.push_layout_for_monitor(mon_id, &mut cmds);
        }
        cmds.push(PlatformCommand::RaiseWindow(win_id));
        cmds.push(PlatformCommand::FocusWindow(win_id));
        cmds
    }

    fn focus_workspace(&mut self, name: &str) -> Vec<PlatformCommand> {
        let Some(target_idx) = self.find_workspace_idx(name) else {
            return Vec::new();
        };
        let Some(current_mon) = self.active_monitor else {
            return Vec::new();
        };

        // If target workspace is already visible on a monitor (current or another), focus it cleanly.
        if let Some(mon_showing) = self.monitor_showing_workspace(target_idx) {
            self.active_monitor = Some(mon_showing);
            let focus = self.workspaces[target_idx]
                .focused
                .or_else(|| self.workspaces[target_idx].tiled.first().copied())
                .or_else(|| self.workspaces[target_idx].floating.first().copied());
            self.focused_window = focus;
            return focus
                .map(|id| vec![PlatformCommand::FocusWindow(id)])
                .unwrap_or_default();
        }

        let Some(old_idx) = self
            .active_workspace_by_monitor
            .insert(current_mon, target_idx)
        else {
            return Vec::new();
        };
        self.workspaces[target_idx].monitor = Some(current_mon);

        let mut cmds = Vec::new();

        // Hide windows belonging to the old workspace.
        let old_windows: Vec<WindowId> = self.workspaces[old_idx].all_windows().collect();
        for id in old_windows {
            if let Some(m) = self.windows.get_mut(&id) {
                if !m.hidden {
                    m.hidden = true;
                    cmds.push(PlatformCommand::HideWindow {
                        id,
                        method: self.config.hide_method,
                    });
                }
            }
        }

        // Show windows belonging to the newly active workspace.
        let new_windows: Vec<WindowId> = self.workspaces[target_idx].all_windows().collect();
        for id in new_windows {
            if let Some(m) = self.windows.get_mut(&id) {
                if m.hidden {
                    m.hidden = false;
                    cmds.push(PlatformCommand::ShowWindow(id));
                }
            }
        }

        self.push_layout_for_monitor(current_mon, &mut cmds);

        let focus = self.workspaces[target_idx]
            .focused
            .or_else(|| self.workspaces[target_idx].tiled.first().copied())
            .or_else(|| self.workspaces[target_idx].floating.first().copied());
        self.focused_window = focus;
        if let Some(fid) = focus {
            if self.workspaces[target_idx].mode == LayoutMode::Monocle {
                cmds.push(PlatformCommand::RaiseWindow(fid));
            }
            cmds.push(PlatformCommand::FocusWindow(fid));
        }

        cmds
    }

    fn move_to_workspace(&mut self, name: &str, follow: bool) -> Vec<PlatformCommand> {
        let Some(win_id) = self.focused_window else {
            return Vec::new();
        };
        let Some(target_idx) = self.find_workspace_idx(name) else {
            return Vec::new();
        };
        let Some(src_idx) = self.windows.get(&win_id).map(|w| w.workspace_idx) else {
            return Vec::new();
        };
        if src_idx == target_idx {
            return Vec::new();
        }

        let is_floating = self.windows.get(&win_id).is_some_and(|w| w.floating);
        self.workspaces[src_idx].remove_window(win_id, &self.config);

        if is_floating {
            self.workspaces[target_idx].floating.push(win_id);
        } else {
            self.workspaces[target_idx].tiled.push(win_id);
            self.workspaces[target_idx].reset_stack_weights();
        }
        self.workspaces[target_idx].focused = Some(win_id);

        if let Some(m) = self.windows.get_mut(&win_id) {
            m.workspace_idx = target_idx;
        }

        let mut cmds = Vec::new();
        let src_mon = self.monitor_showing_workspace(src_idx);
        let target_mon = self.monitor_showing_workspace(target_idx);

        if follow {
            if let Some(tmon) = target_mon {
                // Target workspace is already visible on another monitor.
                if let Some(m) = self.windows.get_mut(&win_id) {
                    if m.hidden {
                        m.hidden = false;
                        cmds.push(PlatformCommand::ShowWindow(win_id));
                    }
                }
                if let Some(smon) = src_mon {
                    self.push_layout_for_monitor(smon, &mut cmds);
                }
                self.active_monitor = Some(tmon);
                self.push_layout_for_monitor(tmon, &mut cmds);
                self.focused_window = Some(win_id);
                if self.workspaces[target_idx].mode == LayoutMode::Monocle {
                    cmds.push(PlatformCommand::RaiseWindow(win_id));
                }
                cmds.push(PlatformCommand::FocusWindow(win_id));
            } else {
                // Switch the monitor that owns the source workspace to the target workspace.
                if let Some(smon) = src_mon {
                    self.active_monitor = Some(smon);
                }
                let switch_cmds = self.focus_workspace(name);
                cmds.extend(switch_cmds);
                if let Some(m) = self.windows.get_mut(&win_id) {
                    if m.hidden {
                        m.hidden = false;
                        cmds.push(PlatformCommand::ShowWindow(win_id));
                    }
                }
                self.focused_window = Some(win_id);
                if !cmds.contains(&PlatformCommand::FocusWindow(win_id)) {
                    cmds.push(PlatformCommand::FocusWindow(win_id));
                }
            }
        } else {
            // Do NOT follow: stay on current workspace.
            if let Some(tmon) = target_mon {
                // Target workspace is visible on another monitor -> show & relayout there.
                if let Some(m) = self.windows.get_mut(&win_id) {
                    if m.hidden {
                        m.hidden = false;
                        cmds.push(PlatformCommand::ShowWindow(win_id));
                    }
                }
                self.push_layout_for_monitor(tmon, &mut cmds);
            } else if let Some(m) = self.windows.get_mut(&win_id) {
                // Target workspace is hidden -> hide the moved window cleanly.
                m.hidden = true;
                cmds.push(PlatformCommand::HideWindow {
                    id: win_id,
                    method: self.config.hide_method,
                });
            }

            if let Some(smon) = src_mon {
                self.push_layout_for_monitor(smon, &mut cmds);
            }
            let next_focus = self.workspaces[src_idx].focused;
            self.focused_window = next_focus;
            if let Some(fid) = next_focus {
                if self.workspaces[src_idx].mode == LayoutMode::Monocle {
                    cmds.push(PlatformCommand::RaiseWindow(fid));
                }
                cmds.push(PlatformCommand::FocusWindow(fid));
            }
        }

        cmds
    }

    fn focus_monitor(&mut self, dir: Direction) -> Vec<PlatformCommand> {
        let Some(target_mon) = self.find_neighbor_monitor(dir) else {
            return Vec::new();
        };
        self.active_monitor = Some(target_mon);
        let focus = self
            .active_workspace_by_monitor
            .get(&target_mon)
            .and_then(|&ws_idx| {
                self.workspaces[ws_idx]
                    .focused
                    .or_else(|| self.workspaces[ws_idx].tiled.first().copied())
                    .or_else(|| self.workspaces[ws_idx].floating.first().copied())
            });
        self.focused_window = focus;
        focus
            .map(|id| vec![PlatformCommand::FocusWindow(id)])
            .unwrap_or_default()
    }

    fn move_to_monitor(&mut self, dir: Direction) -> Vec<PlatformCommand> {
        let Some(target_mon) = self.find_neighbor_monitor(dir) else {
            return Vec::new();
        };
        let Some(&target_ws_idx) = self.active_workspace_by_monitor.get(&target_mon) else {
            return Vec::new();
        };
        let target_ws_name = self.workspaces[target_ws_idx].name.clone();
        self.move_to_workspace(&target_ws_name, true)
    }

    fn find_neighbor_monitor(&self, dir: Direction) -> Option<MonitorId> {
        let current_id = self.active_monitor?;
        let src = self.monitor_rect(current_id)?;
        find_neighbor_rect(
            self.monitors.iter().map(|m| (m.id, m.work_area)),
            current_id,
            src,
            dir,
        )
    }

    fn active_workspace_idx(&self) -> Option<usize> {
        let mon = self.active_monitor?;
        self.active_workspace_by_monitor.get(&mon).copied()
    }

    fn active_monitor_and_workspace(&self) -> Option<(MonitorId, usize)> {
        let mon = self.active_monitor?;
        let ws_idx = *self.active_workspace_by_monitor.get(&mon)?;
        Some((mon, ws_idx))
    }

    fn focused_tiled_window(&self, ws_idx: usize) -> Option<WindowId> {
        let ws = self.workspaces.get(ws_idx)?;
        self.focused_window
            .filter(|id| ws.tiled.contains(id))
            .or_else(|| ws.focused.filter(|id| ws.tiled.contains(id)))
            .or_else(|| ws.tiled.first().copied())
    }

    fn find_workspace_idx(&self, name: &str) -> Option<usize> {
        self.workspaces.iter().position(|w| w.name == name)
    }

    fn monitor_showing_workspace(&self, ws_idx: usize) -> Option<MonitorId> {
        self.active_workspace_by_monitor
            .iter()
            .find_map(|(&mon_id, &active_idx)| (active_idx == ws_idx).then_some(mon_id))
    }

    fn is_workspace_visible(&self, ws_idx: usize) -> bool {
        self.monitor_showing_workspace(ws_idx).is_some()
    }

    fn monitor_rect(&self, mon_id: MonitorId) -> Option<Rect> {
        self.monitors
            .iter()
            .find(|m| m.id == mon_id)
            .map(|m| m.work_area)
    }

    fn compute_monitor_placements(&self, mon_id: MonitorId, ws_idx: usize) -> Vec<WindowPlacement> {
        let Some(work_area) = self.monitor_rect(mon_id) else {
            return Vec::new();
        };
        let ws = &self.workspaces[ws_idx];
        let min_sizes: Vec<MinSize> = ws
            .tiled
            .iter()
            .map(|id| {
                self.windows
                    .get(id)
                    .map_or(MinSize::default(), |m| m.min_size)
            })
            .collect();
        compute_layout_with_splits(
            work_area,
            &ws.tiled,
            ws.layout_params(&self.config),
            &ws.stack_splits,
            &ws.master_splits,
            &min_sizes,
        )
    }

    fn push_layout_for_monitor(&self, mon_id: MonitorId, cmds: &mut Vec<PlatformCommand>) {
        let Some(&ws_idx) = self.active_workspace_by_monitor.get(&mon_id) else {
            return;
        };
        let placements = self.compute_monitor_placements(mon_id, ws_idx);
        if !placements.is_empty() {
            cmds.push(PlatformCommand::ApplyLayout(placements));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_balanced_master_nodes(
    indices: &[usize],
    placements: &[WindowPlacement],
    inner: i32,
    split_tb: bool,
    node_idx: usize,
    splits: &[f32],
    target_win_idx: usize,
    old_rect: Rect,
    out: &mut Vec<(usize, bool, i32, f32, bool)>,
) {
    if indices.len() <= 1 {
        return;
    }
    let mid = indices.len() / 2;
    let left = &indices[..mid];
    let right = &indices[mid..];
    let rects: Vec<Rect> = indices
        .iter()
        .filter_map(|&i| placements.get(i).map(|p| p.rect))
        .collect();
    let right_rects: Vec<Rect> = right
        .iter()
        .filter_map(|&i| placements.get(i).map(|p| p.rect))
        .collect();
    let left_rects: Vec<Rect> = left
        .iter()
        .filter_map(|&i| placements.get(i).map(|p| p.rect))
        .collect();
    if rects.len() == indices.len() && !left_rects.is_empty() && !right_rects.is_empty() {
        let avail = rect_group_span(&rects, split_tb, inner);
        let cur_r = splits
            .get(node_idx)
            .copied()
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(mid as f32 / indices.len() as f32);
        if left.contains(&target_win_idx) {
            let max_end = if split_tb {
                left_rects.iter().map(|r| r.bottom()).max().unwrap_or(0)
            } else {
                left_rects.iter().map(|r| r.right()).max().unwrap_or(0)
            };
            let my_end = if split_tb {
                old_rect.bottom()
            } else {
                old_rect.right()
            };
            if (my_end - max_end).abs() <= 2 {
                out.push((node_idx, split_tb, avail, cur_r, true));
            }
            collect_balanced_master_nodes(
                left,
                placements,
                inner,
                !split_tb,
                node_idx.saturating_mul(2).saturating_add(1),
                splits,
                target_win_idx,
                old_rect,
                out,
            );
        } else if right.contains(&target_win_idx) {
            let min_start = if split_tb {
                right_rects.iter().map(|r| r.y).min().unwrap_or(0)
            } else {
                right_rects.iter().map(|r| r.x).min().unwrap_or(0)
            };
            let my_start = if split_tb { old_rect.y } else { old_rect.x };
            if (my_start - min_start).abs() <= 2 {
                out.push((node_idx, split_tb, avail, cur_r, false));
            }
            collect_balanced_master_nodes(
                right,
                placements,
                inner,
                !split_tb,
                node_idx.saturating_mul(2).saturating_add(2),
                splits,
                target_win_idx,
                old_rect,
                out,
            );
        }
    }
}

fn window_touches_divider(
    orientation: Orientation,
    placements: &[WindowPlacement],
    master_indices: &[usize],
    stack_indices: &[usize],
    old_rect: Rect,
    is_master: bool,
) -> bool {
    let is_horizontal = matches!(
        orientation,
        Orientation::MasterLeft | Orientation::MasterRight
    );
    let group = if is_master {
        master_indices
    } else {
        stack_indices
    };
    let (mut min_edge, mut max_edge) = (i32::MAX, i32::MIN);
    for &idx in group {
        if let Some(r) = placements.get(idx).map(|p| p.rect) {
            let (s, e) = if is_horizontal {
                (r.x, r.right())
            } else {
                (r.y, r.bottom())
            };
            min_edge = min_edge.min(s);
            max_edge = max_edge.max(e);
        }
    }
    match orientation {
        Orientation::MasterLeft => {
            if is_master {
                (old_rect.right() - max_edge).abs() <= 2
            } else {
                (old_rect.x - min_edge).abs() <= 2
            }
        }
        Orientation::MasterRight => {
            if is_master {
                (old_rect.x - min_edge).abs() <= 2
            } else {
                (old_rect.right() - max_edge).abs() <= 2
            }
        }
        Orientation::MasterTop => {
            if is_master {
                (old_rect.bottom() - max_edge).abs() <= 2
            } else {
                (old_rect.y - min_edge).abs() <= 2
            }
        }
        Orientation::MasterBottom => {
            if is_master {
                (old_rect.y - min_edge).abs() <= 2
            } else {
                (old_rect.bottom() - max_edge).abs() <= 2
            }
        }
    }
}

const fn is_shared_edge_moved(
    orientation: Orientation,
    old_rect: Rect,
    actual: Rect,
    is_master: bool,
) -> bool {
    let dw = (actual.width - old_rect.width).abs();
    let dh = (actual.height - old_rect.height).abs();
    match (orientation, is_master) {
        (Orientation::MasterLeft, true) | (Orientation::MasterRight, false) => {
            (actual.right() - old_rect.right()).abs() >= MOUSE_RESIZE_THRESHOLD_PX
                && (actual.x - old_rect.x).abs() < MOUSE_RESIZE_THRESHOLD_PX
                && dw > dh
        }
        (Orientation::MasterLeft, false) | (Orientation::MasterRight, true) => {
            (actual.x - old_rect.x).abs() >= MOUSE_RESIZE_THRESHOLD_PX
                && (actual.right() - old_rect.right()).abs() < MOUSE_RESIZE_THRESHOLD_PX
                && dw > dh
        }
        (Orientation::MasterTop, true) | (Orientation::MasterBottom, false) => {
            (actual.bottom() - old_rect.bottom()).abs() >= MOUSE_RESIZE_THRESHOLD_PX
                && (actual.y - old_rect.y).abs() < MOUSE_RESIZE_THRESHOLD_PX
                && dh > dw
        }
        (Orientation::MasterTop, false) | (Orientation::MasterBottom, true) => {
            (actual.y - old_rect.y).abs() >= MOUSE_RESIZE_THRESHOLD_PX
                && (actual.bottom() - old_rect.bottom()).abs() < MOUSE_RESIZE_THRESHOLD_PX
                && dh > dw
        }
    }
}

const fn shared_border_master_px(
    orientation: Orientation,
    usable: Rect,
    actual: Rect,
    is_master: bool,
    eff_gap: i32,
) -> i32 {
    if is_master {
        match orientation {
            Orientation::MasterLeft => actual.right().saturating_sub(usable.x),
            Orientation::MasterRight => usable.right().saturating_sub(actual.x),
            Orientation::MasterTop => actual.bottom().saturating_sub(usable.y),
            Orientation::MasterBottom => usable.bottom().saturating_sub(actual.y),
        }
    } else {
        match orientation {
            Orientation::MasterLeft => actual.x.saturating_sub(usable.x).saturating_sub(eff_gap),
            Orientation::MasterRight => usable
                .right()
                .saturating_sub(actual.right())
                .saturating_sub(eff_gap),
            Orientation::MasterTop => actual.y.saturating_sub(usable.y).saturating_sub(eff_gap),
            Orientation::MasterBottom => usable
                .bottom()
                .saturating_sub(actual.bottom())
                .saturating_sub(eff_gap),
        }
    }
}

fn rect_group_span(rects: &[Rect], along_tb: bool, inner: i32) -> i32 {
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for r in rects {
        let (s, e) = if along_tb {
            (r.y, r.bottom())
        } else {
            (r.x, r.right())
        };
        lo = lo.min(s);
        hi = hi.max(e);
    }
    (hi - lo - inner).max(2)
}

const fn rect_edge_delta(
    old_rect: Rect,
    actual: Rect,
    along_tb: bool,
    trailing: bool,
) -> (i32, i32) {
    if along_tb {
        let d = if trailing {
            actual.bottom() - old_rect.bottom()
        } else {
            old_rect.y - actual.y
        };
        (d, actual.height - old_rect.height)
    } else {
        let d = if trailing {
            actual.right() - old_rect.right()
        } else {
            old_rect.x - actual.x
        };
        (d, actual.width - old_rect.width)
    }
}

fn next_unique_workspace_name(workspaces: &[Workspace]) -> String {
    let mut n = 1usize;
    loop {
        let candidate = n.to_string();
        if !workspaces.iter().any(|w| w.name == candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::RuleMatch;

    fn mon(id: isize, x: i32, y: i32, w: i32, h: i32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId(id),
            work_area: Rect::new(x, y, w, h),
            primary,
        }
    }

    fn win(id: isize, process: &str, monitor: isize) -> WindowInfo {
        WindowInfo {
            id: WindowId(id),
            process: process.to_owned(),
            class: "AppClass".to_owned(),
            title: format!("{process} window {id}"),
            monitor: MonitorId(monitor),
            floating_hint: false,
        }
    }

    fn default_workspaces() -> Vec<String> {
        vec!["1".into(), "2".into(), "3".into(), "4".into()]
    }

    #[test]
    fn usecase_add_windows_master_stack_and_hjkl_focus_and_move() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );

        // Add 4 windows -> Master (W1) | Dwindle stack: W2 top, W3 bot-left, W4 bot-right
        for id in 1..=4 {
            let cmds = engine.add_window(&win(id, "code.exe", 1));
            assert!(cmds
                .iter()
                .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));
        }
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1), WindowId(2), WindowId(3), WindowId(4)][..])
        );
        assert_eq!(engine.focused_window(), Some(WindowId(4)));

        // Navigate dwindle stack: W4 (bot-right) -> Left -> W3 (bot-left) -> Up -> W2 (top)
        engine.execute(Command::Focus(Direction::Left));
        assert_eq!(engine.focused_window(), Some(WindowId(3)));
        engine.execute(Command::Focus(Direction::Up));
        assert_eq!(engine.focused_window(), Some(WindowId(2)));

        // W2 (top-right) moves Down -> swaps with W3 or W4 in bottom row
        let cmds = engine.execute(Command::Move(Direction::Down));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));
        assert_eq!(engine.focused_window(), Some(WindowId(2)));

        // Move Left from bottom row -> swaps with Master (W1) or neighbor W3, then Left reaches W1
        engine.execute(Command::Focus(Direction::Up));
        engine.execute(Command::Move(Direction::Left));
        assert_eq!(
            engine.workspace_tiled_windows("1").map(|w| w[0]),
            Some(WindowId(3))
        );
    }

    #[test]
    fn usecase_rotate_layout_four_steps_and_directional_swap() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        engine.add_window(&win(3, "c.exe", 1));
        assert_eq!(engine.active_orientation(), Some(Orientation::MasterLeft));

        // Alt+R -> MasterTop (horizontal split)
        let cmds = engine.execute(Command::RotateLayout);
        assert_eq!(engine.active_orientation(), Some(Orientation::MasterTop));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));

        // Focused is W3 (bottom-right). Move Up promotes W3 into MasterTop!
        engine.execute(Command::Move(Direction::Up));
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(3), WindowId(2), WindowId(1)][..])
        );

        // Rotate remaining 3 times -> back to MasterLeft
        engine.execute(Command::RotateLayout);
        assert_eq!(engine.active_orientation(), Some(Orientation::MasterRight));
        engine.execute(Command::RotateLayout);
        assert_eq!(engine.active_orientation(), Some(Orientation::MasterBottom));
        engine.execute(Command::RotateLayout);
        assert_eq!(engine.active_orientation(), Some(Orientation::MasterLeft));
    }

    #[test]
    fn usecase_monocle_toggle_and_cycle_windows() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        engine.add_window(&win(3, "c.exe", 1));

        let cmds = engine.execute(Command::ToggleMonocle);
        assert_eq!(engine.active_mode(), Some(LayoutMode::Monocle));
        assert!(cmds.contains(&PlatformCommand::RaiseWindow(WindowId(3))));

        // Cycle forward: 3 -> 1 -> 2
        let cmds = engine.execute(Command::Focus(Direction::Right));
        assert_eq!(engine.focused_window(), Some(WindowId(1)));
        assert!(cmds.contains(&PlatformCommand::RaiseWindow(WindowId(1))));

        engine.execute(Command::Focus(Direction::Down));
        assert_eq!(engine.focused_window(), Some(WindowId(2)));

        // Cycle backward: 2 -> 1
        engine.execute(Command::Focus(Direction::Left));
        assert_eq!(engine.focused_window(), Some(WindowId(1)));

        // Toggle back to MasterStack
        engine.execute(Command::ToggleMonocle);
        assert_eq!(engine.active_mode(), Some(LayoutMode::MasterStack));
    }

    #[test]
    fn usecase_swap_with_master_and_resize_master() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        engine.add_window(&win(3, "c.exe", 1));

        // Focused is W3 -> SwapWithMaster promotes W3 to index 0
        engine.execute(Command::SwapWithMaster);
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(3), WindowId(2), WindowId(1)][..])
        );

        // Calling SwapWithMaster while already master toggles with index 1
        engine.execute(Command::SwapWithMaster);
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(2), WindowId(3), WindowId(1)][..])
        );

        // Resize master increases width
        let before = engine.execute(Command::ResizeMaster(0.0));
        let after = engine.execute(Command::ResizeMaster(0.10));
        let get_master_w = |cmds: &[PlatformCommand]| {
            cmds.iter().find_map(|c| match c {
                PlatformCommand::ApplyLayout(ps) => Some(ps[0].rect.width),
                _ => None,
            })
        };
        assert!(get_master_w(&after) > get_master_w(&before));
    }

    #[test]
    fn usecase_floating_toggle_removes_and_readds_to_tiling() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));

        // Toggle W2 to floating
        engine.execute(Command::ToggleFloating);
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1)][..])
        );
        assert_eq!(
            engine.workspace_floating_windows("1"),
            Some(&[WindowId(2)][..])
        );

        // Toggle W2 back to tiled
        engine.execute(Command::ToggleFloating);
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1), WindowId(2)][..])
        );
        assert_eq!(engine.workspace_floating_windows("1"), Some(&[][..]));
    }

    #[test]
    fn usecase_workspace_switch_hides_and_shows_cleanly() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));

        // Switch to workspace 2 -> hides W1 and W2
        let cmds = engine.execute(Command::FocusWorkspace("2".into()));
        assert_eq!(engine.active_workspace_name(), Some("2"));
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(1),
            method: HideMethod::Hide,
        }));
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(2),
            method: HideMethod::Hide,
        }));
        assert_eq!(engine.hidden_windows(), vec![WindowId(1), WindowId(2)]);

        // Add W3 on workspace 2
        engine.add_window(&win(3, "c.exe", 1));
        assert_eq!(
            engine.workspace_tiled_windows("2"),
            Some(&[WindowId(3)][..])
        );

        // Switch back to workspace 1 -> hides W3, shows W1 & W2
        let cmds = engine.execute(Command::FocusWorkspace("1".into()));
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(3),
            method: HideMethod::Hide,
        }));
        assert!(cmds.contains(&PlatformCommand::ShowWindow(WindowId(1))));
        assert!(cmds.contains(&PlatformCommand::ShowWindow(WindowId(2))));
        assert_eq!(engine.hidden_windows(), vec![WindowId(3)]);
    }

    #[test]
    fn usecase_move_to_workspace_with_and_without_follow() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));

        // Move W2 to workspace 2 WITHOUT following (Ctrl+Alt+2)
        let cmds = engine.execute(Command::MoveToWorkspace {
            workspace: "2".into(),
            follow: false,
        });
        assert_eq!(engine.active_workspace_name(), Some("1"));
        assert_eq!(engine.focused_window(), Some(WindowId(1)));
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1)][..])
        );
        assert_eq!(
            engine.workspace_tiled_windows("2"),
            Some(&[WindowId(2)][..])
        );
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(2),
            method: HideMethod::Hide,
        }));
        assert_eq!(engine.hidden_windows(), vec![WindowId(2)]);

        // Now move W1 to workspace 3 WITH following (Alt+Shift+3)
        let cmds = engine.execute(Command::MoveToWorkspace {
            workspace: "3".into(),
            follow: true,
        });
        assert_eq!(engine.active_workspace_name(), Some("3"));
        assert_eq!(engine.focused_window(), Some(WindowId(1)));
        assert_eq!(
            engine.workspace_tiled_windows("3"),
            Some(&[WindowId(1)][..])
        );
        assert!(!engine.hidden_windows().contains(&WindowId(1)));
        let focus_count = cmds
            .iter()
            .filter(|c| **c == PlatformCommand::FocusWindow(WindowId(1)))
            .count();
        assert_eq!(focus_count, 1, "must not emit duplicate FocusWindow");
    }

    #[test]
    fn usecase_crash_recovery_restore_all_unhides_every_hidden_window() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        engine.execute(Command::FocusWorkspace("2".into()));
        engine.add_window(&win(3, "c.exe", 1));
        engine.execute(Command::FocusWorkspace("3".into()));

        assert_eq!(
            engine.hidden_windows(),
            vec![WindowId(1), WindowId(2), WindowId(3)]
        );

        let restore_cmds = engine.restore_all_commands();
        assert_eq!(
            restore_cmds,
            vec![
                PlatformCommand::ShowWindow(WindowId(1)),
                PlatformCommand::ShowWindow(WindowId(2)),
                PlatformCommand::ShowWindow(WindowId(3)),
            ]
        );
        assert_eq!(engine.hidden_windows(), Vec::new());
    }

    #[test]
    fn usecase_rules_ignore_float_and_assign_workspace() {
        let config = EngineConfig {
            rules: vec![
                WindowRule {
                    matcher: RuleMatch {
                        process: Some("Taskmgr.exe".into()),
                        class: None,
                        title: None,
                    },
                    action: RuleAction::Ignore,
                },
                WindowRule {
                    matcher: RuleMatch {
                        process: Some("calc.exe".into()),
                        class: None,
                        title: None,
                    },
                    action: RuleAction::Float,
                },
                WindowRule {
                    matcher: RuleMatch {
                        process: Some("discord.exe".into()),
                        class: None,
                        title: None,
                    },
                    action: RuleAction::AssignWorkspace("4".into()),
                },
            ],
            ..EngineConfig::default()
        };

        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            config,
        );

        // Ignored window produces no commands and is not tracked
        assert_eq!(engine.add_window(&win(1, "Taskmgr.exe", 1)), Vec::new());
        assert_eq!(engine.workspace_tiled_windows("1"), Some(&[][..]));

        // Floating window goes into floating list
        engine.add_window(&win(2, "calc.exe", 1));
        assert_eq!(
            engine.workspace_floating_windows("1"),
            Some(&[WindowId(2)][..])
        );

        // Workspace-assigned window goes to hidden workspace 4 and is hidden immediately
        let cmds = engine.add_window(&win(3, "discord.exe", 1));
        assert_eq!(
            engine.workspace_tiled_windows("4"),
            Some(&[WindowId(3)][..])
        );
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(3),
            method: HideMethod::Hide,
        }));
    }

    #[test]
    fn usecase_multi_monitor_navigation_and_disconnect_hides_orphaned_workspace() {
        let mut engine = TesseraEngine::new(
            vec![
                mon(1, 0, 0, 1920, 1040, true),
                mon(2, 1920, 0, 2560, 1400, false),
            ],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "left.exe", 1));
        engine.add_window(&win(2, "right.exe", 2));

        assert_eq!(engine.active_monitor(), Some(MonitorId(2)));
        engine.execute(Command::FocusMonitor(Direction::Left));
        assert_eq!(engine.active_monitor(), Some(MonitorId(1)));
        assert_eq!(engine.focused_window(), Some(WindowId(1)));

        // Move W1 to right monitor (workspace 2)
        engine.execute(Command::MoveToMonitor(Direction::Right));
        assert_eq!(engine.active_monitor(), Some(MonitorId(2)));
        assert_eq!(
            engine.workspace_tiled_windows("2"),
            Some(&[WindowId(2), WindowId(1)][..])
        );

        // Disconnect monitor 2 -> WS 2 becomes inactive, so W1 & W2 MUST be hidden cleanly!
        let cmds = engine.update_monitors(vec![mon(1, 0, 0, 1920, 1040, true)]);
        assert_eq!(engine.active_monitor(), Some(MonitorId(1)));
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(1),
            method: HideMethod::Hide,
        }));
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(2),
            method: HideMethod::Hide,
        }));
        assert_eq!(engine.hidden_windows(), vec![WindowId(1), WindowId(2)]);

        // Switching to WS 2 on monitor 1 brings W1 & W2 back cleanly!
        let cmds = engine.execute(Command::FocusWorkspace("2".into()));
        assert!(cmds.contains(&PlatformCommand::ShowWindow(WindowId(1))));
        assert!(cmds.contains(&PlatformCommand::ShowWindow(WindowId(2))));
    }

    #[test]
    fn usecase_pause_resume_and_close_window_command() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));

        // CloseWindow emits clean platform CloseWindow command
        let cmds = engine.execute(Command::CloseWindow);
        assert_eq!(cmds, vec![PlatformCommand::CloseWindow(WindowId(1))]);

        // Pause suppresses commands until resumed
        engine.execute(Command::TogglePause);
        assert!(engine.is_paused());
        assert_eq!(engine.execute(Command::RotateLayout), Vec::new());

        // Resume triggers relayout
        let cmds = engine.execute(Command::TogglePause);
        assert!(!engine.is_paused());
        assert!(cmds
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));
    }

    #[test]
    fn usecase_remove_focused_window_updates_focus_and_relayouts() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        assert_eq!(engine.focused_window(), Some(WindowId(2)));

        let cmds = engine.remove_window(WindowId(2));
        assert_eq!(engine.focused_window(), Some(WindowId(1)));
        assert!(cmds.contains(&PlatformCommand::FocusWindow(WindowId(1))));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));
    }

    #[test]
    fn usecase_external_focus_on_hidden_workspace_syncs_state() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.execute(Command::FocusWorkspace("2".into()));
        assert_eq!(engine.active_workspace_name(), Some("2"));

        // External focus event for W1 (on hidden workspace 1) cleanly switches back to workspace 1
        let cmds = engine.on_window_focused(WindowId(1));
        assert_eq!(engine.active_workspace_name(), Some("1"));
        assert!(cmds.contains(&PlatformCommand::ShowWindow(WindowId(1))));
    }

    #[test]
    fn usecase_mouse_drag_floating_stays_free_and_tiled_snaps_or_moves_monitor() {
        let mut engine = TesseraEngine::new(
            vec![
                mon(1, 0, 0, 1920, 1040, true),
                mon(2, 1920, 0, 1920, 1040, false),
            ],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "tiled.exe", 1));
        let mut floater = win(2, "dialog.exe", 1);
        floater.floating_hint = true;
        engine.add_window(&floater);

        // Dragging floating window emits zero layout changes
        assert_eq!(
            engine.on_window_move_size_end(WindowId(2), MonitorId(1), None, None),
            Vec::new()
        );

        // Dragging tiled window on same monitor snaps it back cleanly
        let snap = engine.on_window_move_size_end(WindowId(1), MonitorId(1), None, None);
        assert!(snap
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));

        // Dragging tiled window to monitor 2 moves it to monitor 2's active workspace ("2")
        let moved = engine.on_window_move_size_end(WindowId(1), MonitorId(2), None, None);
        assert!(moved
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));
        assert_eq!(engine.workspace_tiled_windows("1"), Some(&[][..]));
        assert_eq!(
            engine.workspace_tiled_windows("2"),
            Some(&[WindowId(1)][..])
        );
    }

    #[test]
    fn usecase_hot_reload_updates_gaps_and_adds_workspaces_without_losing_windows() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));

        let updated = EngineConfig {
            inner_gap: 16,
            outer_gap: 20,
            ..EngineConfig::default()
        };
        let new_ws: Vec<String> = vec!["1".into(), "2".into(), "3".into(), "4".into(), "5".into()];
        let cmds = engine.reload_config(updated, &new_ws);

        // Existing window is still present and laid out with new outer_gap = 20
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1)][..])
        );
        assert!(
            cmds.contains(&PlatformCommand::ApplyLayout(vec![WindowPlacement {
                id: WindowId(1),
                rect: Rect::new(20, 20, 1880, 1000),
            }]))
        );
        // Newly added workspace 5 is immediately usable
        engine.execute(Command::FocusWorkspace("5".into()));
        assert_eq!(engine.active_workspace_name(), Some("5"));
    }

    #[test]
    fn usecase_floating_window_preserves_floating_state_across_workspaces() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.execute(Command::ToggleFloating);
        assert_eq!(
            engine.workspace_floating_windows("1"),
            Some(&[WindowId(1)][..])
        );

        engine.execute(Command::MoveToWorkspace {
            workspace: "2".into(),
            follow: true,
        });
        assert_eq!(engine.active_workspace_name(), Some("2"));
        assert_eq!(
            engine.workspace_floating_windows("2"),
            Some(&[WindowId(1)][..])
        );
        assert_eq!(engine.workspace_tiled_windows("2"), Some(&[][..]));
    }

    #[test]
    fn usecase_minimize_hide_method_and_duplicate_add_idempotency() {
        let cfg = EngineConfig {
            hide_method: HideMethod::Minimize,
            ..EngineConfig::default()
        };
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            cfg,
        );
        let w = win(1, "a.exe", 1);
        assert_ne!(engine.add_window(&w), Vec::new());
        // Duplicate add_window must be a no-op
        assert_eq!(engine.add_window(&w), Vec::new());

        let cmds = engine.execute(Command::FocusWorkspace("2".into()));
        assert!(cmds.contains(&PlatformCommand::HideWindow {
            id: WindowId(1),
            method: HideMethod::Minimize,
        }));
    }

    #[test]
    fn usecase_change_master_count_clamps_safely() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        engine.add_window(&win(3, "c.exe", 1));

        // Increasing master count to 2 puts 2 windows on left and 1 on right
        let cmds = engine.execute(Command::ChangeMasterCount(1));
        let layout = cmds.iter().find_map(|c| match c {
            PlatformCommand::ApplyLayout(ps) => Some(ps),
            _ => None,
        });
        assert!(layout.is_some());
        if let Some(ps) = layout {
            assert_eq!(ps[0].rect.x, ps[1].rect.x);
            assert!(ps[2].rect.x > ps[0].rect.right());
        }

        // Decreasing below 1 clamps to 1 without underflow
        let _ = engine.execute(Command::ChangeMasterCount(-100));
        let cmds = engine.execute(Command::ChangeMasterCount(0));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));
    }

    #[test]
    fn usecase_monitor_disconnect_clears_hidden_focus_to_remaining_monitor() {
        let mut engine = TesseraEngine::new(
            vec![
                mon(1, 0, 0, 1920, 1040, true),
                mon(2, 1920, 0, 1920, 1040, false),
            ],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "left.exe", 1));
        engine.add_window(&win(2, "right.exe", 2));
        assert_eq!(engine.focused_window(), Some(WindowId(2)));

        // Unplugging monitor 2 hides W2 and MUST move focus back to visible W1 on monitor 1!
        let cmds = engine.update_monitors(vec![mon(1, 0, 0, 1920, 1040, true)]);
        assert_eq!(engine.focused_window(), Some(WindowId(1)));
        assert!(cmds.contains(&PlatformCommand::FocusWindow(WindowId(1))));
    }

    #[test]
    fn usecase_hot_reload_applies_changed_master_ratio_and_count() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));

        let updated = EngineConfig {
            default_master_ratio: 0.70,
            ..EngineConfig::default()
        };
        let cmds = engine.reload_config(updated, &default_workspaces());
        let master_width = cmds.iter().find_map(|c| match c {
            PlatformCommand::ApplyLayout(ps) => Some(ps[0].rect.width),
            _ => None,
        });
        // 70% of ~1896px is > 1300px (old 55% was ~1043px)
        assert!(master_width.is_some_and(|w| w > 1300));
    }

    #[test]
    fn usecase_multi_monitor_auto_created_workspace_names_never_collide() {
        // User defined a single workspace named "2" and has 2 monitors.
        let engine = TesseraEngine::new(
            vec![
                mon(1, 0, 0, 1920, 1040, true),
                mon(2, 1920, 0, 1920, 1040, false),
            ],
            &["2".into()],
            EngineConfig::default(),
        );
        assert!(engine.workspace_tiled_windows("2").is_some());
        assert!(engine.workspace_tiled_windows("1").is_some());
    }

    fn extract_placements(cmds: &[PlatformCommand]) -> Vec<crate::types::WindowPlacement> {
        cmds.iter()
            .rev()
            .find_map(|c| match c {
                PlatformCommand::ApplyLayout(ps) => Some(ps.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn usecase_mouse_resize_master_wider_and_narrower_master_left() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        let initial_cmds = engine.add_window(&win(2, "stack.exe", 1));
        let initial = extract_placements(&initial_cmds);
        let orig_master = initial[0].rect;
        let orig_stack = initial[1].rect;

        // Drag Master's right border 200px wider
        let wider = Rect::new(
            orig_master.x,
            orig_master.y,
            orig_master.width + 200,
            orig_master.height,
        );
        let cmds = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(wider), None);
        let after_wider = extract_placements(&cmds);
        assert!((after_wider[0].rect.width - (orig_master.width + 200)).abs() <= 2);
        assert!((after_wider[1].rect.width - (orig_stack.width - 200)).abs() <= 2);
        assert!(after_wider[0].rect.right() < after_wider[1].rect.x);

        // Drag Master's right border 300px narrower than the wider state
        let narrower = Rect::new(
            after_wider[0].rect.x,
            after_wider[0].rect.y,
            after_wider[0].rect.width - 300,
            after_wider[0].rect.height,
        );
        let cmds2 = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(narrower), None);
        let after_narrow = extract_placements(&cmds2);
        assert!((after_narrow[0].rect.width - (orig_master.width - 100)).abs() <= 2);
        assert!((after_narrow[1].rect.width - (orig_stack.width + 100)).abs() <= 2);
    }

    #[test]
    fn usecase_mouse_resize_stack_window_updates_master_ratio() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        let initial_cmds = engine.add_window(&win(2, "stack.exe", 1));
        let initial = extract_placements(&initial_cmds);
        let orig_master = initial[0].rect;
        let orig_stack = initial[1].rect;

        // Drag Stack's left edge 150px to the left (Stack gets 150px wider, Master gets 150px narrower)
        let wider_stack = Rect::new(
            orig_stack.x - 150,
            orig_stack.y,
            orig_stack.width + 150,
            orig_stack.height,
        );
        let cmds =
            engine.on_window_move_size_end(WindowId(2), MonitorId(1), Some(wider_stack), None);
        let after = extract_placements(&cmds);
        assert!((after[1].rect.width - (orig_stack.width + 150)).abs() <= 2);
        assert!((after[0].rect.width - (orig_master.width - 150)).abs() <= 2);
    }

    #[test]
    fn usecase_mouse_resize_works_in_rotated_master_top_orientation() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        engine.add_window(&win(2, "stack1.exe", 1));
        engine.add_window(&win(3, "stack2.exe", 1));
        let rot_cmds = engine.execute(Command::RotateLayout); // MasterTop
        let initial = extract_placements(&rot_cmds);
        let orig_master = initial[0].rect;
        let orig_s1 = initial[1].rect;
        let orig_s2 = initial[2].rect;

        // Drag Master's bottom border 120px downward
        let taller_master = Rect::new(
            orig_master.x,
            orig_master.y,
            orig_master.width,
            orig_master.height + 120,
        );
        let cmds =
            engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(taller_master), None);
        let after_m = extract_placements(&cmds);
        assert!((after_m[0].rect.height - (orig_master.height + 120)).abs() <= 2);
        assert!((after_m[1].rect.height - (orig_s1.height - 120)).abs() <= 2);

        // Drag Stack 1's right border 180px wider (horizontal split between Stack 1 & Stack 2)
        let wider_s1 = Rect::new(
            after_m[1].rect.x,
            after_m[1].rect.y,
            after_m[1].rect.width + 180,
            after_m[1].rect.height,
        );
        let cmds2 = engine.on_window_move_size_end(WindowId(2), MonitorId(1), Some(wider_s1), None);
        let after_s = extract_placements(&cmds2);
        assert!((after_s[1].rect.width - (orig_s1.width + 180)).abs() <= 2);
        assert!((after_s[2].rect.width - (orig_s2.width - 180)).abs() <= 2);
    }

    #[test]
    fn usecase_mouse_resize_between_two_stack_windows_adjusts_split_cleanly() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        engine.add_window(&win(2, "stack1.exe", 1));
        let initial_cmds = engine.add_window(&win(3, "stack2.exe", 1));
        let initial = extract_placements(&initial_cmds);
        let orig_s1 = initial[1].rect;
        let orig_s2 = initial[2].rect;

        // Drag Stack 1's bottom border 140px down -> Stack 1 grows, Stack 2 shrinks
        let taller_s1 = Rect::new(orig_s1.x, orig_s1.y, orig_s1.width, orig_s1.height + 140);
        let cmds = engine.on_window_move_size_end(WindowId(2), MonitorId(1), Some(taller_s1), None);
        let after_1 = extract_placements(&cmds);
        assert!((after_1[1].rect.height - (orig_s1.height + 140)).abs() <= 2);
        assert!((after_1[2].rect.height - (orig_s2.height - 140)).abs() <= 2);
        assert!(after_1[1].rect.bottom() < after_1[2].rect.y);

        // Now drag Stack 2's top border 200px up -> Stack 2 grows back above equal split
        let taller_s2 = Rect::new(
            after_1[2].rect.x,
            after_1[2].rect.y - 200,
            after_1[2].rect.width,
            after_1[2].rect.height + 200,
        );
        let cmds2 =
            engine.on_window_move_size_end(WindowId(3), MonitorId(1), Some(taller_s2), None);
        let after_2 = extract_placements(&cmds2);
        assert!(after_2[2].rect.height > after_2[1].rect.height);
        assert!((after_2[2].rect.height - (orig_s2.height + 60)).abs() <= 3);
    }

    #[test]
    fn usecase_mouse_resize_clamps_extreme_drag_and_never_overlaps() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        engine.add_window(&win(2, "stack1.exe", 1));
        let initial_cmds = engine.add_window(&win(3, "stack2.exe", 1));
        let initial = extract_placements(&initial_cmds);

        // Drag Master absurdly wide (beyond screen width)
        let extreme = Rect::new(0, 0, 5000, initial[0].rect.height);
        let cmds = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(extreme), None);
        let after = extract_placements(&cmds);
        // Master clamped to MAX_MASTER_RATIO (85%), Stack still keeps >= 14% width and no overlap
        assert!(after[0].rect.width < 1700);
        assert!(after[1].rect.width > 250);
        assert!(after[0].rect.right() < after[1].rect.x);
    }

    #[test]
    fn usecase_mouse_titlebar_drag_without_resize_keeps_ratio_unchanged() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        let initial_cmds = engine.add_window(&win(2, "stack.exe", 1));
        let initial = extract_placements(&initial_cmds);
        let orig_master = initial[0].rect;

        // User drags Master by its titlebar (+120px x, +60px y) with IDENTICAL width & height
        let moved_only = Rect::new(
            orig_master.x + 120,
            orig_master.y + 60,
            orig_master.width,
            orig_master.height,
        );
        let cmds =
            engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(moved_only), None);
        let after = extract_placements(&cmds);
        assert_eq!(after[0].rect, orig_master);
    }

    #[test]
    fn usecase_min_size_redistribution_prevents_office_overlap_and_preserves_bottom_gap() {
        // Simulates a compact VM monitor (1440x996 work area -> 980px usable height with 8px outer_gap)
        // with Explorer (Master) + Edge (S1 top) + PowerPoint (S2 bot-left) + Word (S3 bot-right).
        let work_area = Rect::new(0, 0, 1440, 996);
        let mut engine = TesseraEngine::new(
            vec![mon(
                1,
                work_area.x,
                work_area.y,
                work_area.width,
                work_area.height,
                true,
            )],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "explorer.exe", 1));
        engine.add_window(&win(2, "msedge.exe", 1));
        engine.add_window(&win(3, "POWERPNT.EXE", 1));
        engine.add_window(&win(4, "WINWORD.EXE", 1));
        assert!(engine.contains_window(WindowId(4)));
        assert!(!engine.contains_window(WindowId(99)));

        // Windows reports PowerPoint & Word cannot shrink below 560px height (more than 50% of stack)
        let cmds = engine.report_window_min_sizes(&[
            (
                WindowId(3),
                MinSize {
                    width: 0,
                    height: 560,
                },
            ),
            (
                WindowId(4),
                MinSize {
                    width: 0,
                    height: 560,
                },
            ),
        ]);
        let ps = extract_placements(&cmds);
        assert_eq!(ps.len(), 4);
        let edge = ps[1].rect;
        let ppt = ps[2].rect;
        let word = ps[3].rect;

        // PowerPoint & Word sit side-by-side and each receive their full 560px height demand
        assert_eq!(ppt.height, 560);
        assert_eq!(word.height, 560);
        // Edge safely donates spare height (980 - 8 inner_gap - 560 = 412px)
        assert_eq!(edge.height, 412);
        // Exact inner gaps (zero overlap!) and exact outer_gap at the bottom above taskbar
        assert_eq!(ppt.y - edge.bottom(), 8);
        assert_eq!(word.y - edge.bottom(), 8);
        assert_eq!(word.x - ppt.right(), 8);
        assert_eq!(ppt.bottom(), work_area.bottom() - 8);
        assert_eq!(word.bottom(), work_area.bottom() - 8);

        // Idempotency / anti-loop guarantee: reporting the same minimums again emits nothing
        let repeat = engine.report_window_min_sizes(&[(
            WindowId(3),
            MinSize {
                width: 0,
                height: 560,
            },
        )]);
        assert_eq!(repeat, Vec::new());

        // Changing monitor geometry clears cached min sizes cleanly
        let mon_cmds = engine.update_monitors(vec![mon(1, 0, 0, 1920, 1040, true)]);
        let after_mon = extract_placements(&mon_cmds);
        // Equal top/bottom stack split restored on the new monitor
        assert!((after_mon[1].rect.height - after_mon[2].rect.height).abs() <= 1);
    }

    #[test]
    fn usecase_auto_floated_splash_window_promotes_to_tiled_when_resizable() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "msedge.exe", 1));

        // Firefox briefly appears without WS_THICKFRAME (auto-floated splash frame)
        let mut ff_splash = win(2, "firefox.exe", 1);
        ff_splash.floating_hint = true;
        engine.add_window(&ff_splash);
        assert!(engine.is_auto_floated(WindowId(2)));
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1)][..])
        );

        // Shortly after, Firefox enables WS_THICKFRAME -> promoted cleanly into tiling
        let mut ff_ready = ff_splash;
        ff_ready.floating_hint = false;
        let cmds = engine.promote_if_resizable(&ff_ready);
        assert!(!engine.is_auto_floated(WindowId(2)));
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1), WindowId(2)][..])
        );
        let ps = extract_placements(&cmds);
        assert_eq!(ps.len(), 2);
        assert_eq!(engine.expected_tiled_rect(WindowId(2)), Some(ps[1].rect));
        assert_ne!(engine.reapply_layout_for_window(WindowId(2)), Vec::new());
    }

    #[test]
    fn usecase_manual_and_rule_float_are_never_auto_promoted() {
        let config = EngineConfig {
            rules: vec![WindowRule {
                matcher: RuleMatch {
                    process: Some("calc.exe".into()),
                    class: None,
                    title: None,
                },
                action: RuleAction::Float,
            }],
            ..EngineConfig::default()
        };
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            config,
        );
        let calc = win(1, "calc.exe", 1);
        engine.add_window(&calc);
        assert!(!engine.is_auto_floated(WindowId(1)));
        assert_eq!(engine.promote_if_resizable(&calc), Vec::new());

        let ff = win(2, "firefox.exe", 1);
        engine.add_window(&ff);
        engine.execute(Command::ToggleFloating);
        assert!(!engine.is_auto_floated(WindowId(2)));
        assert_eq!(engine.promote_if_resizable(&ff), Vec::new());
    }

    #[test]
    fn usecase_stale_min_size_never_blocks_manual_mouse_resize() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "msedge.exe", 1));
        engine.add_window(&win(2, "pwsh.exe", 1));

        // Simulate a bogus transient spike caching a huge min_size.width on PowerShell
        let _ = engine.report_window_min_sizes(&[(
            WindowId(2),
            MinSize {
                width: 1100,
                height: 0,
            },
        )]);

        // User drags Edge wider (1200px) -> stale PowerShell min_size MUST be cleared so Edge
        // actually gets the requested width instead of snapping back!
        let drag_edge_wider = Rect::new(8, 8, 1200, 1024);
        let cmds =
            engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(drag_edge_wider), None);
        let ps = extract_placements(&cmds);
        assert!((ps[0].rect.width - 1200).abs() <= 2);
        assert!(ps[1].rect.width < 750);
    }

    #[test]
    fn usecase_mouse_drop_stack_below_master_splits_master_horizontally_and_resets() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "code.exe", 1));
        engine.add_window(&win(2, "msedge.exe", 1));
        let init_cmds = engine.add_window(&win(3, "pwsh.exe", 1));
        let init = extract_placements(&init_cmds);
        let master = init[0].rect;
        let s2 = init[2].rect;

        // Drop W3 onto the bottom zone of Master (W1) -> Master splits horizontally: [W1 / W3] | W2
        let moved_s2 = Rect::new(master.x + 10, master.bottom() - 100, s2.width, s2.height);
        let drop_pt = (master.x + master.width / 2, master.bottom() - 40);
        let cmds = engine.on_window_move_size_end(
            WindowId(3),
            MonitorId(1),
            Some(moved_s2),
            Some(drop_pt),
        );
        let ps = extract_placements(&cmds);
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1), WindowId(3), WindowId(2)][..])
        );
        // W1 (top-left) and W3 (bottom-left) share Master column; W2 fills right column!
        assert_eq!(ps[0].rect.x, ps[1].rect.x);
        assert_eq!(ps[0].rect.width, ps[1].rect.width);
        assert!(ps[1].rect.y > ps[0].rect.y);
        assert_eq!(ps[2].rect.height, 1024);

        // Closing W3 reverts cleanly back to 1 Master | 1 Stack side-by-side
        let close_cmds = engine.remove_window(WindowId(3));
        let after_close = extract_placements(&close_cmds);
        assert_eq!(after_close.len(), 2);
        assert_eq!(after_close[0].rect.height, 1024);
        assert_eq!(after_close[1].rect.height, 1024);
        assert!(after_close[1].rect.x > after_close[0].rect.x);
    }

    #[test]
    fn usecase_mouse_drop_onto_center_of_another_window_swaps_positions() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "code.exe", 1));
        engine.add_window(&win(2, "msedge.exe", 1));
        let init_cmds = engine.add_window(&win(3, "pwsh.exe", 1));
        let init = extract_placements(&init_cmds);
        let master = init[0].rect;
        let s2 = init[2].rect;

        let moved_s2 = Rect::new(master.x + 10, master.y + 10, s2.width, s2.height);
        let center_pt = (master.x + master.width / 2, master.y + master.height / 2);
        let _ = engine.on_window_move_size_end(
            WindowId(3),
            MonitorId(1),
            Some(moved_s2),
            Some(center_pt),
        );
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(3), WindowId(2), WindowId(1)][..])
        );
    }

    #[test]
    fn usecase_dwindle_nested_vertical_resize_never_shifts_outer_split() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        engine.add_window(&win(2, "s1.exe", 1));
        engine.add_window(&win(3, "s2.exe", 1));
        let init_cmds = engine.add_window(&win(4, "s3.exe", 1));
        let init = extract_placements(&init_cmds);
        let orig_s1 = init[1].rect;
        let orig_s2 = init[2].rect;
        let orig_s3 = init[3].rect;

        // Drag S2's right edge 120px wider (nested vertical split W3 | W4 inside bottom-right)
        let wider_s2 = Rect::new(orig_s2.x, orig_s2.y, orig_s2.width + 120, orig_s2.height);
        let cmds = engine.on_window_move_size_end(WindowId(3), MonitorId(1), Some(wider_s2), None);
        let after = extract_placements(&cmds);
        assert!((after[2].rect.width - (orig_s2.width + 120)).abs() <= 2);
        assert!((after[3].rect.width - (orig_s3.width - 120)).abs() <= 2);
        // Outer split (S1 top half) MUST remain completely untouched!
        assert_eq!(after[1].rect, orig_s1);
    }

    #[test]
    fn usecase_explicit_master_count_clears_drag_split_auto_reset() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        let init_cmds = engine.add_window(&win(3, "c.exe", 1));
        let init = extract_placements(&init_cmds);
        let master = init[0].rect;
        let s2 = init[2].rect;

        // Drag W3 below Master -> sets drag_split_master = true, master_count = 2
        let moved_s2 = Rect::new(master.x + 10, master.bottom() - 100, s2.width, s2.height);
        let drop_pt = (master.x + master.width / 2, master.bottom() - 40);
        let _ = engine.on_window_move_size_end(
            WindowId(3),
            MonitorId(1),
            Some(moved_s2),
            Some(drop_pt),
        );

        // User explicitly adjusts master_count (via ChangeMasterCount(0)) -> clears drag_split_master
        let _ = engine.execute(Command::ChangeMasterCount(0));

        // Closing W3 now preserves the user's explicit master_count == 2 (stacked left/right)
        let close_cmds = engine.remove_window(WindowId(3));
        let after = extract_placements(&close_cmds);
        assert_eq!(after.len(), 2);
        assert_eq!(after[0].rect.x, after[1].rect.x);
        assert!(after[1].rect.y > after[0].rect.y);
    }

    #[test]
    fn usecase_symmetric_six_window_grid_resizes_independently() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        let mut init_cmds = Vec::new();
        for id in 1..=6 {
            init_cmds = engine.add_window(&win(id, "term.exe", 1));
        }
        let init = extract_placements(&init_cmds);
        // W1 = master, W2 = stack[0] top, W3 = stack[1] bot-left-top, W4 = stack[2] bot-right-top,
        // W5 = stack[3] bot-right-bot, W6 = stack[4] bot-left-bot.
        let orig_w3 = init[2].rect;
        let orig_w4 = init[3].rect;
        let orig_w5 = init[4].rect;
        let orig_w6 = init[5].rect;

        // Drag W3's bottom border 80px downward -> W6 shrinks, right column (W4/W5) stays unchanged!
        let taller_w3 = Rect::new(orig_w3.x, orig_w3.y, orig_w3.width, orig_w3.height + 80);
        let cmds = engine.on_window_move_size_end(WindowId(3), MonitorId(1), Some(taller_w3), None);
        let after = extract_placements(&cmds);
        assert!((after[2].rect.height - (orig_w3.height + 80)).abs() <= 2);
        assert!((after[5].rect.height - (orig_w6.height - 80)).abs() <= 2);
        assert_eq!(after[3].rect, orig_w4);
        assert_eq!(after[4].rect, orig_w5);
    }

    #[test]
    fn usecase_closing_all_tiled_windows_resets_resize_to_defaults() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "a.exe", 1));
        engine.add_window(&win(2, "b.exe", 1));
        let default_cmds = engine.add_window(&win(3, "c.exe", 1));
        let default_layout = extract_placements(&default_cmds);

        // Heavily resize master & stack
        engine.execute(Command::ResizeMaster(0.25));
        let m = default_layout[0].rect;
        let _ = engine.on_window_move_size_end(
            WindowId(1),
            MonitorId(1),
            Some(Rect::new(m.x, m.y, m.width + 250, m.height)),
            None,
        );

        // Close all tiled windows
        engine.remove_window(WindowId(1));
        engine.remove_window(WindowId(2));
        engine.remove_window(WindowId(3));

        // Opening fresh windows MUST restore exact default ratios
        engine.add_window(&win(10, "x.exe", 1));
        engine.add_window(&win(11, "y.exe", 1));
        let fresh_cmds = engine.add_window(&win(12, "z.exe", 1));
        let fresh_layout = extract_placements(&fresh_cmds);
        assert_eq!(fresh_layout[0].rect, default_layout[0].rect);
        assert_eq!(fresh_layout[1].rect, default_layout[1].rect);
        assert_eq!(fresh_layout[2].rect, default_layout[2].rect);
    }

    #[test]
    fn usecase_mouse_resize_nested_stack_left_edge_uses_shared_border() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        engine.add_window(&win(1, "master.exe", 1));
        engine.add_window(&win(2, "top.exe", 1));
        engine.add_window(&win(3, "bot_left.exe", 1));
        let init_cmds = engine.add_window(&win(4, "bot_right.exe", 1));
        let init = extract_placements(&init_cmds);
        let orig_master = init[0].rect;
        let orig_w3 = init[2].rect;

        // Drag W3's left border (shared Master<->Stack edge) 100px left -> Master shrinks by 100px,
        // NOT crushed to 85% from using W3's half-stack width!
        let dragged_w3 = Rect::new(
            orig_w3.x - 100,
            orig_w3.y,
            orig_w3.width + 100,
            orig_w3.height,
        );
        let cmds =
            engine.on_window_move_size_end(WindowId(3), MonitorId(1), Some(dragged_w3), None);
        let after = extract_placements(&cmds);
        assert!((after[0].rect.width - (orig_master.width - 100)).abs() <= 2);
        assert!(after[1].rect.x < orig_w3.x);
    }

    #[test]
    fn usecase_vertical_stack_resize_never_moves_master() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        let mut init_cmds = Vec::new();
        for id in 1..=6 {
            init_cmds = engine.add_window(&win(id, "term.exe", 1));
        }
        let init = extract_placements(&init_cmds);
        let orig_master = init[0].rect;
        let orig_w3 = init[2].rect;

        // Simulate dragging W3's bottom edge vertically (+90px) with a small 6px x-jitter
        let dragged_w3 = Rect::new(
            orig_w3.x + 6,
            orig_w3.y,
            orig_w3.width - 6,
            orig_w3.height + 90,
        );
        let cmds =
            engine.on_window_move_size_end(WindowId(3), MonitorId(1), Some(dragged_w3), None);
        let after = extract_placements(&cmds);
        // Master width MUST remain 100% untouched!
        assert_eq!(after[0].rect, orig_master);
        assert!((after[2].rect.height - (orig_w3.height + 90)).abs() <= 2);
    }

    #[test]
    fn usecase_dragging_w4_and_w5_left_border_never_moves_master() {
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        let mut init_cmds = Vec::new();
        for id in 1..=6 {
            init_cmds = engine.add_window(&win(id, "term.exe", 1));
        }
        let init = extract_placements(&init_cmds);
        let orig_master = init[0].rect;
        let orig_w2 = init[1].rect;
        let orig_w4 = init[3].rect;
        let orig_w5 = init[4].rect;

        // Drag W4's left border 100px right (shrinking W4, growing W3/W6).
        // W4 does NOT touch Master, so Master & W2 MUST stay 100% unchanged!
        let moved_w4 = Rect::new(
            orig_w4.x + 100,
            orig_w4.y,
            orig_w4.width - 100,
            orig_w4.height,
        );
        let cmds4 = engine.on_window_move_size_end(WindowId(4), MonitorId(1), Some(moved_w4), None);
        let after4 = extract_placements(&cmds4);
        assert_eq!(after4[0].rect, orig_master);
        assert_eq!(after4[1].rect, orig_w2);
        assert!((after4[3].rect.width - (orig_w4.width - 100)).abs() <= 2);

        // Drag W5's left border 80px left (growing W5/W4, shrinking W3/W6).
        let after4_w5 = after4[4].rect;
        let moved_w5 = Rect::new(
            after4_w5.x - 80,
            after4_w5.y,
            after4_w5.width + 80,
            after4_w5.height,
        );
        let cmds5 = engine.on_window_move_size_end(WindowId(5), MonitorId(1), Some(moved_w5), None);
        let after5 = extract_placements(&cmds5);
        assert_eq!(after5[0].rect, orig_master);
        assert_eq!(after5[1].rect, orig_w2);
        assert!((after5[4].rect.width - (after4_w5.width + 80)).abs() <= 2);
        assert!((after5[4].rect.width - (orig_w5.width - 20)).abs() <= 2);
    }

    #[test]
    fn usecase_w7_through_w14_resize_never_moves_master_divider() {
        for n in 7..=14 {
            let mut engine = TesseraEngine::new(
                vec![mon(1, 0, 0, 1920, 1040, true)],
                &default_workspaces(),
                EngineConfig::default(),
            );
            let mut init_cmds = Vec::new();
            for id in 1..=n {
                init_cmds = engine.add_window(&win(id, "term.exe", 1));
            }
            let init = extract_placements(&init_cmds);
            let orig_master_right = init[0].rect.right();
            let orig_stack_x = init[1].rect.x;

            // Every window in W7..W14 resized vertically (+40px height) must NEVER shift the
            // Master<->Stack vertical divider!
            for (idx, p) in init.iter().enumerate().take(n as usize).skip(6) {
                let r = p.rect;
                let dragged = Rect::new(r.x, r.y, r.width, r.height + 40);
                let cmds = engine.on_window_move_size_end(
                    WindowId((idx + 1) as isize),
                    MonitorId(1),
                    Some(dragged),
                    None,
                );
                let after = extract_placements(&cmds);
                assert_eq!(
                    after[0].rect.right(),
                    orig_master_right,
                    "n={n}, W{} moved master divider",
                    idx + 1
                );
                assert_eq!(
                    after[1].rect.x,
                    orig_stack_x,
                    "n={n}, W{} moved stack",
                    idx + 1
                );
            }

            // Resizing W1's bottom edge down by 60px adjusts hero/tail split cleanly
            let r0 = init[0].rect;
            let dragged_w1 = Rect::new(r0.x, r0.y, r0.width, r0.height + 60);
            let cmds_w1 =
                engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(dragged_w1), None);
            let after_w1 = extract_placements(&cmds_w1);
            assert_eq!(
                after_w1[0].rect.right(),
                orig_master_right,
                "n={n}: W1 vertical resize kept divider"
            );
            assert!(
                after_w1[0].rect.height > r0.height + 40,
                "n={n}: W1 grew vertically"
            );
        }
    }

    #[test]
    fn usecase_multi_master_resizes_shared_divider_and_ignores_outer_edge() {
        let cfg = EngineConfig {
            default_master_count: 2,
            ..EngineConfig::default()
        };
        let mut engine = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1080, true)],
            &default_workspaces(),
            cfg,
        );
        let mut init_cmds = Vec::new();
        for id in 1..=3 {
            init_cmds = engine.add_window(&win(id, "term.exe", 1));
        }
        let init = extract_placements(&init_cmds);
        let orig_w1 = init[0].rect;
        let orig_w3 = init[2].rect;
        let orig_ratio = engine.workspaces[0].master_ratio;

        // Outer left-edge drag on W1 must NOT resize or mutate master_ratio.
        let dragged_outer = Rect::new(
            orig_w1.x + 150,
            orig_w1.y,
            orig_w1.width - 150,
            orig_w1.height,
        );
        let outer_cmds =
            engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(dragged_outer), None);
        let after_outer = extract_placements(&outer_cmds);
        assert_eq!(after_outer[0].rect, orig_w1);
        assert_eq!(after_outer[2].rect, orig_w3);
        assert_eq!(
            engine.workspaces[0].master_ratio.to_bits(),
            orig_ratio.to_bits()
        );

        // Shared right-edge drag on W1 (+150px) MUST move the Master<->Stack divider.
        let dragged_inner = Rect::new(orig_w1.x, orig_w1.y, orig_w1.width + 150, orig_w1.height);
        let inner_cmds =
            engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(dragged_inner), None);
        let after = extract_placements(&inner_cmds);
        assert!(
            (after[0].rect.width - (orig_w1.width + 150)).abs() <= 2,
            "W1 should grow by ~150px: got {}, expected {}",
            after[0].rect.width,
            orig_w1.width + 150
        );
        assert!(
            (after[2].rect.width - (orig_w3.width - 150)).abs() <= 2,
            "W3 should shrink by ~150px: got {}, expected {}",
            after[2].rect.width,
            orig_w3.width - 150
        );

        // Sole-master vertical drag with minor horizontal jitter (4px) must NOT shift divider.
        let mut engine7 = TesseraEngine::new(
            vec![mon(1, 0, 0, 1920, 1040, true)],
            &default_workspaces(),
            EngineConfig::default(),
        );
        let mut cmds7 = Vec::new();
        for id in 1..=7 {
            cmds7 = engine7.add_window(&win(id, "term.exe", 1));
        }
        let init7 = extract_placements(&cmds7);
        let r0 = init7[0].rect;
        let jittered = Rect::new(r0.x, r0.y, r0.width + 4, r0.height + 80);
        let after7 = extract_placements(&engine7.on_window_move_size_end(
            WindowId(1),
            MonitorId(1),
            Some(jittered),
            None,
        ));
        assert_eq!(after7[0].rect.right(), r0.right());
    }
}
