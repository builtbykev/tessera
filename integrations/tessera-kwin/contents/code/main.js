// Tessera for KDE Plasma 6 (KWin Wayland)
// Security-first Master-Stack + Dwindle tiling script.
// Zero root privileges, zero network ports, zero shell execution, zero keylogger hooks.
// Licensed under MIT OR Apache-2.0.

var MIN_MASTER_RATIO = 0.15;
var MAX_MASTER_RATIO = 0.85;
var MIN_SPLIT_RATIO = 0.15;
var MAX_SPLIT_RATIO = 0.85;
var ORIENTATIONS = ["MasterLeft", "MasterTop", "MasterRight", "MasterBottom"];

function clamp(v, lo, hi) {
    return Math.max(lo, Math.min(hi, v));
}

function insetRect(rect, gap) {
    var g = Math.max(0, Math.round(gap));
    var maxX = Math.floor(Math.max(0, rect.width - 1) / 2);
    var maxY = Math.floor(Math.max(0, rect.height - 1) / 2);
    var ix = clamp(g, 0, maxX);
    var iy = clamp(g, 0, maxY);
    return {
        x: rect.x + ix,
        y: rect.y + iy,
        width: Math.max(1, rect.width - 2 * ix),
        height: Math.max(1, rect.height - 2 * iy)
    };
}

// Mirrors Tessera Core `partition_master_stack`:
// - 1..6 windows: [0] is Master, [1..] fills Stack (W5 splits W4, W6 splits W3 into a 2x2 grid).
// - 7+ windows: index 6 splits Master horizontally without moving W2..W6,
//   and indices 7+ balance fairly inside the second half of Master.
function partitionMasterStack(baseMasterCount, total) {
    if (total <= 0) {
        return { masters: [], stack: [] };
    }
    if (baseMasterCount === 1 && total >= 7) {
        var masters = [0];
        for (var i = 6; i < total; i++) {
            masters.push(i);
        }
        return { masters: masters, stack: [1, 2, 3, 4, 5] };
    }
    var m = clamp(baseMasterCount, 1, total);
    var ms = [];
    var ss = [];
    for (var j = 0; j < m; j++) ms.push(j);
    for (var k = m; k < total; k++) ss.push(k);
    return { masters: ms, stack: ss };
}

function splitPair(area, gap, splitTopBottom, ratio) {
    var r = isFinite(ratio) ? clamp(ratio, MIN_SPLIT_RATIO, MAX_SPLIT_RATIO) : 0.5;
    if (splitTopBottom) {
        var effGap = clamp(Math.max(0, gap), 0, Math.max(0, area.height - 2));
        var avail = Math.max(2, area.height - effGap);
        var firstH = clamp(Math.round(avail * r), 1, avail - 1);
        var secondH = Math.max(1, avail - firstH);
        return [
            { x: area.x, y: area.y, width: area.width, height: firstH },
            { x: area.x, y: area.y + firstH + effGap, width: area.width, height: secondH }
        ];
    } else {
        var effGapX = clamp(Math.max(0, gap), 0, Math.max(0, area.width - 2));
        var availX = Math.max(2, area.width - effGapX);
        var firstW = clamp(Math.round(availX * r), 1, availX - 1);
        var secondW = Math.max(1, availX - firstW);
        return [
            { x: area.x, y: area.y, width: firstW, height: area.height },
            { x: area.x + firstW + effGapX, y: area.y, width: secondW, height: area.height }
        ];
    }
}

function splitBalanced(area, count, gap, splitTopBottom, splits, nodeIdx, out) {
    if (count <= 0) return;
    if (count === 1) {
        out.push(area);
        return;
    }
    var mid = Math.floor(count / 2);
    var defaultRatio = mid / count;
    var r = (splits && splits.length > nodeIdx && isFinite(splits[nodeIdx]) && splits[nodeIdx] > 0)
        ? clamp(splits[nodeIdx], MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
        : defaultRatio;
    var pair = splitPair(area, gap, splitTopBottom, r);
    splitBalanced(pair[0], mid, gap, !splitTopBottom, splits, nodeIdx * 2 + 1, out);
    splitBalanced(pair[1], count - mid, gap, !splitTopBottom, splits, nodeIdx * 2 + 2, out);
}

function splitDwindle(area, count, gap, splitTopBottom, splits, out) {
    if (count <= 0) return;
    if (count === 1) {
        out.push(area);
        return;
    }
    var ratio = (splits && splits.length > 0 && isFinite(splits[0])) ? splits[0] : 0.5;
    var pair = splitPair(area, gap, splitTopBottom, ratio);
    out.push(pair[0]);
    var nextSplits = (splits && splits.length > 1) ? splits.slice(1) : [];
    splitDwindle(pair[1], count - 1, gap, !splitTopBottom, nextSplits, out);
}

function computeTesseraLayout(workArea, count, params) {
    if (count <= 0 || workArea.width <= 0 || workArea.height <= 0) {
        return [];
    }
    var inner = Math.max(0, Math.round(params.innerGap || 0));
    var outer = Math.max(0, Math.round(params.outerGap || 0));
    var usable = insetRect(workArea, outer);

    if (params.monocle || count === 1) {
        var mono = [];
        for (var m = 0; m < count; m++) {
            mono.push({ x: usable.x, y: usable.y, width: usable.width, height: usable.height });
        }
        return mono;
    }

    var orientation = params.orientation || "MasterLeft";
    var ratio = isFinite(params.masterRatio)
        ? clamp(params.masterRatio, MIN_MASTER_RATIO, MAX_MASTER_RATIO)
        : 0.55;
    var part = partitionMasterStack(params.masterCount || 1, count);

    var splitTopBottom = (orientation === "MasterLeft" || orientation === "MasterRight");
    var masterArea, stackArea;

    if (part.stack.length === 0) {
        var allRects = [];
        splitDwindle(usable, count, inner, splitTopBottom, [], allRects);
        return allRects;
    }

    var primaryPair;
    if (orientation === "MasterLeft") {
        primaryPair = splitPair(usable, inner, false, ratio);
        masterArea = primaryPair[0];
        stackArea = primaryPair[1];
    } else if (orientation === "MasterRight") {
        primaryPair = splitPair(usable, inner, false, 1.0 - ratio);
        stackArea = primaryPair[0];
        masterArea = primaryPair[1];
    } else if (orientation === "MasterTop") {
        primaryPair = splitPair(usable, inner, true, ratio);
        masterArea = primaryPair[0];
        stackArea = primaryPair[1];
    } else {
        primaryPair = splitPair(usable, inner, true, 1.0 - ratio);
        stackArea = primaryPair[0];
        masterArea = primaryPair[1];
    }

    var masterRects = [];
    var mSplits = params.masterSplits || [];
    if (part.masters.length >= 3 && (params.masterCount || 1) === 1) {
        // Keep hero Master (W1) at mSplits[0] (default 50%); balance overflow windows (W7..W14+)
        // with heap-indexed splits (root tail = 1, children = 2*i+1 / 2*i+2).
        var heroR = (mSplits.length > 0 && isFinite(mSplits[0]) && mSplits[0] > 0)
            ? clamp(mSplits[0], MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
            : 0.5;
        var mPair = splitPair(masterArea, inner, splitTopBottom, heroR);
        masterRects.push(mPair[0]);
        splitBalanced(mPair[1], part.masters.length - 1, inner, !splitTopBottom, mSplits, 1, masterRects);
    } else {
        var heroSlice = (mSplits.length > 0 && isFinite(mSplits[0]) && mSplits[0] > 0) ? [mSplits[0]] : [];
        splitDwindle(masterArea, part.masters.length, inner, splitTopBottom, heroSlice, masterRects);
    }

    var stackRects = [];
    if (part.stack.length === 5) {
        // Symmetric 5-window stack: W2 top/leading, below it [W3 / W6] | [W4 / W5]
        var sSplits = params.stackSplits || [];
        var r0 = (sSplits.length > 0 && isFinite(sSplits[0])) ? sSplits[0] : 0.5;
        var r1 = (sSplits.length > 1 && isFinite(sSplits[1])) ? sSplits[1] : 0.5;
        var r2 = (sSplits.length > 2 && isFinite(sSplits[2])) ? sSplits[2] : 0.5;
        var r3 = (sSplits.length > 3 && isFinite(sSplits[3])) ? sSplits[3] : 0.5;
        var outerS = splitPair(stackArea, inner, splitTopBottom, r0);
        var colsS = splitPair(outerS[1], inner, !splitTopBottom, r1);
        var colA = splitPair(colsS[0], inner, splitTopBottom, r3);
        var colB = splitPair(colsS[1], inner, splitTopBottom, r2);
        stackRects = [outerS[0], colA[0], colB[0], colB[1], colA[1]];
    } else {
        splitDwindle(stackArea, part.stack.length, inner, splitTopBottom, params.stackSplits || [], stackRects);
    }

    var out = new Array(count);
    for (var i = 0; i < part.masters.length; i++) {
        out[part.masters[i]] = masterRects[i];
    }
    for (var j = 0; j < part.stack.length; j++) {
        out[part.stack[j]] = stackRects[j];
    }
    return out;
}

function intervalOverlap(a0, a1, b0, b1) {
    return Math.max(0, Math.min(a1, b1) - Math.max(a0, b0));
}

function findNeighborIndex(rects, fromIdx, dir) {
    if (fromIdx < 0 || fromIdx >= rects.length) return -1;
    var src = rects[fromIdx];
    var sx = src.x * 2 + src.width;
    var sy = src.y * 2 + src.height;
    var bestIdx = -1;
    var bestScore = null;

    for (var i = 0; i < rects.length; i++) {
        if (i === fromIdx) continue;
        var c = rects[i];
        var cx = c.x * 2 + c.width;
        var cy = c.y * 2 + c.height;
        var inDir = false, pGap = 0, pDist = 0, sOverlap = 0, sDist = 0;

        if (dir === "left") {
            inDir = cx < sx;
            pGap = Math.max(0, src.x - (c.x + c.width));
            pDist = sx - cx;
            sOverlap = intervalOverlap(src.y, src.y + src.height, c.y, c.y + c.height);
            sDist = Math.abs(sy - cy);
        } else if (dir === "right") {
            inDir = cx > sx;
            pGap = Math.max(0, c.x - (src.x + src.width));
            pDist = cx - sx;
            sOverlap = intervalOverlap(src.y, src.y + src.height, c.y, c.y + c.height);
            sDist = Math.abs(sy - cy);
        } else if (dir === "up") {
            inDir = cy < sy;
            pGap = Math.max(0, src.y - (c.y + c.height));
            pDist = sy - cy;
            sOverlap = intervalOverlap(src.x, src.x + src.width, c.x, c.x + c.width);
            sDist = Math.abs(sx - cx);
        } else if (dir === "down") {
            inDir = cy > sy;
            pGap = Math.max(0, c.y - (src.y + src.height));
            pDist = cy - sy;
            sOverlap = intervalOverlap(src.x, src.x + src.width, c.x, c.x + c.width);
            sDist = Math.abs(sx - cx);
        }

        if (!inDir) continue;
        var score = [sOverlap <= 0 ? 1 : 0, pGap, sDist, pDist];
        if (bestScore === null || compareScores(score, bestScore) < 0) {
            bestScore = score;
            bestIdx = i;
        }
    }
    return bestIdx;
}

function compareScores(a, b) {
    for (var i = 0; i < a.length; i++) {
        if (a[i] !== b[i]) return a[i] - b[i];
    }
    return 0;
}

// =========================================================================
// KWin 6 Runtime (skipped automatically when loaded under Node.js for tests)
// =========================================================================
if (typeof workspace !== "undefined") {
    (function () {
        var config = {
            innerGap: readConfig("innerGap", 8),
            outerGap: readConfig("outerGap", 8),
            masterRatio: clamp(readConfig("masterRatioPercent", 55) / 100.0, MIN_MASTER_RATIO, MAX_MASTER_RATIO),
            resizeStep: clamp(readConfig("resizeStepPercent", 2.5) / 100.0, 0.01, 0.40),
            ignoreClasses: String(readConfig("ignoreClasses", "plasmashell,krunner,kscreenlocker_greet,org.kde.polkit-kde-authentication-agent-1,yakuake"))
                .split(",")
                .map(function (s) { return s.trim().toLowerCase(); })
                .filter(function (s) { return s.length > 0; })
        };

        var paused = false;
        var tilingNow = false;
        var floatingIds = {};
        var grabStart = {};       // key: winId -> { width, height } at interactiveMoveResizeStarted
        var workspaceStates = {}; // key: outputName + "|" + desktopId
        var knownWindows = [];    // ordered list of KWin Window objects

        function winId(w) {
            return String(w.internalId);
        }

        function wsKey(output, desktop) {
            var outName = output ? String(output.name) : "default";
            var deskId = desktop ? String(desktop.id) : "default";
            return outName + "|" + deskId;
        }

        function getState(output, desktop) {
            var key = wsKey(output, desktop);
            if (!workspaceStates[key]) {
                workspaceStates[key] = {
                    orientationIdx: 0,
                    monocle: false,
                    masterRatio: config.masterRatio,
                    masterCount: 1,
                    dragSplitMaster: false,
                    stackSplits: [],
                    masterSplits: [],
                    lastMasterLen: 0,
                    lastStackLen: 0
                };
            }
            return workspaceStates[key];
        }

        function pruneWorkspaceStates() {
            var validOut = {};
            var screens = workspace.screens || [];
            for (var si = 0; si < screens.length; si++) {
                if (screens[si]) validOut[String(screens[si].name)] = true;
            }
            var validDesk = {};
            var desks = workspace.desktops || [];
            for (var di = 0; di < desks.length; di++) {
                if (desks[di]) validDesk[String(desks[di].id)] = true;
            }
            var keys = Object.keys(workspaceStates);
            for (var ki = 0; ki < keys.length; ki++) {
                var parts = keys[ki].split("|");
                var outOk = screens.length === 0 || validOut[parts[0]];
                var deskOk = desks.length === 0 || validDesk[parts[1]];
                if (!outOk || !deskOk) {
                    delete workspaceStates[keys[ki]];
                }
            }
        }

        function findKnownIndex(target) {
            if (!target) return -1;
            var tid = winId(target);
            for (var i = 0; i < knownWindows.length; i++) {
                if (knownWindows[i] && winId(knownWindows[i]) === tid) return i;
            }
            return -1;
        }

        function isOnCurrentActivity(w) {
            if (!w.activities || w.activities.length === 0) return true;
            var cur = workspace.currentActivity;
            if (!cur) return true;
            return w.activities.indexOf(cur) !== -1;
        }

        function isManageable(w) {
            if (!w || w.deleted || !w.normalWindow) return false;
            if (w.hidden || w.skipTaskbar || w.skipPager || w.skipSwitcher) return false;
            if (w.specialWindow || w.popupWindow || w.dialog || w.splash || w.utility) return false;
            if (w.dock || w.desktopWindow || w.toolbar || w.notification || w.criticalNotification) return false;
            if (w.minimized || w.fullScreen || !w.moveable || !w.resizeable) return false;
            if (!isOnCurrentActivity(w)) return false;
            var cls = String(w.resourceClass || "").toLowerCase();
            if (cls && config.ignoreClasses.indexOf(cls) !== -1) return false;
            return true;
        }

        function isOnDesktop(w, desktop) {
            if (w.onAllDesktops) return true;
            if (!desktop || !w.desktops) return false;
            for (var i = 0; i < w.desktops.length; i++) {
                if (w.desktops[i] && w.desktops[i].id === desktop.id) return true;
            }
            return false;
        }

        function tiledWindowsFor(output, desktop) {
            // Prune any closed/deleted ghost handles left behind before tiling
            knownWindows = knownWindows.filter(function (x) { return x && !x.deleted; });
            var out = [];
            for (var i = 0; i < knownWindows.length; i++) {
                var w = knownWindows[i];
                if (!isManageable(w)) continue;
                if (floatingIds[winId(w)]) continue;
                if (output && (!w.output || w.output.name !== output.name)) continue;
                if (!isOnDesktop(w, desktop)) continue;
                out.push(w);
            }
            return out;
        }

        function tileOutput(output, desktop) {
            if (paused || tilingNow || !output || !desktop) return;
            tilingNow = true;
            try {
                var wins = tiledWindowsFor(output, desktop);
                if (wins.length === 0) return;
                var st = getState(output, desktop);
                if (st.dragSplitMaster && wins.length <= 2) {
                    st.masterCount = 1;
                    st.dragSplitMaster = false;
                    st.stackSplits = [];
                }
                var partCur = partitionMasterStack(st.masterCount, wins.length);
                var curMasterLen = partCur.masters.length;
                var curStackLen = partCur.stack.length;
                if (st.lastMasterLen !== curMasterLen) {
                    st.masterSplits = [];
                    st.lastMasterLen = curMasterLen;
                }
                if (st.lastStackLen !== curStackLen) {
                    st.stackSplits = [];
                    st.lastStackLen = curStackLen;
                }
                var area = workspace.clientArea(KWin.MaximizeArea, output, desktop);
                if (!area || area.width <= 0 || area.height <= 0) return;
                var rects = computeTesseraLayout(
                    { x: area.x, y: area.y, width: area.width, height: area.height },
                    wins.length,
                    {
                        innerGap: config.innerGap,
                        outerGap: config.outerGap,
                        masterRatio: st.masterRatio,
                        masterCount: st.masterCount,
                        orientation: ORIENTATIONS[st.orientationIdx],
                        monocle: st.monocle,
                        stackSplits: st.stackSplits,
                        masterSplits: st.masterSplits
                    }
                );
                if (rects.length !== wins.length) return;
                for (var i = 0; i < wins.length; i++) {
                    var w = wins[i];
                    var r = rects[i];
                    if (typeof w.setMaximize === "function") {
                        w.setMaximize(false, false);
                    }
                    w.frameGeometry = {
                        x: Math.round(r.x),
                        y: Math.round(r.y),
                        width: Math.round(r.width),
                        height: Math.round(r.height)
                    };
                }
            } finally {
                tilingNow = false;
            }
        }

        function tileActive() {
            tileOutput(workspace.activeScreen, workspace.currentDesktop);
        }

        function tileAllScreens() {
            var screens = workspace.screens || [workspace.activeScreen];
            var desktop = workspace.currentDesktop;
            for (var i = 0; i < screens.length; i++) {
                tileOutput(screens[i], desktop);
            }
        }

        function registerWindow(w) {
            if (!w) return;
            var id = winId(w);
            for (var i = 0; i < knownWindows.length; i++) {
                if (winId(knownWindows[i]) === id) return;
            }
            knownWindows.push(w);
            function retileIfManageable() {
                if (!w || w.deleted || !isManageable(w)) return;
                tileOutput(w.output || workspace.activeScreen, workspace.currentDesktop);
            }
            function retileAllIfAlive() {
                if (!w || w.deleted) return;
                tileAllScreens();
            }
            if (w.readyForPaintingChanged) {
                w.readyForPaintingChanged.connect(retileIfManageable);
            }
            if (w.maximizedChanged) {
                w.maximizedChanged.connect(retileIfManageable);
            }
            if (w.normalWindowChanged) {
                w.normalWindowChanged.connect(retileIfManageable);
            }
            if (w.moveableChanged) {
                w.moveableChanged.connect(retileIfManageable);
            }
            if (w.resizeableChanged) {
                w.resizeableChanged.connect(retileIfManageable);
            }
            if (w.minimizedChanged) {
                w.minimizedChanged.connect(function () { if (!w || w.deleted) return; tileOutput(w.output || workspace.activeScreen, workspace.currentDesktop); });
            }
            if (w.fullScreenChanged) {
                w.fullScreenChanged.connect(function () { if (!w || w.deleted) return; tileOutput(w.output || workspace.activeScreen, workspace.currentDesktop); });
            }
            if (w.hiddenChanged) {
                w.hiddenChanged.connect(function () { if (!w || w.deleted) return; tileOutput(w.output || workspace.activeScreen, workspace.currentDesktop); });
            }
            if (w.skipTaskbarChanged) {
                w.skipTaskbarChanged.connect(function () { if (!w || w.deleted) return; tileOutput(w.output || workspace.activeScreen, workspace.currentDesktop); });
            }
            if (w.activitiesChanged) {
                w.activitiesChanged.connect(retileAllIfAlive);
            }
            if (w.desktopsChanged) {
                w.desktopsChanged.connect(retileAllIfAlive);
            }
            if (w.closed) {
                w.closed.connect(function () { unregisterWindow(w); });
            }
            if (w.outputChanged) {
                w.outputChanged.connect(retileAllIfAlive);
            }
            if (w.interactiveMoveResizeStarted) {
                w.interactiveMoveResizeStarted.connect(function () {
                    var g = w.frameGeometry;
                    if (g) {
                        grabStart[winId(w)] = {
                            x: g.x,
                            y: g.y,
                            width: g.width,
                            height: g.height,
                            outputName: w.output ? String(w.output.name) : null
                        };
                    }
                });
            }
            if (w.interactiveMoveResizeFinished) {
                w.interactiveMoveResizeFinished.connect(function () {
                    handleMoveResizeEnd(w);
                });
            }
        }

        function resetWorkspaceState(st) {
            st.masterRatio = config.masterRatio;
            st.masterCount = 1;
            st.dragSplitMaster = false;
            st.stackSplits = [];
            st.masterSplits = [];
            st.lastMasterLen = 0;
            st.lastStackLen = 0;
        }

        function collectBalancedMasterNodes(indices, rects, inner, splitTb, nodeIdx, splits, targetWinIdx, oldRect, out) {
            if (indices.length <= 1) return;
            var mid = Math.floor(indices.length / 2);
            var left = indices.slice(0, mid);
            var right = indices.slice(mid);
            var allRects = indices.map(function (i) { return rects[i]; });
            var leftRects = left.map(function (i) { return rects[i]; });
            var rightRects = right.map(function (i) { return rects[i]; });
            var avail = rectGroupSpan(allRects, splitTb, inner);
            var curR = (splits && splits.length > nodeIdx && isFinite(splits[nodeIdx]) && splits[nodeIdx] > 0)
                ? splits[nodeIdx]
                : (mid / indices.length);
            if (left.indexOf(targetWinIdx) !== -1) {
                var maxEnd = -Infinity;
                for (var a = 0; a < leftRects.length; a++) {
                    var ae = splitTb ? (leftRects[a].y + leftRects[a].height) : (leftRects[a].x + leftRects[a].width);
                    if (ae > maxEnd) maxEnd = ae;
                }
                var myEnd = splitTb ? (oldRect.y + oldRect.height) : (oldRect.x + oldRect.width);
                if (Math.abs(myEnd - maxEnd) <= 2) {
                    out.push({ nodeIdx: nodeIdx, axisTb: splitTb, avail: avail, curR: curR, trailing: true });
                }
                collectBalancedMasterNodes(left, rects, inner, !splitTb, nodeIdx * 2 + 1, splits, targetWinIdx, oldRect, out);
            } else if (right.indexOf(targetWinIdx) !== -1) {
                var minStart = Infinity;
                for (var b = 0; b < rightRects.length; b++) {
                    var bs = splitTb ? rightRects[b].y : rightRects[b].x;
                    if (bs < minStart) minStart = bs;
                }
                var myStart = splitTb ? oldRect.y : oldRect.x;
                if (Math.abs(myStart - minStart) <= 2) {
                    out.push({ nodeIdx: nodeIdx, axisTb: splitTb, avail: avail, curR: curR, trailing: false });
                }
                collectBalancedMasterNodes(right, rects, inner, !splitTb, nodeIdx * 2 + 2, splits, targetWinIdx, oldRect, out);
            }
        }

        function applyMasterTreeResize(st, orient, inner, rects, masterIndices, mPos, oldRect, actual) {
            var firstTb = (orient === "MasterLeft" || orient === "MasterRight");
            if (!st.masterSplits) st.masterSplits = [];
            var allRects = masterIndices.map(function (i) { return rects[i]; });
            var avail = rectGroupSpan(allRects, firstTb, inner);
            var heroR = (st.masterSplits.length > 0 && isFinite(st.masterSplits[0]) && st.masterSplits[0] > 0)
                ? st.masterSplits[0]
                : 0.5;
            var nodes = [];
            if (mPos === 0) {
                nodes.push({ nodeIdx: 0, axisTb: firstTb, avail: avail, curR: heroR, trailing: true });
            } else {
                var minTail = Infinity;
                for (var k = 1; k < allRects.length; k++) {
                    var s = firstTb ? allRects[k].y : allRects[k].x;
                    if (s < minTail) minTail = s;
                }
                var myStart = firstTb ? oldRect.y : oldRect.x;
                if (Math.abs(myStart - minTail) <= 2) {
                    nodes.push({ nodeIdx: 0, axisTb: firstTb, avail: avail, curR: heroR, trailing: false });
                }
                if (masterIndices.length >= 3) {
                    collectBalancedMasterNodes(masterIndices.slice(1), rects, inner, !firstTb, 1, st.masterSplits, masterIndices[mPos], oldRect, nodes);
                }
            }
            var changed = false;
            for (var n = 0; n < nodes.length; n++) {
                var nd = nodes[n];
                var deltas = rectEdgeDelta(oldRect, actual, nd.axisTb, nd.trailing);
                if (Math.abs(deltas.d) < 4 || Math.abs(deltas.ld) < 4) continue;
                var signedDelta = nd.trailing ? deltas.d : -deltas.d;
                var next = nd.curR + (signedDelta / nd.avail);
                if (!isFinite(next)) continue;
                while (st.masterSplits.length <= nd.nodeIdx) {
                    st.masterSplits.push(0.0);
                }
                st.masterSplits[nd.nodeIdx] = clamp(next, MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
                changed = true;
            }
            return changed;
        }

        function ensureStackSplits(st, stackLen) {
            var needed = Math.max(0, stackLen - 1);
            if (!st.stackSplits || st.stackSplits.length !== needed) {
                st.stackSplits = [];
                for (var i = 0; i < needed; i++) {
                    st.stackSplits.push(0.5);
                }
            }
        }

        function rectGroupSpan(rects, alongTb, inner) {
            var lo = Infinity;
            var hi = -Infinity;
            for (var i = 0; i < rects.length; i++) {
                var r = rects[i];
                var s = alongTb ? r.y : r.x;
                var e = alongTb ? (r.y + r.height) : (r.x + r.width);
                if (s < lo) lo = s;
                if (e > hi) hi = e;
            }
            return Math.max(2, hi - lo - inner);
        }

        function rectEdgeDelta(oldRect, actual, alongTb, trailing) {
            if (alongTb) {
                return {
                    d: trailing ? ((actual.y + actual.height) - (oldRect.y + oldRect.height)) : (oldRect.y - actual.y),
                    ld: actual.height - oldRect.height
                };
            }
            return {
                d: trailing ? ((actual.x + actual.width) - (oldRect.x + oldRect.width)) : (oldRect.x - actual.x),
                ld: actual.width - oldRect.width
            };
        }

        function updateStackSplit(st, stackLen, splitIdx, deltas, avail, fromLen) {
            if (Math.abs(deltas.d) < 4 || Math.abs(deltas.ld) < 4) return false;
            ensureStackSplits(st, stackLen);
            var ratio = (fromLen !== null)
                ? (fromLen / avail)
                : (st.stackSplits[splitIdx] - (deltas.d / avail));
            if (!isFinite(ratio)) return false;
            st.stackSplits[splitIdx] = clamp(ratio, MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
            return true;
        }

        function applySymmetric5StackResize(st, orient, inner, rects, stackIndices, stackIdx, oldRect, actual) {
            var tb = (orient === "MasterLeft" || orient === "MasterRight");
            var r0 = rects[stackIndices[0]];
            var r1 = rects[stackIndices[1]];
            var r2 = rects[stackIndices[2]];
            var r3 = rects[stackIndices[3]];
            var r4 = rects[stackIndices[4]];
            var fullMain = rectGroupSpan([r0, r1, r2, r3, r4], tb, inner);
            var gridCross = rectGroupSpan([r1, r2, r3, r4], !tb, inner);
            var leadingMain = rectGroupSpan([r1, r4], tb, inner);
            var trailingMain = rectGroupSpan([r2, r3], tb, inner);
            var actMain = tb ? actual.height : actual.width;
            var actCross = tb ? actual.width : actual.height;
            var changed = false;

            if (stackIdx >= 0 && stackIdx <= 2) {
                var t0 = (stackIdx === 0);
                changed = updateStackSplit(st, 5, 0, rectEdgeDelta(oldRect, actual, tb, t0), fullMain, t0 ? actMain : null) || changed;
            }
            if (stackIdx >= 1 && stackIdx <= 4) {
                var t1 = (stackIdx === 1 || stackIdx === 4);
                changed = updateStackSplit(st, 5, 1, rectEdgeDelta(oldRect, actual, !tb, t1), gridCross, t1 ? actCross : null) || changed;
            }
            if (stackIdx === 2) {
                changed = updateStackSplit(st, 5, 2, rectEdgeDelta(oldRect, actual, tb, true), trailingMain, actMain) || changed;
            } else if (stackIdx === 3) {
                changed = updateStackSplit(st, 5, 2, rectEdgeDelta(oldRect, actual, tb, false), trailingMain, null) || changed;
            } else if (stackIdx === 1) {
                changed = updateStackSplit(st, 5, 3, rectEdgeDelta(oldRect, actual, tb, true), leadingMain, actMain) || changed;
            } else if (stackIdx === 4) {
                changed = updateStackSplit(st, 5, 3, rectEdgeDelta(oldRect, actual, tb, false), leadingMain, null) || changed;
            }
            return changed;
        }

        function applyDwindleStackResize(st, orient, inner, rects, stackIndices, stackIdx, oldRect, actual) {
            var count = stackIndices.length;
            var firstTb = (orient === "MasterLeft" || orient === "MasterRight");
            var changed = false;
            var spanAt = function (depth) {
                var tb = (depth % 2 === 0) ? firstTb : !firstTb;
                var list = [];
                for (var k = depth; k < count; k++) list.push(rects[stackIndices[k]]);
                return rectGroupSpan(list, tb, inner);
            };
            if (stackIdx + 1 < count) {
                var tbEnd = (stackIdx % 2 === 0) ? firstTb : !firstTb;
                var actLen = tbEnd ? actual.height : actual.width;
                changed = updateStackSplit(st, count, stackIdx, rectEdgeDelta(oldRect, actual, tbEnd, true), spanAt(stackIdx), actLen) || changed;
            }
            if (stackIdx > 0) {
                var parent = stackIdx - 1;
                var tbStart = (parent % 2 === 0) ? firstTb : !firstTb;
                changed = updateStackSplit(st, count, parent, rectEdgeDelta(oldRect, actual, tbStart, false), spanAt(parent), null) || changed;
            }
            return changed;
        }

        function unregisterWindow(w) {
            if (!w) return;
            var id = winId(w);
            var wasKnown = findKnownIndex(w) !== -1;
            delete floatingIds[id];
            delete grabStart[id];
            if (!wasKnown) return;
            knownWindows = knownWindows.filter(function (x) { return x && !x.deleted && winId(x) !== id; });
            var out = w.output || workspace.activeScreen;
            var desks = (w.desktops && w.desktops.length > 0) ? w.desktops : [workspace.currentDesktop];
            for (var di = 0; di < desks.length; di++) {
                var desk = desks[di];
                if (!desk) continue;
                var st = getState(out, desk);
                var remaining = tiledWindowsFor(out, desk).length;
                if (remaining === 0) {
                    resetWorkspaceState(st);
                } else if (st.dragSplitMaster && remaining <= 2) {
                    st.masterCount = 1;
                    st.dragSplitMaster = false;
                    st.stackSplits = [];
                }
                tileOutput(out, desk);
            }
        }

        function handleMoveResizeEnd(w) {
            if (!w || w.deleted) return;
            var id = winId(w);
            var startSize = grabStart[id];
            delete grabStart[id];
            if (paused || !isManageable(w) || floatingIds[id]) return;
            var output = w.output || workspace.activeScreen;
            var desktop = workspace.currentDesktop;
            if (startSize && startSize.outputName && w.output && String(w.output.name) !== startSize.outputName) {
                tileAllScreens();
                return;
            }
            var wins = tiledWindowsFor(output, desktop);
            if (wins.length < 2) {
                tileOutput(output, desktop);
                return;
            }
            var st = getState(output, desktop);
            var area = workspace.clientArea(KWin.MaximizeArea, output, desktop);
            if (!area || area.width <= 0 || area.height <= 0) return;
            var params = {
                innerGap: config.innerGap,
                outerGap: config.outerGap,
                masterRatio: st.masterRatio,
                masterCount: st.masterCount,
                orientation: ORIENTATIONS[st.orientationIdx],
                monocle: st.monocle,
                stackSplits: st.stackSplits,
                masterSplits: st.masterSplits
            };
            var rects = computeTesseraLayout(
                { x: area.x, y: area.y, width: area.width, height: area.height },
                wins.length,
                params
            );
            if (rects.length !== wins.length) return;
            var idx = -1;
            for (var i = 0; i < wins.length; i++) {
                if (winId(wins[i]) === id) { idx = i; break; }
            }
            if (idx === -1) return;

            var oldR = rects[idx];
            var refR = startSize ? startSize : oldR;
            var cur = w.frameGeometry;
            if (!cur || !oldR) return;
            var dw = Math.abs(cur.width - refR.width);
            var dh = Math.abs(cur.height - refR.height);

            // Resize: compare against pre-drag geometry (refR) so terminal font-cell rounding
            // never triggers a false Master<->Stack resize or shifts unrelated borders.
            if (dw >= 4 || dh >= 4) {
                var usable = insetRect(area, config.outerGap);
                var orient = ORIENTATIONS[st.orientationIdx];
                var part = partitionMasterStack(st.masterCount, wins.length);
                var isMaster = part.masters.indexOf(idx) !== -1;
                var stackIdx = part.stack.indexOf(idx);
                if (part.stack.length > 0) {
                    var sharedMoved = false;
                    var isHoriz = (orient === "MasterLeft" || orient === "MasterRight");
                    var effGap = clamp(config.innerGap, 0, Math.max(0, (isHoriz ? usable.width : usable.height) - 2));
                    var availP = Math.max(2, (isHoriz ? usable.width : usable.height) - effGap);
                    var newMasterPx = 0;

                    var primaryDominant = isHoriz ? (dw > dh) : (dh > dw);
                    var stackCanMoveMaster = false;
                    var groupIndices = isMaster ? part.masters : part.stack;
                    var minEdge = Infinity;
                    var maxEdge = -Infinity;
                    for (var g = 0; g < groupIndices.length; g++) {
                        var gr = rects[groupIndices[g]];
                        var gs = isHoriz ? gr.x : gr.y;
                        var ge = isHoriz ? (gr.x + gr.width) : (gr.y + gr.height);
                        if (gs < minEdge) minEdge = gs;
                        if (ge > maxEdge) maxEdge = ge;
                    }
                    var touchesDivider = false;
                    if (orient === "MasterLeft") {
                        touchesDivider = isMaster
                            ? (Math.abs((oldR.x + oldR.width) - maxEdge) <= 2)
                            : (Math.abs(oldR.x - minEdge) <= 2);
                    } else if (orient === "MasterRight") {
                        touchesDivider = isMaster
                            ? (Math.abs(oldR.x - minEdge) <= 2)
                            : (Math.abs((oldR.x + oldR.width) - maxEdge) <= 2);
                    } else if (orient === "MasterTop") {
                        touchesDivider = isMaster
                            ? (Math.abs((oldR.y + oldR.height) - maxEdge) <= 2)
                            : (Math.abs(oldR.y - minEdge) <= 2);
                    } else {
                        touchesDivider = isMaster
                            ? (Math.abs(oldR.y - minEdge) <= 2)
                            : (Math.abs((oldR.y + oldR.height) - maxEdge) <= 2);
                    }

                    var masterMulti = part.masters.length >= 2;
                    var strictMasterGuard = isMaster && !masterMulti;

                    if (orient === "MasterLeft") {
                        sharedMoved = touchesDivider && (strictMasterGuard
                            ? (Math.abs((cur.x + cur.width) - (refR.x + refR.width)) >= 4 && dw >= 4)
                            : (isMaster
                                ? (Math.abs((cur.x + cur.width) - (refR.x + refR.width)) >= 4
                                    && Math.abs(cur.x - refR.x) < 4 && dw >= 4 && primaryDominant)
                                : (Math.abs(cur.x - refR.x) >= 4
                                    && Math.abs((cur.x + cur.width) - (refR.x + refR.width)) < 4
                                    && dw >= 4 && primaryDominant)));
                        stackCanMoveMaster = !isMaster && sharedMoved;
                        newMasterPx = isMaster
                            ? ((cur.x + cur.width) - usable.x)
                            : (cur.x - usable.x - effGap);
                    } else if (orient === "MasterRight") {
                        sharedMoved = touchesDivider && (strictMasterGuard
                            ? (Math.abs(cur.x - refR.x) >= 4 && dw >= 4)
                            : (isMaster
                                ? (Math.abs(cur.x - refR.x) >= 4
                                    && Math.abs((cur.x + cur.width) - (refR.x + refR.width)) < 4
                                    && dw >= 4 && primaryDominant)
                                : (Math.abs((cur.x + cur.width) - (refR.x + refR.width)) >= 4
                                    && Math.abs(cur.x - refR.x) < 4
                                    && dw >= 4 && primaryDominant)));
                        stackCanMoveMaster = !isMaster && sharedMoved;
                        newMasterPx = isMaster
                            ? ((usable.x + usable.width) - cur.x)
                            : ((usable.x + usable.width) - (cur.x + cur.width) - effGap);
                    } else if (orient === "MasterTop") {
                        sharedMoved = touchesDivider && (strictMasterGuard
                            ? (Math.abs((cur.y + cur.height) - (refR.y + refR.height)) >= 4 && dh >= 4)
                            : (isMaster
                                ? (Math.abs((cur.y + cur.height) - (refR.y + refR.height)) >= 4
                                    && Math.abs(cur.y - refR.y) < 4 && dh >= 4 && primaryDominant)
                                : (Math.abs(cur.y - refR.y) >= 4
                                    && Math.abs((cur.y + cur.height) - (refR.y + refR.height)) < 4
                                    && dh >= 4 && primaryDominant)));
                        stackCanMoveMaster = !isMaster && sharedMoved;
                        newMasterPx = isMaster
                            ? ((cur.y + cur.height) - usable.y)
                            : (cur.y - usable.y - effGap);
                    } else {
                        sharedMoved = touchesDivider && (strictMasterGuard
                            ? (Math.abs(cur.y - refR.y) >= 4 && dh >= 4)
                            : (isMaster
                                ? (Math.abs(cur.y - refR.y) >= 4
                                    && Math.abs((cur.y + cur.height) - (refR.y + refR.height)) < 4
                                    && dh >= 4 && primaryDominant)
                                : (Math.abs((cur.y + cur.height) - (refR.y + refR.height)) >= 4
                                    && Math.abs(cur.y - refR.y) < 4
                                    && dh >= 4 && primaryDominant)));
                        stackCanMoveMaster = !isMaster && sharedMoved;
                        newMasterPx = isMaster
                            ? ((usable.y + usable.height) - cur.y)
                            : ((usable.y + usable.height) - (cur.y + cur.height) - effGap);
                    }

                    if (sharedMoved) {
                        st.masterRatio = clamp(newMasterPx / availP, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
                    }
                    if (!stackCanMoveMaster && !sharedMoved) {
                        if (stackIdx !== -1 && part.stack.length === 5) {
                            applySymmetric5StackResize(st, orient, config.innerGap, rects, part.stack, stackIdx, refR, cur);
                        } else if (stackIdx !== -1 && part.stack.length >= 2) {
                            applyDwindleStackResize(st, orient, config.innerGap, rects, part.stack, stackIdx, refR, cur);
                        } else if (isMaster && part.masters.length >= 2) {
                            var mPos = part.masters.indexOf(idx);
                            if (mPos !== -1) {
                                applyMasterTreeResize(st, orient, config.innerGap, rects, part.masters, mPos, refR, cur);
                            }
                        }
                    }
                }
                tileOutput(output, desktop);
                return;
            }

            // Drag-and-drop reposition onto another window (or split Master top/bottom 30%)
            var cursor = workspace.cursorPos || { x: cur.x + cur.width / 2, y: cur.y + cur.height / 2 };
            for (var j = 0; j < wins.length; j++) {
                if (j === idx) continue;
                var tr = rects[j];
                if (cursor.x >= tr.x && cursor.x < tr.x + tr.width && cursor.y >= tr.y && cursor.y < tr.y + tr.height) {
                    var posA = findKnownIndex(w);
                    var posB = findKnownIndex(wins[j]);
                    if (posA === -1 || posB === -1) return;
                    var orientDrop = ORIENTATIONS[st.orientationIdx];
                    var partDrop = partitionMasterStack(st.masterCount, wins.length);
                    if (wins.length >= 3 && partDrop.masters.length === 1 && j === 0 && idx >= 1) {
                        var rel = (orientDrop === "MasterLeft" || orientDrop === "MasterRight")
                            ? (cursor.y - tr.y) : (cursor.x - tr.x);
                        var span = (orientDrop === "MasterLeft" || orientDrop === "MasterRight")
                            ? tr.height : tr.width;
                        var zone = span * 0.3;
                        if (rel >= span - zone) {
                            knownWindows.splice(posA, 1);
                            knownWindows.splice(posB + (posA < posB ? 0 : 1), 0, w);
                            st.masterCount = 2;
                            st.dragSplitMaster = true;
                            tileOutput(output, desktop);
                            return;
                        } else if (rel < zone) {
                            knownWindows.splice(posA, 1);
                            knownWindows.splice(posB - (posA < posB ? 1 : 0), 0, w);
                            st.masterCount = 2;
                            st.dragSplitMaster = true;
                            tileOutput(output, desktop);
                            return;
                        }
                    }
                    if (posA !== -1 && posB !== -1) {
                        var tmp = knownWindows[posA];
                        knownWindows[posA] = knownWindows[posB];
                        knownWindows[posB] = tmp;
                    }
                    break;
                }
            }
            tileOutput(output, desktop);
        }

        function focusOrMove(dir, isMove) {
            if (paused) return;
            var active = workspace.activeWindow;
            if (!active || !isManageable(active)) return;
            var output = active.output || workspace.activeScreen;
            var desktop = workspace.currentDesktop;
            var wins = tiledWindowsFor(output, desktop);
            if (wins.length < 2) return;

            var st = getState(output, desktop);
            var idx = -1;
            var aid = winId(active);
            for (var i = 0; i < wins.length; i++) {
                if (winId(wins[i]) === aid) { idx = i; break; }
            }
            if (idx === -1) return;

            var targetIdx = -1;
            if (st.monocle) {
                var step = (dir === "right" || dir === "down") ? 1 : -1;
                targetIdx = (idx + step + wins.length) % wins.length;
            } else {
                var area = workspace.clientArea(KWin.MaximizeArea, output, desktop);
                var rects = computeTesseraLayout(
                    { x: area.x, y: area.y, width: area.width, height: area.height },
                    wins.length,
                    {
                        innerGap: config.innerGap,
                        outerGap: config.outerGap,
                        masterRatio: st.masterRatio,
                        masterCount: st.masterCount,
                        orientation: ORIENTATIONS[st.orientationIdx],
                        monocle: false,
                        stackSplits: st.stackSplits,
                        masterSplits: st.masterSplits
                    }
                );
                targetIdx = findNeighborIndex(rects, idx, dir);
            }
            if (targetIdx === -1) return;

            if (isMove) {
                var posA = findKnownIndex(wins[idx]);
                var posB = findKnownIndex(wins[targetIdx]);
                if (posA !== -1 && posB !== -1) {
                    var tmp = knownWindows[posA];
                    knownWindows[posA] = knownWindows[posB];
                    knownWindows[posB] = tmp;
                }
                tileOutput(output, desktop);
                workspace.activeWindow = active;
            } else {
                workspace.activeWindow = wins[targetIdx];
            }
        }

        function swapWithMaster() {
            if (paused) return;
            var active = workspace.activeWindow;
            if (!active || !isManageable(active)) return;
            var output = active.output || workspace.activeScreen;
            var wins = tiledWindowsFor(output, workspace.currentDesktop);
            if (wins.length < 2) return;
            var idx = -1;
            var activeId = winId(active);
            for (var wi = 0; wi < wins.length; wi++) {
                if (winId(wins[wi]) === activeId) { idx = wi; break; }
            }
            if (idx === -1) return;
            var target = (idx === 0) ? wins[1] : wins[0];
            var posA = findKnownIndex(active);
            var posB = findKnownIndex(target);
            if (posA !== -1 && posB !== -1) {
                var tmp = knownWindows[posA];
                knownWindows[posA] = knownWindows[posB];
                knownWindows[posB] = tmp;
                tileOutput(output, workspace.currentDesktop);
                workspace.activeWindow = active;
            }
        }

        // Initial enumeration
        var initial = workspace.windowList();
        for (var i = 0; i < initial.length; i++) {
            registerWindow(initial[i]);
        }
        tileAllScreens();

        // Event hooks
        workspace.windowAdded.connect(function (w) {
            if (!w) return;
            registerWindow(w);
            if (isManageable(w)) {
                tileOutput(w.output || workspace.activeScreen, workspace.currentDesktop);
            }
        });
        workspace.windowRemoved.connect(unregisterWindow);
        workspace.currentDesktopChanged.connect(tileAllScreens);
        if (workspace.desktopsChanged) {
            workspace.desktopsChanged.connect(pruneWorkspaceStates);
        }
        if (workspace.screensChanged) {
            workspace.screensChanged.connect(function () {
                pruneWorkspaceStates();
                tileAllScreens();
            });
        }
        if (workspace.currentActivityChanged) {
            workspace.currentActivityChanged.connect(tileAllScreens);
        }
        if (workspace.virtualScreenGeometryChanged) {
            workspace.virtualScreenGeometryChanged.connect(tileAllScreens);
        }

        // Shortcuts (configurable in System Settings -> Shortcuts -> KWin)
        registerShortcut("Tessera: Focus Left", "Tessera: Focus left window", "Alt+H", function () { focusOrMove("left", false); });
        registerShortcut("Tessera: Focus Down", "Tessera: Focus lower window", "Alt+J", function () { focusOrMove("down", false); });
        registerShortcut("Tessera: Focus Up", "Tessera: Focus upper window", "Alt+K", function () { focusOrMove("up", false); });
        registerShortcut("Tessera: Focus Right", "Tessera: Focus right window", "Alt+L", function () { focusOrMove("right", false); });

        registerShortcut("Tessera: Move Left", "Tessera: Swap with left window", "Alt+Shift+H", function () { focusOrMove("left", true); });
        registerShortcut("Tessera: Move Down", "Tessera: Swap with lower window", "Alt+Shift+J", function () { focusOrMove("down", true); });
        registerShortcut("Tessera: Move Up", "Tessera: Swap with upper window", "Alt+Shift+K", function () { focusOrMove("up", true); });
        registerShortcut("Tessera: Move Right", "Tessera: Swap with right window", "Alt+Shift+L", function () { focusOrMove("right", true); });

        registerShortcut("Tessera: Swap with Master", "Tessera: Swap focused window with Master", "Alt+Return", swapWithMaster);
        registerShortcut("Tessera: Rotate Layout", "Tessera: Rotate Master-Stack 90° clockwise", "Alt+R", function () {
            if (paused) return;
            var st = getState(workspace.activeScreen, workspace.currentDesktop);
            st.orientationIdx = (st.orientationIdx + 1) % ORIENTATIONS.length;
            tileActive();
        });
        registerShortcut("Tessera: Toggle Monocle", "Tessera: Toggle Monocle mode", "Alt+M", function () {
            if (paused) return;
            var st = getState(workspace.activeScreen, workspace.currentDesktop);
            st.monocle = !st.monocle;
            tileActive();
        });
        registerShortcut("Tessera: Shrink Master", "Tessera: Shrink Master area", "Alt+.", function () {
            if (paused) return;
            var st = getState(workspace.activeScreen, workspace.currentDesktop);
            st.masterRatio = clamp(st.masterRatio - config.resizeStep, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
            tileActive();
        });
        registerShortcut("Tessera: Grow Master", "Tessera: Grow Master area", "Alt+-", function () {
            if (paused) return;
            var st = getState(workspace.activeScreen, workspace.currentDesktop);
            st.masterRatio = clamp(st.masterRatio + config.resizeStep, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
            tileActive();
        });
        registerShortcut("Tessera: Toggle Floating", "Tessera: Toggle floating for focused window", "Alt+Shift+F", function () {
            var w = workspace.activeWindow;
            if (!w || !isManageable(w)) return;
            var id = winId(w);
            if (floatingIds[id]) {
                delete floatingIds[id];
            } else {
                floatingIds[id] = true;
            }
            tileOutput(w.output, workspace.currentDesktop);
        });
        registerShortcut("Tessera: Toggle Pause", "Tessera: Pause or resume tiling", "Alt+Shift+P", function () {
            paused = !paused;
            if (!paused) tileAllScreens();
        });
        registerShortcut("Tessera: Retile Active Screen", "Tessera: Re-apply layout on active screen", "Alt+Shift+R", function () {
            tileAllScreens();
        });

        function moveToDesktopAndFollow(deskIdx) {
            var w = workspace.activeWindow;
            if (!w || !isManageable(w)) return;
            var desktops = workspace.desktops || [];
            if (deskIdx < 0 || deskIdx >= desktops.length) return;
            var target = desktops[deskIdx];
            if (!target) return;
            var out = w.output || workspace.activeScreen;
            var prev = workspace.currentDesktop;
            w.desktops = [target];
            if (prev && prev.id !== target.id) {
                var prevSt = getState(out, prev);
                var prevRemaining = tiledWindowsFor(out, prev).length;
                if (prevRemaining === 0) {
                    resetWorkspaceState(prevSt);
                } else {
                    tileOutput(out, prev);
                }
            }
            workspace.currentDesktop = target;
            workspace.activeWindow = w;
            tileOutput(out, target);
        }

        function registerMoveToDesktop(deskIdx) {
            var num = deskIdx + 1;
            registerShortcut(
                "Tessera: Move to Desktop " + num + " (Follow)",
                "Tessera: Move focused window to Desktop " + num + " and follow",
                "Alt+Shift+" + num,
                function () { moveToDesktopAndFollow(deskIdx); }
            );
        }
        for (var d = 0; d < 4; d++) {
            registerMoveToDesktop(d);
        }
    })();
}

// CommonJS export for automated unit tests (Node.js)
if (typeof module !== "undefined" && module.exports) {
    module.exports = {
        partitionMasterStack: partitionMasterStack,
        computeTesseraLayout: computeTesseraLayout,
        findNeighborIndex: findNeighborIndex,
        ORIENTATIONS: ORIENTATIONS
    };
}
