// Tessera for GNOME Shell 45+ (Fedora Workstation & Ubuntu Wayland/X11)
// Zero root privileges, zero network ports, zero shell execution, zero keylogger hooks.
// Licensed under MIT OR Apache-2.0.

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';

import {
    MAX_MASTER_RATIO,
    MIN_MASTER_RATIO,
    ORIENTATIONS,
    adjustMasterRatioForMinSizes,
    clamp,
    computeTesseraLayout,
    findNeighborIndex,
    fitRectInArea,
    insetRect,
    partitionMasterStack,
} from './layout.js';

const KEYBINDING_NAMES = [
    'focus-left', 'focus-down', 'focus-up', 'focus-right',
    'move-left', 'move-down', 'move-up', 'move-right',
    'swap-with-master', 'rotate-layout', 'toggle-monocle',
    'shrink-master', 'grow-master', 'toggle-floating',
    'toggle-pause', 'retile-workspace',
];

export default class TesseraExtension extends Extension {
    enable() {
        this._settings = this.getSettings();
        this._paused = false;
        this._isTiling = false;
        this._floating = new Set();
        this._order = [];
        this._wsState = new Map();
        this._signals = [];
        this._winSignals = new Map();
        this._minSizes = new Map();
        this._grabStart = new Map();
        this._maskedActors = new Map();
        this._firstFrameSeen = new WeakSet();
        this._idleIds = new Set();
        this._timeoutIds = new Set();

        this._connect(global.display, 'window-created', (_d, win) => {
            this._trackWindow(win);
            this._preTileWindow(win);
            this._scheduleSettle(win);
        });
        this._connect(global.window_group, 'child-added', (_group, actor) => {
            const win = actor?.get_meta_window?.();
            if (win && !this._paused && this._isManageable(win) && !this._floating.has(win.get_id())) {
                if (typeof Main.wm.skipNextEffect === 'function')
                    Main.wm.skipNextEffect(actor);
            }
        });
        this._connect(global.window_manager, 'map', (_wm, actor) => {
            const win = actor?.get_meta_window?.();
            if (win) {
                this._trackWindow(win);
                this._watchFirstFrame(win, actor);
                if (!this._paused && this._isManageable(win) && !this._floating.has(win.get_id())) {
                    this._maskActor(actor);
                    this._tileWindowTarget(win, false);
                }
                this._scheduleSettle(win);
            }
        });
        this._connect(global.window_manager, 'destroy', () => {
            this._scheduleTile(() => this._tileActiveWorkspace(false));
        });
        this._connect(global.display, 'grab-op-begin', (_d, win) => {
            this._onGrabOpBegin(win);
        });
        this._connect(global.display, 'grab-op-end', (_d, win) => {
            this._onGrabOpEnd(win);
        });
        this._connect(global.workspace_manager, 'active-workspace-changed', () => {
            this._tileActiveWorkspace(false);
        });
        this._connect(Main.layoutManager, 'monitors-changed', () => {
            this._tileActiveWorkspace(false);
        });
        this._connect(this._settings, 'changed', () => {
            this._tileActiveWorkspace(false);
        });

        for (const actor of global.get_window_actors()) {
            const win = actor.get_meta_window();
            if (win) {
                this._trackWindow(win);
                this._watchFirstFrame(win, actor);
            }
        }

        const bind = (name, fn) => {
            Main.wm.addKeybinding(
                name,
                this._settings,
                Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
                Shell.ActionMode.NORMAL,
                fn
            );
        };

        bind('focus-left', () => this._focusOrMove('left', false));
        bind('focus-down', () => this._focusOrMove('down', false));
        bind('focus-up', () => this._focusOrMove('up', false));
        bind('focus-right', () => this._focusOrMove('right', false));
        bind('move-left', () => this._focusOrMove('left', true));
        bind('move-down', () => this._focusOrMove('down', true));
        bind('move-up', () => this._focusOrMove('up', true));
        bind('move-right', () => this._focusOrMove('right', true));
        bind('swap-with-master', () => this._swapWithMaster());
        bind('rotate-layout', () => this._rotateLayout());
        bind('toggle-monocle', () => this._toggleMonocle());
        bind('shrink-master', () => this._resizeMaster(-1));
        bind('grow-master', () => this._resizeMaster(1));
        bind('toggle-floating', () => this._toggleFloating());
        bind('toggle-pause', () => {
            this._paused = !this._paused;
            if (!this._paused)
                this._tileActiveWorkspace(false);
        });
        bind('retile-workspace', () => this._tileActiveWorkspace(true));

        this._tileActiveWorkspace(false);
        this._scheduleDelayedTile(150, () => this._tileActiveWorkspace(true));
    }

    disable() {
        for (const actor of Array.from(this._maskedActors.keys()))
            this._unmaskActor(actor);
        for (const id of this._idleIds)
            GLib.Source.remove(id);
        this._idleIds.clear();
        for (const id of this._timeoutIds)
            GLib.Source.remove(id);
        this._timeoutIds.clear();
        for (const name of KEYBINDING_NAMES)
            Main.wm.removeKeybinding(name);
        for (const list of this._winSignals.values()) {
            for (const [obj, id] of list) {
                try {
                    obj.disconnect(id);
                } catch (_e) {
                    // Actor or window may already be disposed.
                }
            }
        }
        this._winSignals.clear();
        for (const [obj, id] of this._signals) {
            try {
                obj.disconnect(id);
            } catch (_e) {
                // Object may already be disposed.
            }
        }
        this._signals = [];
        this._floating.clear();
        this._order = [];
        this._wsState.clear();
        this._minSizes.clear();
        this._grabStart.clear();
        this._settings = null;
    }

    _scheduleTile(fn) {
        const id = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            this._idleIds.delete(id);
            fn();
            return GLib.SOURCE_REMOVE;
        });
        this._idleIds.add(id);
    }

    _scheduleDelayedTile(ms, fn) {
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
            this._timeoutIds.delete(id);
            fn();
            return GLib.SOURCE_REMOVE;
        });
        this._timeoutIds.add(id);
    }

    _scheduleSettle(win) {
        this._scheduleTile(() => this._tileWindowTarget(win, false));
        this._scheduleDelayedTile(120, () => this._tileWindowTarget(win, true));
        this._scheduleDelayedTile(300, () => this._tileWindowTarget(win, true));
    }

    _connect(obj, signal, callback) {
        this._signals.push([obj, obj.connect(signal, callback)]);
    }

    _connectWin(win, obj, signal, callback) {
        const list = this._winSignals.get(win) ?? [];
        list.push([obj, obj.connect(signal, callback)]);
        this._winSignals.set(win, list);
    }

    _disconnectWin(win) {
        const list = this._winSignals.get(win);
        if (!list)
            return;
        for (const [obj, id] of list) {
            try {
                obj.disconnect(id);
            } catch (_e) {
                // Already disconnected or disposed.
            }
        }
        this._winSignals.delete(win);
    }

    _maskActor(actor) {
        if (!actor || this._maskedActors.has(actor))
            return;
        // Do not call remove_all_transitions(): wm._mapWindow relies on its completion callback.
        // skipNextEffect() in child-added suppresses the pop-in animation cleanly instead.
        actor.set_opacity?.(0);
        const timerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 180, () => {
            this._timeoutIds.delete(timerId);
            this._unmaskActor(actor);
            return GLib.SOURCE_REMOVE;
        });
        this._timeoutIds.add(timerId);
        this._maskedActors.set(actor, timerId);
    }

    _unmaskActor(actor) {
        const timerId = this._maskedActors.get(actor);
        if (timerId === undefined)
            return;
        this._maskedActors.delete(actor);
        if (this._timeoutIds.has(timerId)) {
            this._timeoutIds.delete(timerId);
            GLib.Source.remove(timerId);
        }
        try {
            actor.set_opacity?.(255);
        } catch (_e) {
            // Actor may already be disposed.
        }
    }

    _preTileWindow(win) {
        if (this._paused || !win || !this._isManageable(win) || this._floating.has(win.get_id()))
            return;
        try {
            const ws = win.get_workspace() ?? global.workspace_manager.get_active_workspace();
            let monIdx = win.get_monitor();
            if (monIdx < 0)
                monIdx = global.display.get_current_monitor();
            if (!ws || monIdx < 0)
                return;
            const wins = this._tiledWindowsFor(ws, monIdx);
            if (!wins.includes(win))
                wins.push(win);
            const st = this._stateFor(ws.index(), monIdx);
            const {area, outer, rects} = this._computeRects(ws, monIdx, wins, st);
            const idx = wins.indexOf(win);
            if (idx === -1)
                return;
            const r = rects[idx];
            win.move_resize_frame(false, r.x, r.y, r.width, r.height);
            const after = win.get_frame_rect();
            const fit = fitRectInArea(r, after, area, outer);
            if (Math.abs(after.x - fit.x) >= 2 || Math.abs(after.y - fit.y) >= 2)
                win.move_frame(false, fit.x, fit.y);
        } catch (_e) {
            // Window may not be fully initialized yet; map handler retries.
        }
    }

    _watchFirstFrame(win, actor) {
        if (!win || !actor || this._firstFrameSeen.has(actor))
            return;
        this._firstFrameSeen.add(actor);
        let id = 0;
        id = actor.connect('first-frame', () => {
            if (id) {
                try {
                    actor.disconnect(id);
                } catch (_e) {
                    // Actor may already be disposed.
                }
                id = 0;
            }
            this._tileWindowTarget(win, false);
            this._unmaskActor(actor);
            this._scheduleDelayedTile(150, () => this._tileWindowTarget(win, true));
        });
        const list = this._winSignals.get(win) ?? [];
        list.push([actor, id]);
        this._winSignals.set(win, list);
    }

    _trackWindow(win) {
        if (!win || this._order.includes(win))
            return;
        this._order.push(win);
        const actor = win.get_compositor_private?.();
        if (actor)
            this._watchFirstFrame(win, actor);

        this._connectWin(win, win, 'unmanaged', () => {
            const winId = win.get_id();
            const winActor = win.get_compositor_private?.();
            if (winActor)
                this._unmaskActor(winActor);
            this._disconnectWin(win);
            this._order = this._order.filter(w => w !== win);
            this._floating.delete(winId);
            this._minSizes.delete(winId);
            this._grabStart.delete(winId);
            this._tileActiveWorkspace(false);
        });
        this._connectWin(win, win, 'notify::minimized', () => {
            this._tileWindowTarget(win, false);
        });
        this._connectWin(win, win, 'workspace-changed', () => {
            this._tileActiveWorkspace(false);
        });
    }

    _stateFor(wsIdx, monIdx) {
        const key = `${wsIdx}:${monIdx}`;
        if (!this._wsState.has(key)) {
            this._wsState.set(key, {
                orientationIdx: 0,
                monocle: false,
                masterRatio: this._settings.get_double('master-ratio'),
                masterCount: 1,
                dragSplitMaster: false,
                stackSplits: [],
            });
        }
        return this._wsState.get(key);
    }

    _isManageable(win) {
        if (!win)
            return false;
        if (win.get_window_type() !== Meta.WindowType.NORMAL)
            return false;
        if (win.is_skip_taskbar() || win.minimized || win.is_fullscreen())
            return false;
        if (!win.allows_move() || !win.allows_resize())
            return false;
        return true;
    }

    _tiledWindowsFor(ws, monIdx) {
        return this._order.filter(w => {
            if (!this._isManageable(w))
                return false;
            if (!w.get_compositor_private?.())
                return false;
            if (this._floating.has(w.get_id()))
                return false;
            if (w.get_monitor() !== monIdx)
                return false;
            return w.located_on_workspace(ws);
        });
    }

    _computeRects(ws, monIdx, wins, st) {
        const area = ws.get_work_area_for_monitor(monIdx);
        const inner = this._settings.get_int('inner-gap');
        const outer = this._settings.get_int('outer-gap');
        const orient = ORIENTATIONS[st.orientationIdx];
        const usable = insetRect(area, outer);
        const minList = wins.map(w => this._minSizes.get(w.get_id()) ?? {w: 0, h: 0});
        const effRatio = st.monocle
            ? st.masterRatio
            : adjustMasterRatioForMinSizes(
                usable,
                inner,
                orient,
                st.masterRatio,
                wins.length,
                minList,
                st.masterCount
            );
        const rects = computeTesseraLayout(
            {x: area.x, y: area.y, width: area.width, height: area.height},
            wins.length,
            {
                innerGap: inner,
                outerGap: outer,
                masterRatio: effRatio,
                masterCount: st.masterCount,
                orientation: orient,
                monocle: st.monocle,
                stackSplits: st.stackSplits,
            }
        );
        return {area, outer, inner, orient, effRatio, rects};
    }

    _tileWindowTarget(win, measureMinSizes = false) {
        if (!win || !win.get_compositor_private?.())
            return;
        const ws = win.get_workspace() ?? global.workspace_manager.get_active_workspace();
        this._tileWorkspaceMonitor(ws, win.get_monitor(), measureMinSizes);
    }

    _tileActiveWorkspace(measureMinSizes = false) {
        const ws = global.workspace_manager.get_active_workspace();
        const count = Main.layoutManager.monitors.length;
        for (let m = 0; m < count; m++)
            this._tileWorkspaceMonitor(ws, m, measureMinSizes);
    }

    _tileWorkspaceMonitor(ws, monIdx, measureMinSizes = false) {
        if (this._paused || this._isTiling || !ws || monIdx < 0)
            return;
        const wins = this._tiledWindowsFor(ws, monIdx);
        if (wins.length === 0)
            return;

        this._isTiling = true;
        let didUnmaximize = false;
        let minSizesChanged = false;
        try {
            const st = this._stateFor(ws.index(), monIdx);
            if (st.dragSplitMaster && wins.length <= 2) {
                st.masterCount = 1;
                st.dragSplitMaster = false;
            }
            const {area, outer, rects} = this._computeRects(ws, monIdx, wins, st);

            for (let i = 0; i < wins.length; i++) {
                const win = wins[i];
                const r = rects[i];
                if (typeof win.is_maximized === 'function') {
                    if (win.is_maximized()) {
                        win.unmaximize();
                        didUnmaximize = true;
                    }
                } else if (win.get_maximized() !== 0) {
                    win.unmaximize(Meta.MaximizeFlags.BOTH);
                    didUnmaximize = true;
                }

                // Programmatic placement (user_op = false) avoids snap/edge-resistance overrides.
                win.move_resize_frame(false, r.x, r.y, r.width, r.height);
                const after = win.get_frame_rect();
                const fit = fitRectInArea(r, after, area, outer);
                if (Math.abs(after.x - fit.x) >= 2 || Math.abs(after.y - fit.y) >= 2)
                    win.move_frame(false, fit.x, fit.y);

                if (measureMinSizes && !didUnmaximize && !st.monocle) {
                    const id = win.get_id();
                    const prev = this._minSizes.get(id) ?? {w: 0, h: 0};
                    let nw = prev.w;
                    let nh = prev.h;
                    if (after.width > r.width + 6)
                        nw = Math.max(nw, after.width);
                    else if (nw > 0 && after.width < nw - 6)
                        nw = after.width > r.width + 6 ? after.width : 0;

                    if (after.height > r.height + 6)
                        nh = Math.max(nh, after.height);
                    else if (nh > 0 && after.height < nh - 6)
                        nh = after.height > r.height + 6 ? after.height : 0;

                    if (nw !== prev.w || nh !== prev.h) {
                        if (nw > 0 || nh > 0)
                            this._minSizes.set(id, {w: nw, h: nh});
                        else
                            this._minSizes.delete(id);
                        minSizesChanged = true;
                    }
                }
            }
        } finally {
            this._isTiling = false;
        }

        if (didUnmaximize) {
            this._scheduleTile(() => this._tileWorkspaceMonitor(ws, monIdx, false));
            this._scheduleDelayedTile(140, () => this._tileWorkspaceMonitor(ws, monIdx, true));
        } else if (minSizesChanged) {
            this._tileWorkspaceMonitor(ws, monIdx, false);
        }
    }

    _onGrabOpBegin(win) {
        if (this._paused || !win || !this._isManageable(win))
            return;
        const r = win.get_frame_rect();
        this._grabStart.set(win.get_id(), {x: r.x, y: r.y, width: r.width, height: r.height});
    }

    _onGrabOpEnd(win) {
        if (!win)
            return;
        const start = this._grabStart.get(win.get_id());
        this._grabStart.delete(win.get_id());
        if (this._paused || !this._isManageable(win) || this._floating.has(win.get_id()))
            return;
        const ws = win.get_workspace();
        const monIdx = win.get_monitor();
        const wins = this._tiledWindowsFor(ws, monIdx);
        if (wins.length < 2) {
            this._tileWorkspaceMonitor(ws, monIdx, false);
            return;
        }
        const idx = wins.indexOf(win);
        if (idx === -1)
            return;

        const st = this._stateFor(ws.index(), monIdx);
        const {area, inner, outer, orient, rects} = this._computeRects(ws, monIdx, wins, st);
        const ref = start ?? rects[idx];
        const cur = win.get_frame_rect();

        if (Math.abs(cur.width - ref.width) >= 4 || Math.abs(cur.height - ref.height) >= 4) {
            const usable = insetRect(area, outer);
            const part = partitionMasterStack(st.masterCount, wins.length);
            const isMaster = part.masters.includes(idx);
            if (part.stack.length > 0) {
                const isHoriz = orient === 'MasterLeft' || orient === 'MasterRight';
                for (const w of wins) {
                    const prev = this._minSizes.get(w.get_id());
                    if (!prev)
                        continue;
                    if (isHoriz)
                        prev.w = 0;
                    else
                        prev.h = 0;
                    if (prev.w === 0 && prev.h === 0)
                        this._minSizes.delete(w.get_id());
                }
                const availP = isHoriz
                    ? Math.max(2, usable.width - inner)
                    : Math.max(2, usable.height - inner);
                const actP = isHoriz ? cur.width : cur.height;
                const newMasterPx = isMaster ? actP : availP - actP;
                st.masterRatio = clamp(newMasterPx / availP, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
            }
            this._tileWorkspaceMonitor(ws, monIdx, false);
            return;
        }

        const [cx, cy] = global.get_pointer();
        for (let j = 0; j < wins.length; j++) {
            if (j === idx)
                continue;
            const tr = rects[j];
            if (cx >= tr.x && cx < tr.x + tr.width && cy >= tr.y && cy < tr.y + tr.height) {
                const posA = this._order.indexOf(win);
                const posB = this._order.indexOf(wins[j]);
                const part = partitionMasterStack(st.masterCount, wins.length);
                if (wins.length >= 3 && part.masters.length === 1 && j === 0 && idx >= 1) {
                    const rel = orient === 'MasterLeft' || orient === 'MasterRight' ? cy - tr.y : cx - tr.x;
                    const span = orient === 'MasterLeft' || orient === 'MasterRight' ? tr.height : tr.width;
                    if (rel >= span * 0.7) {
                        this._order.splice(posA, 1);
                        this._order.splice(posB + (posA < posB ? 0 : 1), 0, win);
                        st.masterCount = 2;
                        st.dragSplitMaster = true;
                        this._tileWorkspaceMonitor(ws, monIdx, false);
                        return;
                    }
                }
                if (posA !== -1 && posB !== -1)
                    [this._order[posA], this._order[posB]] = [this._order[posB], this._order[posA]];
                break;
            }
        }
        this._tileWorkspaceMonitor(ws, monIdx, false);
    }

    _focusOrMove(dir, isMove) {
        if (this._paused)
            return;
        const win = global.display.get_focus_window();
        if (!this._isManageable(win))
            return;
        const ws = win.get_workspace();
        const monIdx = win.get_monitor();
        const wins = this._tiledWindowsFor(ws, monIdx);
        if (wins.length < 2)
            return;
        const idx = wins.indexOf(win);
        if (idx === -1)
            return;

        const st = this._stateFor(ws.index(), monIdx);
        let targetIdx = -1;
        if (st.monocle) {
            targetIdx = (idx + (dir === 'right' || dir === 'down' ? 1 : -1) + wins.length) % wins.length;
        } else {
            const {rects} = this._computeRects(ws, monIdx, wins, st);
            targetIdx = findNeighborIndex(rects, idx, dir);
        }
        if (targetIdx === -1)
            return;

        if (isMove) {
            const a = this._order.indexOf(wins[idx]);
            const b = this._order.indexOf(wins[targetIdx]);
            if (a !== -1 && b !== -1)
                [this._order[a], this._order[b]] = [this._order[b], this._order[a]];
            this._tileWorkspaceMonitor(ws, monIdx, false);
            win.activate(global.get_current_time());
        } else {
            wins[targetIdx].activate(global.get_current_time());
        }
    }

    _swapWithMaster() {
        const win = global.display.get_focus_window();
        if (!this._isManageable(win) || this._paused)
            return;
        const ws = win.get_workspace();
        const monIdx = win.get_monitor();
        const wins = this._tiledWindowsFor(ws, monIdx);
        if (wins.length < 2)
            return;
        const target = wins.indexOf(win) === 0 ? wins[1] : wins[0];
        const a = this._order.indexOf(win);
        const b = this._order.indexOf(target);
        if (a !== -1 && b !== -1) {
            [this._order[a], this._order[b]] = [this._order[b], this._order[a]];
            this._tileWorkspaceMonitor(ws, monIdx, false);
            win.activate(global.get_current_time());
        }
    }

    _rotateLayout() {
        if (this._paused)
            return;
        const ws = global.workspace_manager.get_active_workspace();
        const monIdx = global.display.get_current_monitor();
        const st = this._stateFor(ws.index(), monIdx);
        st.orientationIdx = (st.orientationIdx + 1) % ORIENTATIONS.length;
        this._tileWorkspaceMonitor(ws, monIdx, false);
    }

    _toggleMonocle() {
        if (this._paused)
            return;
        const ws = global.workspace_manager.get_active_workspace();
        const monIdx = global.display.get_current_monitor();
        const st = this._stateFor(ws.index(), monIdx);
        st.monocle = !st.monocle;
        this._tileWorkspaceMonitor(ws, monIdx, false);
    }

    _resizeMaster(sign) {
        if (this._paused)
            return;
        const ws = global.workspace_manager.get_active_workspace();
        const monIdx = global.display.get_current_monitor();
        const st = this._stateFor(ws.index(), monIdx);
        const step = this._settings.get_double('resize-step');
        st.masterRatio = clamp(st.masterRatio + sign * step, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
        this._tileWorkspaceMonitor(ws, monIdx, false);
    }

    _toggleFloating() {
        const win = global.display.get_focus_window();
        if (!this._isManageable(win))
            return;
        const id = win.get_id();
        if (this._floating.has(id))
            this._floating.delete(id);
        else
            this._floating.add(id);
        this._tileWindowTarget(win, false);
    }
}
