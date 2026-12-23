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
    clamp,
    computeTesseraLayout,
    findNeighborIndex,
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
        this._floating = new Set();
        this._order = [];
        this._wsState = new Map();
        this._signals = [];
        this._idleIds = new Set();
        this._timeoutIds = new Set();

        this._connect(global.display, 'window-created', (_d, win) => {
            this._trackWindow(win);
            this._scheduleTile(() => this._tileWindowTarget(win));
        });
        this._connect(global.window_manager, 'map', (_wm, actor) => {
            const win = actor?.get_meta_window?.();
            if (win) {
                this._trackWindow(win);
                this._scheduleTile(() => this._tileWindowTarget(win));
                this._scheduleDelayedTile(120, () => this._tileWindowTarget(win));
            }
        });
        this._connect(global.window_manager, 'destroy', () => {
            this._scheduleTile(() => this._tileActiveWorkspace());
        });
        this._connect(global.display, 'grab-op-end', (_d, win) => {
            this._onGrabOpEnd(win);
        });
        this._connect(global.workspace_manager, 'active-workspace-changed', () => {
            this._tileActiveWorkspace();
        });
        this._connect(Main.layoutManager, 'monitors-changed', () => {
            this._tileActiveWorkspace();
        });
        this._connect(this._settings, 'changed', () => {
            this._tileActiveWorkspace();
        });

        for (const actor of global.get_window_actors()) {
            const win = actor.get_meta_window();
            if (win)
                this._trackWindow(win);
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
                this._tileActiveWorkspace();
        });
        bind('retile-workspace', () => this._tileActiveWorkspace());

        this._tileActiveWorkspace();
    }

    disable() {
        for (const id of this._idleIds)
            GLib.Source.remove(id);
        this._idleIds.clear();
        for (const id of this._timeoutIds)
            GLib.Source.remove(id);
        this._timeoutIds.clear();
        for (const name of KEYBINDING_NAMES)
            Main.wm.removeKeybinding(name);
        for (const [obj, id] of this._signals)
            obj.disconnect(id);
        this._signals = [];
        this._floating.clear();
        this._order = [];
        this._wsState.clear();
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

    _connect(obj, signal, callback) {
        this._signals.push([obj, obj.connect(signal, callback)]);
    }

    _trackWindow(win) {
        if (!win || this._order.includes(win))
            return;
        this._order.push(win);
        this._connect(win, 'unmanaged', () => {
            this._order = this._order.filter(w => w !== win);
            this._floating.delete(win.get_id());
            this._tileActiveWorkspace();
        });
        this._connect(win, 'notify::minimized', () => {
            this._tileWindowTarget(win);
        });
        this._connect(win, 'workspace-changed', () => {
            this._tileActiveWorkspace();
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
            if (this._floating.has(w.get_id()))
                return false;
            if (w.get_monitor() !== monIdx)
                return false;
            return w.located_on_workspace(ws);
        });
    }

    _tileWindowTarget(win) {
        if (!win)
            return;
        const ws = win.get_workspace() ?? global.workspace_manager.get_active_workspace();
        this._tileWorkspaceMonitor(ws, win.get_monitor());
    }

    _tileActiveWorkspace() {
        const ws = global.workspace_manager.get_active_workspace();
        const count = Main.layoutManager.monitors.length;
        for (let m = 0; m < count; m++)
            this._tileWorkspaceMonitor(ws, m);
    }

    _tileWorkspaceMonitor(ws, monIdx) {
        if (this._paused || !ws || monIdx < 0)
            return;
        const wins = this._tiledWindowsFor(ws, monIdx);
        if (wins.length === 0)
            return;
        const st = this._stateFor(ws.index(), monIdx);
        if (st.dragSplitMaster && wins.length <= 2) {
            st.masterCount = 1;
            st.dragSplitMaster = false;
        }
        const area = ws.get_work_area_for_monitor(monIdx);
        const rects = computeTesseraLayout(
            {x: area.x, y: area.y, width: area.width, height: area.height},
            wins.length,
            {
                innerGap: this._settings.get_int('inner-gap'),
                outerGap: this._settings.get_int('outer-gap'),
                masterRatio: st.masterRatio,
                masterCount: st.masterCount,
                orientation: ORIENTATIONS[st.orientationIdx],
                monocle: st.monocle,
                stackSplits: st.stackSplits,
            }
        );

        for (let i = 0; i < wins.length; i++) {
            const win = wins[i];
            const r = rects[i];
            if (typeof win.is_maximized === 'function') {
                if (win.is_maximized())
                    win.unmaximize();
            } else if (win.get_maximized() !== 0) {
                win.unmaximize(Meta.MaximizeFlags.BOTH);
            }
            win.move_resize_frame(true, r.x, r.y, r.width, r.height);
        }
    }

    _onGrabOpEnd(win) {
        if (this._paused || !this._isManageable(win) || this._floating.has(win.get_id()))
            return;
        const ws = win.get_workspace();
        const monIdx = win.get_monitor();
        const wins = this._tiledWindowsFor(ws, monIdx);
        if (wins.length < 2) {
            this._tileWorkspaceMonitor(ws, monIdx);
            return;
        }
        const idx = wins.indexOf(win);
        if (idx === -1)
            return;

        const st = this._stateFor(ws.index(), monIdx);
        const inner = this._settings.get_int('inner-gap');
        const outer = this._settings.get_int('outer-gap');
        const area = ws.get_work_area_for_monitor(monIdx);
        const orient = ORIENTATIONS[st.orientationIdx];
        const rects = computeTesseraLayout(
            {x: area.x, y: area.y, width: area.width, height: area.height},
            wins.length,
            {
                innerGap: inner,
                outerGap: outer,
                masterRatio: st.masterRatio,
                masterCount: st.masterCount,
                orientation: orient,
                monocle: st.monocle,
                stackSplits: st.stackSplits,
            }
        );
        const oldR = rects[idx];
        const cur = win.get_frame_rect();

        if (Math.abs(cur.width - oldR.width) >= 3 || Math.abs(cur.height - oldR.height) >= 3) {
            const usable = insetRect(area, outer);
            const part = partitionMasterStack(st.masterCount, wins.length);
            const isMaster = part.masters.includes(idx);
            if (part.stack.length > 0) {
                const availP = orient === 'MasterLeft' || orient === 'MasterRight'
                    ? Math.max(2, usable.width - inner)
                    : Math.max(2, usable.height - inner);
                const actP = orient === 'MasterLeft' || orient === 'MasterRight' ? cur.width : cur.height;
                const newMasterPx = isMaster ? actP : availP - actP;
                st.masterRatio = clamp(newMasterPx / availP, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
            }
            this._tileWorkspaceMonitor(ws, monIdx);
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
                        this._tileWorkspaceMonitor(ws, monIdx);
                        return;
                    }
                }
                if (posA !== -1 && posB !== -1)
                    [this._order[posA], this._order[posB]] = [this._order[posB], this._order[posA]];
                break;
            }
        }
        this._tileWorkspaceMonitor(ws, monIdx);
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
            const area = ws.get_work_area_for_monitor(monIdx);
            const rects = computeTesseraLayout(
                {x: area.x, y: area.y, width: area.width, height: area.height},
                wins.length,
                {
                    innerGap: this._settings.get_int('inner-gap'),
                    outerGap: this._settings.get_int('outer-gap'),
                    masterRatio: st.masterRatio,
                    masterCount: st.masterCount,
                    orientation: ORIENTATIONS[st.orientationIdx],
                    monocle: false,
                    stackSplits: st.stackSplits,
                }
            );
            targetIdx = findNeighborIndex(rects, idx, dir);
        }
        if (targetIdx === -1)
            return;

        if (isMove) {
            const a = this._order.indexOf(wins[idx]);
            const b = this._order.indexOf(wins[targetIdx]);
            if (a !== -1 && b !== -1)
                [this._order[a], this._order[b]] = [this._order[b], this._order[a]];
            this._tileWorkspaceMonitor(ws, monIdx);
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
            this._tileWorkspaceMonitor(ws, monIdx);
            win.activate(global.get_current_time());
        }
    }

    _rotateLayout() {
        const ws = global.workspace_manager.get_active_workspace();
        const monIdx = global.display.get_current_monitor();
        const st = this._stateFor(ws.index(), monIdx);
        st.orientationIdx = (st.orientationIdx + 1) % ORIENTATIONS.length;
        this._tileWorkspaceMonitor(ws, monIdx);
    }

    _toggleMonocle() {
        const ws = global.workspace_manager.get_active_workspace();
        const monIdx = global.display.get_current_monitor();
        const st = this._stateFor(ws.index(), monIdx);
        st.monocle = !st.monocle;
        this._tileWorkspaceMonitor(ws, monIdx);
    }

    _resizeMaster(sign) {
        const ws = global.workspace_manager.get_active_workspace();
        const monIdx = global.display.get_current_monitor();
        const st = this._stateFor(ws.index(), monIdx);
        const step = this._settings.get_double('resize-step');
        st.masterRatio = clamp(st.masterRatio + sign * step, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
        this._tileWorkspaceMonitor(ws, monIdx);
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
        this._tileWindowTarget(win);
    }
}
