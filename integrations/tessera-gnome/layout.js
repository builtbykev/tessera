// Pure ESM layout engine for Tessera GNOME Shell extension (zero dependencies).
// Mirrors tessera-core: Master-Stack + Dwindle (6+ auto-splits Master without moving existing tiles).

export const MIN_MASTER_RATIO = 0.15;
export const MAX_MASTER_RATIO = 0.85;
export const MIN_SPLIT_RATIO = 0.15;
export const MAX_SPLIT_RATIO = 0.85;
export const ORIENTATIONS = ['MasterLeft', 'MasterTop', 'MasterRight', 'MasterBottom'];

export function clamp(v, lo, hi) {
    return Math.max(lo, Math.min(hi, v));
}

export function insetRect(rect, gap) {
    const g = Math.max(0, Math.round(gap));
    const maxX = Math.floor(Math.max(0, rect.width - 1) / 2);
    const maxY = Math.floor(Math.max(0, rect.height - 1) / 2);
    const ix = clamp(g, 0, maxX);
    const iy = clamp(g, 0, maxY);
    return {
        x: rect.x + ix,
        y: rect.y + iy,
        width: Math.max(1, rect.width - 2 * ix),
        height: Math.max(1, rect.height - 2 * iy),
    };
}

export function fitRectInArea(target, actual, workArea, outerGap) {
    const usable = insetRect(workArea, outerGap);
    const w = Math.max(1, actual?.width ?? target.width);
    const h = Math.max(1, actual?.height ?? target.height);
    const maxX = Math.max(usable.x, usable.x + usable.width - w);
    const maxY = Math.max(usable.y, usable.y + usable.height - h);
    return {
        x: clamp(target.x, usable.x, maxX),
        y: clamp(target.y, usable.y, maxY),
    };
}

function groupMinPrimary(indices, sizeOf, gap, splitTopBottom, isHorizontal, balanced) {
    if (indices.length === 0)
        return 0;
    if (indices.length === 1)
        return sizeOf(indices[0]);
    const sameAxis = splitTopBottom !== isHorizontal;
    if (balanced) {
        const mid = Math.floor(indices.length / 2);
        const a = groupMinPrimary(indices.slice(0, mid), sizeOf, gap, !splitTopBottom, isHorizontal, true);
        const b = groupMinPrimary(indices.slice(mid), sizeOf, gap, !splitTopBottom, isHorizontal, true);
        return sameAxis ? (a + (a > 0 && b > 0 ? gap : 0) + b) : Math.max(a, b);
    }
    const first = sizeOf(indices[0]);
    const rest = groupMinPrimary(indices.slice(1), sizeOf, gap, !splitTopBottom, isHorizontal, false);
    return sameAxis ? (first + (first > 0 && rest > 0 ? gap : 0) + rest) : Math.max(first, rest);
}

export function adjustMasterRatioForMinSizes(usable, innerGap, orientation, masterRatio, count, minSizes, masterCount = 1) {
    if (count < 2 || !minSizes || minSizes.length === 0)
        return masterRatio;
    const part = partitionMasterStack(masterCount, count);
    if (part.stack.length === 0)
        return masterRatio;

    const isHorizontal = orientation === 'MasterLeft' || orientation === 'MasterRight';
    const gap = Math.max(0, Math.round(innerGap));
    const avail = Math.max(2, (isHorizontal ? usable.width : usable.height) - gap);
    const splitTopBottom = isHorizontal;
    const sizeOf = idx => {
        const s = minSizes[idx];
        if (!s)
            return 0;
        const v = isHorizontal ? s.w : s.h;
        return Number.isFinite(v) && v > 0 ? Math.round(v) : 0;
    };

    let masterMin = 0;
    if (part.masters.length >= 3 && masterCount === 1) {
        const hero = sizeOf(part.masters[0]);
        const tail = groupMinPrimary(part.masters.slice(1), sizeOf, gap, !splitTopBottom, isHorizontal, true);
        masterMin = Math.max(hero, tail);
    } else {
        masterMin = groupMinPrimary(part.masters, sizeOf, gap, splitTopBottom, isHorizontal, false);
    }

    let stackMin = 0;
    if (part.stack.length === 5) {
        const s0 = sizeOf(part.stack[0]);
        const colA = Math.max(sizeOf(part.stack[1]), sizeOf(part.stack[4]));
        const colB = Math.max(sizeOf(part.stack[2]), sizeOf(part.stack[3]));
        const row1 = colA + (colA > 0 && colB > 0 ? gap : 0) + colB;
        stackMin = Math.max(s0, row1);
    } else {
        stackMin = groupMinPrimary(part.stack, sizeOf, gap, splitTopBottom, isHorizontal, false);
    }

    if (masterMin === 0 && stackMin === 0)
        return masterRatio;

    const curRatio = Number.isFinite(masterRatio)
        ? clamp(masterRatio, MIN_MASTER_RATIO, MAX_MASTER_RATIO)
        : 0.55;
    let newMasterPx = avail * curRatio;
    const curStackPx = avail - newMasterPx;

    if (masterMin + stackMin > avail) {
        if (masterMin > 0 && stackMin > 0)
            newMasterPx = avail * (masterMin / (masterMin + stackMin));
        else if (masterMin > 0)
            newMasterPx = avail;
        else
            newMasterPx = 0;
    } else if (stackMin > 0 && curStackPx < stackMin) {
        newMasterPx = avail - stackMin;
    } else if (masterMin > 0 && newMasterPx < masterMin) {
        newMasterPx = masterMin;
    } else {
        return curRatio;
    }

    return clamp(newMasterPx / avail, MIN_MASTER_RATIO, MAX_MASTER_RATIO);
}

export function partitionMasterStack(baseMasterCount, total) {
    if (total <= 0)
        return {masters: [], stack: []};
    if (baseMasterCount === 1 && total >= 7) {
        const masters = [0];
        for (let i = 6; i < total; i++)
            masters.push(i);
        return {masters, stack: [1, 2, 3, 4, 5]};
    }
    const m = clamp(baseMasterCount, 1, total);
    const masters = [];
    const stack = [];
    for (let i = 0; i < m; i++)
        masters.push(i);
    for (let i = m; i < total; i++)
        stack.push(i);
    return {masters, stack};
}

function splitPair(area, gap, splitTopBottom, ratio) {
    const r = Number.isFinite(ratio) ? clamp(ratio, MIN_SPLIT_RATIO, MAX_SPLIT_RATIO) : 0.5;
    if (splitTopBottom) {
        const effGap = clamp(Math.max(0, gap), 0, Math.max(0, area.height - 2));
        const avail = Math.max(2, area.height - effGap);
        const firstH = clamp(Math.round(avail * r), 1, avail - 1);
        const secondH = Math.max(1, avail - firstH);
        return [
            {x: area.x, y: area.y, width: area.width, height: firstH},
            {x: area.x, y: area.y + firstH + effGap, width: area.width, height: secondH},
        ];
    }
    const effGapX = clamp(Math.max(0, gap), 0, Math.max(0, area.width - 2));
    const availX = Math.max(2, area.width - effGapX);
    const firstW = clamp(Math.round(availX * r), 1, availX - 1);
    const secondW = Math.max(1, availX - firstW);
    return [
        {x: area.x, y: area.y, width: firstW, height: area.height},
        {x: area.x + firstW + effGapX, y: area.y, width: secondW, height: area.height},
    ];
}

function splitBalanced(area, count, gap, splitTopBottom, splits, nodeIdx, out) {
    if (count <= 0)
        return;
    if (count === 1) {
        out.push(area);
        return;
    }
    const mid = Math.floor(count / 2);
    const defaultRatio = mid / count;
    const r = splits && splits.length > nodeIdx && Number.isFinite(splits[nodeIdx]) && splits[nodeIdx] > 0
        ? clamp(splits[nodeIdx], MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
        : defaultRatio;
    const [first, second] = splitPair(area, gap, splitTopBottom, r);
    splitBalanced(first, mid, gap, !splitTopBottom, splits, nodeIdx * 2 + 1, out);
    splitBalanced(second, count - mid, gap, !splitTopBottom, splits, nodeIdx * 2 + 2, out);
}

function splitDwindle(area, count, gap, splitTopBottom, splits, out) {
    if (count <= 0)
        return;
    if (count === 1) {
        out.push(area);
        return;
    }
    const ratio = splits && splits.length > 0 && Number.isFinite(splits[0]) ? splits[0] : 0.5;
    const [first, rest] = splitPair(area, gap, splitTopBottom, ratio);
    out.push(first);
    splitDwindle(rest, count - 1, gap, !splitTopBottom, splits?.slice(1) ?? [], out);
}

export function computeTesseraLayout(workArea, count, params) {
    if (count <= 0 || workArea.width <= 0 || workArea.height <= 0)
        return [];
    const inner = Math.max(0, Math.round(params.innerGap ?? 0));
    const outer = Math.max(0, Math.round(params.outerGap ?? 0));
    const usable = insetRect(workArea, outer);

    if (params.monocle || count === 1)
        return Array.from({length: count}, () => ({...usable}));

    const orientation = params.orientation ?? 'MasterLeft';
    const ratio = Number.isFinite(params.masterRatio)
        ? clamp(params.masterRatio, MIN_MASTER_RATIO, MAX_MASTER_RATIO)
        : 0.55;
    const part = partitionMasterStack(params.masterCount ?? 1, count);
    const splitTopBottom = orientation === 'MasterLeft' || orientation === 'MasterRight';

    if (part.stack.length === 0) {
        const all = [];
        splitDwindle(usable, count, inner, splitTopBottom, [], all);
        return all;
    }

    let masterArea;
    let stackArea;
    if (orientation === 'MasterLeft') {
        [masterArea, stackArea] = splitPair(usable, inner, false, ratio);
    } else if (orientation === 'MasterRight') {
        [stackArea, masterArea] = splitPair(usable, inner, false, 1.0 - ratio);
    } else if (orientation === 'MasterTop') {
        [masterArea, stackArea] = splitPair(usable, inner, true, ratio);
    } else {
        [stackArea, masterArea] = splitPair(usable, inner, true, 1.0 - ratio);
    }

    const masterRects = [];
    const mSplits = params.masterSplits ?? [];
    if (part.masters.length >= 3 && (params.masterCount ?? 1) === 1) {
        // Keep hero Master (W1) at mSplits[0] (default 50%); balance overflow windows (W7..W14+)
        // with heap-indexed splits (root tail = 1, children = 2*i+1 / 2*i+2).
        const heroR = mSplits.length > 0 && Number.isFinite(mSplits[0]) && mSplits[0] > 0
            ? clamp(mSplits[0], MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
            : 0.5;
        const [hero, tail] = splitPair(masterArea, inner, splitTopBottom, heroR);
        masterRects.push(hero);
        splitBalanced(tail, part.masters.length - 1, inner, !splitTopBottom, mSplits, 1, masterRects);
    } else {
        const heroSlice = mSplits.length > 0 && Number.isFinite(mSplits[0]) && mSplits[0] > 0 ? [mSplits[0]] : [];
        splitDwindle(masterArea, part.masters.length, inner, splitTopBottom, heroSlice, masterRects);
    }

    let stackRects = [];
    if (part.stack.length === 5) {
        // Symmetric 5-window stack: W2 top/leading, below it [W3 / W6] | [W4 / W5]
        const sSplits = params.stackSplits ?? [];
        const r0 = Number.isFinite(sSplits[0]) ? sSplits[0] : 0.5;
        const r1 = Number.isFinite(sSplits[1]) ? sSplits[1] : 0.5;
        const r2 = Number.isFinite(sSplits[2]) ? sSplits[2] : 0.5;
        const r3 = Number.isFinite(sSplits[3]) ? sSplits[3] : 0.5;
        const [outer0, outer1] = splitPair(stackArea, inner, splitTopBottom, r0);
        const [col0, col1] = splitPair(outer1, inner, !splitTopBottom, r1);
        const [colA0, colA1] = splitPair(col0, inner, splitTopBottom, r3);
        const [colB0, colB1] = splitPair(col1, inner, splitTopBottom, r2);
        stackRects = [outer0, colA0, colB0, colB1, colA1];
    } else {
        splitDwindle(stackArea, part.stack.length, inner, splitTopBottom, params.stackSplits ?? [], stackRects);
    }

    const out = new Array(count);
    part.masters.forEach((idx, i) => {
        out[idx] = masterRects[i];
    });
    part.stack.forEach((idx, i) => {
        out[idx] = stackRects[i];
    });
    return out;
}

function intervalOverlap(a0, a1, b0, b1) {
    return Math.max(0, Math.min(a1, b1) - Math.max(a0, b0));
}

function compareScores(a, b) {
    for (let i = 0; i < a.length; i++) {
        if (a[i] !== b[i])
            return a[i] - b[i];
    }
    return 0;
}

export function findNeighborIndex(rects, fromIdx, dir) {
    if (fromIdx < 0 || fromIdx >= rects.length)
        return -1;
    const src = rects[fromIdx];
    const sx = src.x * 2 + src.width;
    const sy = src.y * 2 + src.height;
    let bestIdx = -1;
    let bestScore = null;

    for (let i = 0; i < rects.length; i++) {
        if (i === fromIdx)
            continue;
        const c = rects[i];
        const cx = c.x * 2 + c.width;
        const cy = c.y * 2 + c.height;
        let inDir = false;
        let pGap = 0;
        let pDist = 0;
        let sOverlap = 0;
        let sDist = 0;

        if (dir === 'left') {
            inDir = cx < sx;
            pGap = Math.max(0, src.x - (c.x + c.width));
            pDist = sx - cx;
            sOverlap = intervalOverlap(src.y, src.y + src.height, c.y, c.y + c.height);
            sDist = Math.abs(sy - cy);
        } else if (dir === 'right') {
            inDir = cx > sx;
            pGap = Math.max(0, c.x - (src.x + src.width));
            pDist = cx - sx;
            sOverlap = intervalOverlap(src.y, src.y + src.height, c.y, c.y + c.height);
            sDist = Math.abs(sy - cy);
        } else if (dir === 'up') {
            inDir = cy < sy;
            pGap = Math.max(0, src.y - (c.y + c.height));
            pDist = sy - cy;
            sOverlap = intervalOverlap(src.x, src.x + src.width, c.x, c.x + c.width);
            sDist = Math.abs(sx - cx);
        } else if (dir === 'down') {
            inDir = cy > sy;
            pGap = Math.max(0, c.y - (src.y + src.height));
            pDist = cy - sy;
            sOverlap = intervalOverlap(src.x, src.x + src.width, c.x, c.x + c.width);
            sDist = Math.abs(sx - cx);
        }

        if (!inDir)
            continue;
        const score = [sOverlap <= 0 ? 1 : 0, pGap, sDist, pDist];
        if (bestScore === null || compareScores(score, bestScore) < 0) {
            bestScore = score;
            bestIdx = i;
        }
    }
    return bestIdx;
}
