use std::collections::HashMap;

use crate::layout::{
    compute_layout_constrained, find_neighbor, find_neighbor_rect, usable_area, LayoutParams,
    MinSize, MAX_MASTER_RATIO, MIN_MASTER_RATIO,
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
    pub rules: Vec<WindowRule>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            inner_gap: 8,
            outer_gap: 8,
            default_master_ratio: 0.55,
            default_master_count: 1,
            resize_step: 0.05,
            hide_method: HideMethod::Hide,
            rules: Vec::new(),
        }
    }
}

/// Minimum pixel delta required before treating a mouse drag as a deliberate resize
/// (avoids reacting to 1-2 px DWM rounding jitter during normal titlebar drags).
const MOUSE_RESIZE_THRESHOLD_PX: i32 = 3;
/// Minimum weight share preserved for any individual stack window during mouse resize.
const MIN_STACK_WEIGHT: f32 = 0.20;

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
    stack_weights: Vec<f32>,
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
            master_ratio: config
                .default_master_ratio
                .clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO),
            master_count: config.default_master_count.max(1),
            stack_weights: Vec::new(),
        }
    }

    fn reset_stack_weights(&mut self) {
        let stack_len = self.tiled.len().saturating_sub(self.master_count.max(1));
        self.stack_weights = vec![1.0; stack_len];
    }

    fn ensure_stack_weights(&mut self) {
        let stack_len = self.tiled.len().saturating_sub(self.master_count.max(1));
        if self.stack_weights.len() != stack_len {
            self.stack_weights = vec![1.0; stack_len];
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

    fn remove_window(&mut self, id: WindowId) -> bool {
        let mut removed = false;
        if let Some(pos) = self.tiled.iter().position(|&w| w == id) {
            self.tiled.remove(pos);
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
        let mut assigned_ws_idx: Option<usize> = None;

        for rule in &self.config.rules {
            if rule.matcher.matches(info) {
                match &rule.action {
                    RuleAction::Ignore => return Vec::new(),
                    RuleAction::Float => should_float = true,
                    RuleAction::AssignWorkspace(ws_name) => {
                        if let Some(idx) = self.find_workspace_idx(ws_name) {
                            assigned_ws_idx = Some(idx);
                        }
                    }
                }
            }
        }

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
                hidden: !is_visible,
                min_size: MinSize::default(),
            },
        );

        let mut cmds = Vec::new();
        if is_visible {
            self.workspaces[target_ws_idx].focused = Some(id);
            self.focused_window = Some(id);
            if let Some(mon_id) = self.monitor_showing_workspace(target_ws_idx) {
                self.active_monitor = Some(mon_id);
                if !self.paused && !should_float {
                    self.push_layout_for_monitor(mon_id, &mut cmds);
                }
            }
            if !self.paused
                && self.workspaces[target_ws_idx].mode == LayoutMode::Monocle
                && !should_float
            {
                cmds.push(PlatformCommand::RaiseWindow(id));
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
            ws.remove_window(id);
        }

        let mut cmds = Vec::new();
        let new_focus = self.workspaces.get(ws_idx).and_then(|w| w.focused);
        if self.focused_window == Some(id) {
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
                    cmds.push(PlatformCommand::FocusWindow(next_id));
                }
            }
        }

        cmds
    }

    /// Synchronizes engine focus state when the user focuses a window externally (e.g. mouse click).
    pub fn on_window_focused(&mut self, id: WindowId) -> Vec<PlatformCommand> {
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
    /// - Tiled windows merely dragged by titlebar (no size change) snap cleanly back into place.
    pub fn on_window_move_size_end(
        &mut self,
        id: WindowId,
        new_monitor: MonitorId,
        new_rect: Option<Rect>,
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
                self.workspaces[src_ws_idx].remove_window(id);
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

        if let Some(actual) = new_rect.filter(|r| r.is_valid()) {
            self.apply_mouse_resize(smon, src_ws_idx, id, actual);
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

    fn apply_mouse_resize(&mut self, mon_id: MonitorId, ws_idx: usize, id: WindowId, actual: Rect) {
        let Some(work_area) = self.monitor_rect(mon_id) else {
            return;
        };
        if self.workspaces[ws_idx].mode != LayoutMode::MasterStack {
            return;
        }
        let tiled_len = self.workspaces[ws_idx].tiled.len();
        if tiled_len < 2 {
            return;
        }
        let Some(win_pos) = self.workspaces[ws_idx].tiled.iter().position(|&w| w == id) else {
            return;
        };

        let old_placements = self.compute_monitor_placements(mon_id, ws_idx);
        let Some(old_rect) = old_placements.iter().find(|p| p.id == id).map(|p| p.rect) else {
            return;
        };

        let usable = usable_area(work_area, self.config.outer_gap);
        let inner = self.config.inner_gap.max(0);
        let orientation = self.workspaces[ws_idx].orientation;
        let master_count = self.workspaces[ws_idx].master_count.clamp(1, tiled_len);
        let is_master = win_pos < master_count;
        let has_stack = master_count < tiled_len;

        // 1. Primary-axis resize (Master <-> Stack divider)
        if has_stack {
            let (old_primary, actual_primary, usable_primary) = match orientation {
                Orientation::MasterLeft | Orientation::MasterRight => {
                    (old_rect.width, actual.width, usable.width)
                }
                Orientation::MasterTop | Orientation::MasterBottom => {
                    (old_rect.height, actual.height, usable.height)
                }
            };

            if (actual_primary - old_primary).abs() >= MOUSE_RESIZE_THRESHOLD_PX {
                let eff_gap = inner.clamp(0, (usable_primary - 2).max(0));
                let avail_primary = (usable_primary - eff_gap).max(2);
                let new_master_px = if is_master {
                    actual_primary
                } else {
                    avail_primary.saturating_sub(actual_primary)
                };
                let new_ratio = (new_master_px as f32) / (avail_primary as f32);
                if new_ratio.is_finite() {
                    self.workspaces[ws_idx].master_ratio =
                        new_ratio.clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO);
                }
            }
        }

        // 2. Secondary-axis resize (between adjacent Stack windows)
        if !is_master && has_stack {
            let stack_count = tiled_len - master_count;
            let stack_idx = win_pos - master_count;
            if stack_count >= 2 {
                self.apply_secondary_mouse_resize(
                    ws_idx,
                    orientation,
                    usable,
                    inner,
                    old_rect,
                    actual,
                    stack_count,
                    stack_idx,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_secondary_mouse_resize(
        &mut self,
        ws_idx: usize,
        orientation: Orientation,
        usable: Rect,
        inner: i32,
        old_rect: Rect,
        actual: Rect,
        stack_count: usize,
        stack_idx: usize,
    ) {
        let (old_start, old_end, old_len, act_start, act_end, act_len, usable_sec) =
            match orientation {
                Orientation::MasterLeft | Orientation::MasterRight => (
                    old_rect.y,
                    old_rect.bottom(),
                    old_rect.height,
                    actual.y,
                    actual.bottom(),
                    actual.height,
                    usable.height,
                ),
                Orientation::MasterTop | Orientation::MasterBottom => (
                    old_rect.x,
                    old_rect.right(),
                    old_rect.width,
                    actual.x,
                    actual.right(),
                    actual.width,
                    usable.width,
                ),
            };

        if (act_len - old_len).abs() < MOUSE_RESIZE_THRESHOLD_PX {
            return;
        }

        let eff_gap = inner.clamp(
            0,
            (usable_sec - stack_count as i32).max(0) / ((stack_count - 1) as i32).max(1),
        );
        let avail_sec = (usable_sec - eff_gap.saturating_mul((stack_count - 1) as i32)).max(2);

        let start_delta = old_start - act_start; // > 0 means grew toward previous slot
        let end_delta = act_end - old_end; // > 0 means grew toward next slot

        self.workspaces[ws_idx].ensure_stack_weights();
        let weights = &mut self.workspaces[ws_idx].stack_weights;
        let total_weight: f32 = weights.iter().sum();

        if end_delta.abs() >= MOUSE_RESIZE_THRESHOLD_PX && stack_idx + 1 < stack_count {
            let dw = (end_delta as f32 / avail_sec as f32) * total_weight;
            let pair_sum = weights[stack_idx] + weights[stack_idx + 1];
            let max_w = (pair_sum - MIN_STACK_WEIGHT).max(MIN_STACK_WEIGHT);
            let next_a = (weights[stack_idx] + dw).clamp(MIN_STACK_WEIGHT, max_w);
            weights[stack_idx] = next_a;
            weights[stack_idx + 1] = (pair_sum - next_a).max(MIN_STACK_WEIGHT);
        } else if start_delta.abs() >= MOUSE_RESIZE_THRESHOLD_PX && stack_idx > 0 {
            let dw = (start_delta as f32 / avail_sec as f32) * total_weight;
            let pair_sum = weights[stack_idx - 1] + weights[stack_idx];
            let max_w = (pair_sum - MIN_STACK_WEIGHT).max(MIN_STACK_WEIGHT);
            let next_cur = (weights[stack_idx] + dw).clamp(MIN_STACK_WEIGHT, max_w);
            weights[stack_idx] = next_cur;
            weights[stack_idx - 1] = (pair_sum - next_cur).max(MIN_STACK_WEIGHT);
        }
    }

    /// Hot-reloads configuration while preserving all currently managed windows and workspaces.
    pub fn reload_config(
        &mut self,
        new_config: EngineConfig,
        workspace_names: &[String],
    ) -> Vec<PlatformCommand> {
        let ratio_changed = (self.config.default_master_ratio - new_config.default_master_ratio)
            .abs()
            > f32::EPSILON;
        let count_changed = self.config.default_master_count != new_config.default_master_count;

        self.config = new_config;
        let clamped_ratio = self
            .config
            .default_master_ratio
            .clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO);
        let clamped_count = self.config.default_master_count.clamp(1, 8);

        for ws in &mut self.workspaces {
            if ratio_changed {
                ws.master_ratio = clamped_ratio;
            }
            if count_changed {
                ws.master_count = clamped_count;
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
        } else {
            ws.tiled.retain(|&id| id != win_id);
            ws.reset_stack_weights();
            ws.floating.push(win_id);
            managed.floating = true;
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
        self.workspaces[src_idx].remove_window(win_id);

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
        compute_layout_constrained(
            work_area,
            &ws.tiled,
            ws.layout_params(&self.config),
            &ws.stack_weights,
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

        // Add 4 windows: W1 (master left), W2 (top-right), W3 (mid-right), W4 (bot-right)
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

        // Focus Up twice: W4 -> W3 -> W2 (top-right)
        engine.execute(Command::Focus(Direction::Up));
        assert_eq!(engine.focused_window(), Some(WindowId(3)));
        engine.execute(Command::Focus(Direction::Up));
        assert_eq!(engine.focused_window(), Some(WindowId(2)));

        // User's exact scenario: W2 (top-right) moves Down -> swaps with W3
        let cmds = engine.execute(Command::Move(Direction::Down));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(1), WindowId(3), WindowId(2), WindowId(4)][..])
        );
        assert_eq!(engine.focused_window(), Some(WindowId(2)));

        // Move Left from stack -> swaps with Master (W1), so W2 becomes Master!
        engine.execute(Command::Move(Direction::Left));
        assert_eq!(
            engine.workspace_tiled_windows("1"),
            Some(&[WindowId(2), WindowId(3), WindowId(1), WindowId(4)][..])
        );
        assert_eq!(engine.focused_window(), Some(WindowId(2)));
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
            engine.on_window_move_size_end(WindowId(2), MonitorId(1), None),
            Vec::new()
        );

        // Dragging tiled window on same monitor snaps it back cleanly
        let snap = engine.on_window_move_size_end(WindowId(1), MonitorId(1), None);
        assert!(snap
            .iter()
            .any(|c| matches!(c, PlatformCommand::ApplyLayout(_))));

        // Dragging tiled window to monitor 2 moves it to monitor 2's active workspace ("2")
        let moved = engine.on_window_move_size_end(WindowId(1), MonitorId(2), None);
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
        let cmds = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(wider));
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
        let cmds2 = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(narrower));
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
        let cmds = engine.on_window_move_size_end(WindowId(2), MonitorId(1), Some(wider_stack));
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
        let cmds = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(taller_master));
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
        let cmds2 = engine.on_window_move_size_end(WindowId(2), MonitorId(1), Some(wider_s1));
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
        let cmds = engine.on_window_move_size_end(WindowId(2), MonitorId(1), Some(taller_s1));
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
        let cmds2 = engine.on_window_move_size_end(WindowId(3), MonitorId(1), Some(taller_s2));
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
        let cmds = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(extreme));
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
        let cmds = engine.on_window_move_size_end(WindowId(1), MonitorId(1), Some(moved_only));
        let after = extract_placements(&cmds);
        assert_eq!(after[0].rect, orig_master);
    }

    #[test]
    fn usecase_min_size_redistribution_prevents_office_overlap_and_preserves_bottom_gap() {
        // Simulates a compact VM monitor (1440x996 work area -> 980px usable height with 8px outer_gap)
        // with Explorer (Master) + Edge + PowerPoint (min_h=360) + Word (min_h=360).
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

        // Windows reports that PowerPoint & Word refused to shrink below 360px
        let cmds = engine.report_window_min_sizes(&[
            (
                WindowId(3),
                MinSize {
                    width: 0,
                    height: 360,
                },
            ),
            (
                WindowId(4),
                MinSize {
                    width: 0,
                    height: 360,
                },
            ),
        ]);
        let ps = extract_placements(&cmds);
        assert_eq!(ps.len(), 4);
        let edge = ps[1].rect;
        let ppt = ps[2].rect;
        let word = ps[3].rect;

        // PowerPoint & Word each receive their full 360px minimum height
        assert_eq!(ppt.height, 360);
        assert_eq!(word.height, 360);
        // Edge safely donates spare height (980 - 16 inner_gaps - 720 = 244px)
        assert_eq!(edge.height, 244);
        // Exact inner gaps (zero overlap!) and exact outer_gap at the bottom above taskbar
        assert_eq!(ppt.y - edge.bottom(), 8);
        assert_eq!(word.y - ppt.bottom(), 8);
        assert_eq!(word.bottom(), work_area.bottom() - 8);

        // Idempotency / anti-loop guarantee: reporting the same minimums again emits nothing
        let repeat = engine.report_window_min_sizes(&[(
            WindowId(3),
            MinSize {
                width: 0,
                height: 360,
            },
        )]);
        assert_eq!(repeat, Vec::new());

        // Changing monitor geometry clears cached min sizes cleanly
        let mon_cmds = engine.update_monitors(vec![mon(1, 0, 0, 1920, 1040, true)]);
        let after_mon = extract_placements(&mon_cmds);
        // Equal stack split restored on the new monitor
        assert!((after_mon[1].rect.height - after_mon[2].rect.height).abs() <= 1);
    }
}
