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
        this._settleTimerId = null;

        // Keep all window-created/map/first-frame tiling strictly asynchronous via GLib idle/timers.
        // Synchronous move_resize_frame inside window-created or window_group child-added crashes
        // GNOME Shell / Mutter 46 and triggers GNOME's extension crash failsafe.
        this._connect(global.display, 'window-created', (_d, win) => {
            this._trackWindow(win);
            this._scheduleSettle(win);
        });
        this._connect(global.window_manager, 'map', (_wm, actor) => {
            const win = actor?.get_meta_window?.();
            if (win) {
                this._trackWindow(win);
                this._watchFirstFrame(win, actor);
                if (!this._paused && this._isManageable(win) && !this._floating.has(win.get_id()))
                    this._maskActorSafe(actor);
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
        this._settleTimerId = null;
        for (const actor of Array.from(this._maskedActors.keys()))
            this._unmaskActorSafe(actor);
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
        const id = GLib.idle_add(GLib.PRIORITY_HIGH_IDLE, () => {
            this._idleIds.delete(id);
            fn();
            return GLib.SOURCE_REMOVE;
        });
        this._idleIds.add(id);
    }

    _maskActorSafe(actor) {
        if (!actor || this._maskedActors.has(actor))
            return;
        // Pure opacity property write only: never kills Mutter transitions or calls move_resize synchronously.
        try {
            actor.set_opacity?.(0);
        } catch (_e) {
            return;
        }
        const timerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 120, () => {
            this._timeoutIds.delete(timerId);
            this._unmaskActorSafe(actor);
            return GLib.SOURCE_REMOVE;
        });
        this._timeoutIds.add(timerId);
        this._maskedActors.set(actor, timerId);
    }

    _unmaskActorSafe(actor) {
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
        // Debounce delayed settle so opening windows snap once cleanly instead of wobbling.
        if (this._settleTimerId !== null && this._timeoutIds.has(this._settleTimerId)) {
            GLib.Source.remove(this._settleTimerId);
            this._timeoutIds.delete(this._settleTimerId);
            this._settleTimerId = null;
        }
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 160, () => {
            this._timeoutIds.delete(id);
            if (this._settleTimerId === id)
                this._settleTimerId = null;
            this._tileActiveWorkspace(true);
            return GLib.SOURCE_REMOVE;
        });
        this._timeoutIds.add(id);
        this._settleTimerId = id;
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
            this._scheduleTile(() => {
                this._tileWindowTarget(win, false);
                this._unmaskActorSafe(actor);
            });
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
                this._unmaskActorSafe(winActor);
            const ws = win.get_workspace?.();
            const monIdx = win.get_monitor?.();
            this._disconnectWin(win);
            this._order = this._order.filter(w => w !== win);
            this._floating.delete(winId);
            this._minSizes.delete(winId);
            this._grabStart.delete(winId);
            if (ws && monIdx >= 0 && this._tiledWindowsFor(ws, monIdx).length === 0) {
                const st = this._stateFor(ws.index(), monIdx);
                st.masterRatio = this._settings.get_double('master-ratio');
                st.masterCount = 1;
                st.dragSplitMaster = false;
                st.stackSplits = [];
                st.masterSplits = [];
                st.lastMasterLen = 0;
            }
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
                masterSplits: [],
                lastMasterLen: 0,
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
                masterSplits: st.masterSplits,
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
            const curMasterLen = partitionMasterStack(st.masterCount, wins.length).masters.length;
            if (st.lastMasterLen !== curMasterLen) {
                st.masterSplits = [];
                st.lastMasterLen = curMasterLen;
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
        const oldR = rects[idx];
        const ref = start ?? oldR;
        const cur = win.get_frame_rect();
        const dw = Math.abs(cur.width - ref.width);
        const dh = Math.abs(cur.height - ref.height);

        if (dw >= 4 || dh >= 4) {
            const usable = insetRect(area, outer);
            const part = partitionMasterStack(st.masterCount, wins.length);
            const isMaster = part.masters.includes(idx);
            const stackIdx = part.stack.indexOf(idx);
            if (part.stack.length > 0) {
                const isHoriz = orient === 'MasterLeft' || orient === 'MasterRight';
                const effGap = clamp(inner, 0, Math.max(0, (isHoriz ? usable.width : usable.height) - 2));
                const availP = Math.max(2, (isHoriz ? usable.width : usable.height) - effGap);
                const primaryDominant = isHoriz ? dw > dh : dh > dw;
                const group = isMaster ? part.masters : part.stack;
                let minEdge = Infinity;
                let maxEdge = -Infinity;
                for (const gi of group) {
                    const gr = rects[gi];
                    const gs = isHoriz ? gr.x : gr.y;
                    const ge = isHoriz ? gr.x + gr.width : gr.y + gr.height;
                    if (gs < minEdge)
                        minEdge = gs;
                    if (ge > maxEdge)
                        maxEdge = ge;
                }
                const strictMaster = isMaster && part.masters.length < 2;
                let touchesDivider = false;
                let sharedMoved = false;
                let newMasterPx = 0;

                if (orient === 'MasterLeft') {
                    touchesDivider = isMaster
                        ? Math.abs(oldR.x + oldR.width - maxEdge) <= 2
                        : Math.abs(oldR.x - minEdge) <= 2;
                    sharedMoved = touchesDivider && (strictMaster
                        ? Math.abs(cur.x + cur.width - (ref.x + ref.width)) >= 4 && dw >= 4
                        : isMaster
                            ? Math.abs(cur.x + cur.width - (ref.x + ref.width)) >= 4 && Math.abs(cur.x - ref.x) < 4 && dw >= 4 && primaryDominant
                            : Math.abs(cur.x - ref.x) >= 4 && Math.abs(cur.x + cur.width - (ref.x + ref.width)) < 4 && dw >= 4 && primaryDominant);
                    newMasterPx = isMaster ? cur.x + cur.width - usable.x : cur.x - usable.x - effGap;
                } else if (orient === 'MasterRight') {
                    touchesDivider = isMaster
                        ? Math.abs(oldR.x - minEdge) <= 2
                        : Math.abs(oldR.x + oldR.width - maxEdge) <= 2;
                    sharedMoved = touchesDivider && (strictMaster
                        ? Math.abs(cur.x - ref.x) >= 4 && dw >= 4
                        : isMaster
                            ? Math.abs(cur.x - ref.x) >= 4 && Math.abs(cur.x + cur.width - (ref.x + ref.width)) < 4 && dw >= 4 && primaryDominant
                            : Math.abs(cur.x + cur.width - (ref.x + ref.width)) >= 4 && Math.abs(cur.x - ref.x) < 4 && dw >= 4 && primaryDominant);
                    newMasterPx = isMaster ? usable.x + usable.width - cur.x : usable.x + usable.width - (cur.x + cur.width) - effGap;
                } else if (orient === 'MasterTop') {
                    touchesDivider = isMaster
                        ? Math.abs(oldR.y + oldR.height - maxEdge) <= 2
                        : Math.abs(oldR.y - minEdge) <= 2;
                    sharedMoved = touchesDivider && (strictMaster
                        ? Math.abs(cur.y + cur.height - (ref.y + ref.height)) >= 4 && dh >= 4
                        : isMaster
                            ? Math.abs(cur.y + cur.height - (ref.y + ref.height)) >= 4 && Math.abs(cur.y - ref.y) < 4 && dh >= 4 && primaryDominant
                            : Math.abs(cur.y - ref.y) >= 4 && Math.abs(cur.y + cur.height - (ref.y + ref.height)) < 4 && dh >= 4 && primaryDominant);
                    newMasterPx = isMaster ? cur.y + cur.height - usable.y : cur.y - usable.y - effGap;
                } else {
                    touchesDivider = isMaster
                        ? Math.abs(oldR.y - minEdge) <= 2
                        : Math.abs(oldR.y + oldR.height - maxEdge) <= 2;
                    sharedMoved = touchesDivider && (strictMaster
                        ? Math.abs(cur.y - ref.y) >= 4 && dh >= 4
                        : isMaster
                            ? Math.abs(cur.y - ref.y) >= 4 && Math.abs(cur.y + cur.height - (ref.y + ref.height)) < 4 && dh >= 4 && primaryDominant
                            : Math.abs(cur.y + cur.height - (ref.y + ref.height)) >= 4 && Math.abs(cur.y - ref.y) < 4 && dh >= 4 && primaryDominant);
                    newMasterPx = isMaster ? usable.y + usable.height - cur.y : usable.y + usable.height - (cur.y + cur.height) - effGap;
                }

                if (sharedMoved) {
                    this._clearAxisMinSizes(wins, isHoriz);
                    st.masterRatio = clamp(newMasterPx / availP, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
                } else if (stackIdx !== -1 && part.stack.length === 5) {
                    this._applySymmetric5StackResize(st, wins, orient, inner, rects, part.stack, stackIdx, ref, cur);
                } else if (stackIdx !== -1 && part.stack.length >= 2) {
                    this._applyDwindleStackResize(st, wins, orient, inner, rects, part.stack, stackIdx, ref, cur);
                } else if (isMaster && part.masters.length >= 2) {
                    const mPos = part.masters.indexOf(idx);
                    if (mPos !== -1)
                        this._applyMasterTreeResize(st, wins, orient, inner, rects, part.masters, mPos, ref, cur);
                }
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

    _clearAxisMinSizes(wins, isHoriz) {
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
    }

    _groupSpan(list, alongTb, inner) {
        let lo = Infinity;
        let hi = -Infinity;
        for (const r of list) {
            const s = alongTb ? r.y : r.x;
            const e = alongTb ? r.y + r.height : r.x + r.width;
            if (s < lo)
                lo = s;
            if (e > hi)
                hi = e;
        }
        return Math.max(2, hi - lo - inner);
    }

    _edgeDelta(oldR, actual, alongTb, trailing) {
        if (alongTb) {
            return {
                d: trailing ? actual.y + actual.height - (oldR.y + oldR.height) : oldR.y - actual.y,
                ld: actual.height - oldR.height,
            };
        }
        return {
            d: trailing ? actual.x + actual.width - (oldR.x + oldR.width) : oldR.x - actual.x,
            ld: actual.width - oldR.width,
        };
    }

    _updateStackSplit(st, wins, stackLen, splitIdx, deltas, avail, axisTb, fromLen) {
        if (Math.abs(deltas.d) < 4 || Math.abs(deltas.ld) < 4)
            return false;
        const needed = Math.max(0, stackLen - 1);
        if (!st.stackSplits || st.stackSplits.length !== needed)
            st.stackSplits = Array.from({length: needed}, () => 0.5);
        const ratio = fromLen !== null
            ? fromLen / avail
            : st.stackSplits[splitIdx] - deltas.d / avail;
        if (!Number.isFinite(ratio))
            return false;
        this._clearAxisMinSizes(wins, !axisTb);
        st.stackSplits[splitIdx] = clamp(ratio, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
        return true;
    }

    _applySymmetric5StackResize(st, wins, orient, inner, rects, stackIndices, stackIdx, oldR, cur) {
        const tb = orient === 'MasterLeft' || orient === 'MasterRight';
        const [r0, r1, r2, r3, r4] = stackIndices.map(i => rects[i]);
        const fullMain = this._groupSpan([r0, r1, r2, r3, r4], tb, inner);
        const gridCross = this._groupSpan([r1, r2, r3, r4], !tb, inner);
        const leadingMain = this._groupSpan([r1, r4], tb, inner);
        const trailingMain = this._groupSpan([r2, r3], tb, inner);
        const actMain = tb ? cur.height : cur.width;
        const actCross = tb ? cur.width : cur.height;

        if (stackIdx >= 0 && stackIdx <= 2) {
            const t0 = stackIdx === 0;
            this._updateStackSplit(st, wins, 5, 0, this._edgeDelta(oldR, cur, tb, t0), fullMain, tb, t0 ? actMain : null);
        }
        if (stackIdx >= 1 && stackIdx <= 4) {
            const t1 = stackIdx === 1 || stackIdx === 4;
            this._updateStackSplit(st, wins, 5, 1, this._edgeDelta(oldR, cur, !tb, t1), gridCross, !tb, t1 ? actCross : null);
        }
        if (stackIdx === 2)
            this._updateStackSplit(st, wins, 5, 2, this._edgeDelta(oldR, cur, tb, true), trailingMain, tb, actMain);
        else if (stackIdx === 3)
            this._updateStackSplit(st, wins, 5, 2, this._edgeDelta(oldR, cur, tb, false), trailingMain, tb, null);
        else if (stackIdx === 1)
            this._updateStackSplit(st, wins, 5, 3, this._edgeDelta(oldR, cur, tb, true), leadingMain, tb, actMain);
        else if (stackIdx === 4)
            this._updateStackSplit(st, wins, 5, 3, this._edgeDelta(oldR, cur, tb, false), leadingMain, tb, null);
    }

    _applyDwindleStackResize(st, wins, orient, inner, rects, stackIndices, stackIdx, oldR, cur) {
        const count = stackIndices.length;
        const firstTb = orient === 'MasterLeft' || orient === 'MasterRight';
        const spanAt = depth => {
            const tb = depth % 2 === 0 ? firstTb : !firstTb;
            return this._groupSpan(stackIndices.slice(depth).map(i => rects[i]), tb, inner);
        };
        if (stackIdx + 1 < count) {
            const tbEnd = stackIdx % 2 === 0 ? firstTb : !firstTb;
            this._updateStackSplit(st, wins, count, stackIdx, this._edgeDelta(oldR, cur, tbEnd, true), spanAt(stackIdx), tbEnd, tbEnd ? cur.height : cur.width);
        }
        if (stackIdx > 0) {
            const parent = stackIdx - 1;
            const tbStart = parent % 2 === 0 ? firstTb : !firstTb;
            this._updateStackSplit(st, wins, count, parent, this._edgeDelta(oldR, cur, tbStart, false), spanAt(parent), tbStart, null);
        }
    }

    _collectBalancedMasterNodes(indices, rects, inner, splitTb, nodeIdx, splits, targetWinIdx, oldR, out) {
        if (indices.length <= 1)
            return;
        const mid = Math.floor(indices.length / 2);
        const left = indices.slice(0, mid);
        const right = indices.slice(mid);
        const avail = this._groupSpan(indices.map(i => rects[i]), splitTb, inner);
        const curR = splits && splits.length > nodeIdx && Number.isFinite(splits[nodeIdx]) && splits[nodeIdx] > 0
            ? splits[nodeIdx]
            : mid / indices.length;
        if (left.includes(targetWinIdx)) {
            const maxEnd = Math.max(...left.map(i => (splitTb ? rects[i].y + rects[i].height : rects[i].x + rects[i].width)));
            const myEnd = splitTb ? oldR.y + oldR.height : oldR.x + oldR.width;
            if (Math.abs(myEnd - maxEnd) <= 2)
                out.push({nodeIdx, axisTb: splitTb, avail, curR, trailing: true});
            this._collectBalancedMasterNodes(left, rects, inner, !splitTb, nodeIdx * 2 + 1, splits, targetWinIdx, oldR, out);
        } else if (right.includes(targetWinIdx)) {
            const minStart = Math.min(...right.map(i => (splitTb ? rects[i].y : rects[i].x)));
            const myStart = splitTb ? oldR.y : oldR.x;
            if (Math.abs(myStart - minStart) <= 2)
                out.push({nodeIdx, axisTb: splitTb, avail, curR, trailing: false});
            this._collectBalancedMasterNodes(right, rects, inner, !splitTb, nodeIdx * 2 + 2, splits, targetWinIdx, oldR, out);
        }
    }

    _applyMasterTreeResize(st, wins, orient, inner, rects, masterIndices, mPos, oldR, cur) {
        const firstTb = orient === 'MasterLeft' || orient === 'MasterRight';
        if (!st.masterSplits)
            st.masterSplits = [];
        const allRects = masterIndices.map(i => rects[i]);
        const avail = this._groupSpan(allRects, firstTb, inner);
        const heroR = st.masterSplits.length > 0 && Number.isFinite(st.masterSplits[0]) && st.masterSplits[0] > 0
            ? st.masterSplits[0]
            : 0.5;
        const nodes = [];
        if (mPos === 0) {
            nodes.push({nodeIdx: 0, axisTb: firstTb, avail, curR: heroR, trailing: true});
        } else {
            const minTail = Math.min(...allRects.slice(1).map(r => (firstTb ? r.y : r.x)));
            const myStart = firstTb ? oldR.y : oldR.x;
            if (Math.abs(myStart - minTail) <= 2)
                nodes.push({nodeIdx: 0, axisTb: firstTb, avail, curR: heroR, trailing: false});
            if (masterIndices.length >= 3)
                this._collectBalancedMasterNodes(masterIndices.slice(1), rects, inner, !firstTb, 1, st.masterSplits, masterIndices[mPos], oldR, nodes);
        }
        for (const nd of nodes) {
            const deltas = this._edgeDelta(oldR, cur, nd.axisTb, nd.trailing);
            if (Math.abs(deltas.d) < 4 || Math.abs(deltas.ld) < 4)
                continue;
            const signedDelta = nd.trailing ? deltas.d : -deltas.d;
            const next = nd.curR + signedDelta / nd.avail;
            if (!Number.isFinite(next))
                continue;
            this._clearAxisMinSizes(wins, !nd.axisTb);
            while (st.masterSplits.length <= nd.nodeIdx)
                st.masterSplits.push(0.0);
            st.masterSplits[nd.nodeIdx] = clamp(next, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
        }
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
