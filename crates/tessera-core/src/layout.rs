use crate::types::{Direction, LayoutMode, Orientation, Rect, WindowId, WindowPlacement};

/// Minimum allowed ratio for the master area.
pub const MIN_MASTER_RATIO: f32 = 0.15;
/// Maximum allowed ratio for the master area.
pub const MAX_MASTER_RATIO: f32 = 0.85;
/// Soft pixel floor preserved for unconstrained windows when redistributing space to
/// windows that enforce a Windows `WM_GETMINMAXINFO` minimum size.
const SOFT_MIN_FLEX_PX: i32 = 120;

/// Observed minimum size `(width, height)` enforced by an application window (0 = unconstrained).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MinSize {
    pub width: i32,
    pub height: i32,
}

/// Parameters controlling how a workspace's tiled windows are arranged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutParams {
    pub inner_gap: i32,
    pub outer_gap: i32,
    pub master_ratio: f32,
    pub master_count: usize,
    pub orientation: Orientation,
    pub mode: LayoutMode,
}

impl Default for LayoutParams {
    fn default() -> Self {
        Self {
            inner_gap: 8,
            outer_gap: 8,
            master_ratio: 0.55,
            master_count: 1,
            orientation: Orientation::MasterLeft,
            mode: LayoutMode::MasterStack,
        }
    }
}

/// Returns the usable inner rectangle after applying fixed `outer_gap` on all 4 sides.
pub fn usable_area(work_area: Rect, outer_gap: i32) -> Rect {
    inset_rect(work_area, outer_gap.max(0))
}

/// Computes deterministic, non-overlapping window rectangles for the given tiled windows.
///
/// Gaps are strictly fixed (`outer_gap` is always applied, no smart-gap removal).
pub fn compute_layout(
    work_area: Rect,
    windows: &[WindowId],
    params: LayoutParams,
) -> Vec<WindowPlacement> {
    compute_layout_weighted(work_area, windows, params, &[])
}

/// Computes deterministic, non-overlapping window rectangles with optional per-slot `stack_weights`.
///
/// If `stack_weights` does not match the stack count or contains non-positive/non-finite entries,
/// the stack falls back seamlessly to an equal split.
pub fn compute_layout_weighted(
    work_area: Rect,
    windows: &[WindowId],
    params: LayoutParams,
    stack_weights: &[f32],
) -> Vec<WindowPlacement> {
    compute_layout_constrained(work_area, windows, params, stack_weights, &[])
}

/// Partitions window indices into `(master_indices, stack_indices)` for a workspace.
///
/// With the default `base_master_count == 1`:
/// - 1..=6 windows: `[0]` is Master, `[1..]` fills Stack (`W5` splits `W4`; `W6` splits `W3`
///   horizontally to complete a symmetric 2x2 grid below `W2`).
/// - 7+ windows: **no existing window jumps sides!** Index `6` (7th window) splits Master
///   horizontally, and indices `7+` balance fairly inside the second half of Master.
///
/// When the user explicitly sets `base_master_count >= 2` (YAML or mouse drag-split), the first
/// `base_master_count` windows occupy Master contiguously.
pub(crate) fn partition_master_stack(
    base_master_count: usize,
    total_windows: usize,
) -> (Vec<usize>, Vec<usize>) {
    if total_windows == 0 {
        return (Vec::new(), Vec::new());
    }
    if base_master_count == 1 && total_windows >= 7 {
        let mut masters = vec![0];
        for idx in 6..total_windows {
            masters.push(idx);
        }
        let stack = vec![1, 2, 3, 4, 5];
        return (masters, stack);
    }
    let m = base_master_count.clamp(1, total_windows);
    ((0..m).collect(), (m..total_windows).collect())
}

/// Computes the effective master count for a workspace (matches [`partition_master_stack`]).
#[cfg(test)]
pub(crate) fn effective_master_count(base_master_count: usize, total_windows: usize) -> usize {
    partition_master_stack(base_master_count, total_windows)
        .0
        .len()
}

/// Minimum allowed ratio for an individual internal split inside a dwindle stack.
pub const MIN_STACK_SPLIT_RATIO: f32 = 0.15;
/// Maximum allowed ratio for an individual internal split inside a dwindle stack.
pub const MAX_STACK_SPLIT_RATIO: f32 = 0.85;

/// Computes deterministic, non-overlapping window rectangles with optional `stack_weights` and
/// per-window minimum size hints (`min_sizes`, aligned 1:1 with `windows`).
///
/// When an app enforces a hard Windows minimum size (e.g., Office apps via `WM_GETMINMAXINFO`),
/// Tessera safely borrows spare space from flexible neighboring tiles instead of overlapping
/// windows or pushing the bottom tile into the taskbar.
pub fn compute_layout_constrained(
    work_area: Rect,
    windows: &[WindowId],
    params: LayoutParams,
    stack_weights: &[f32],
    min_sizes: &[MinSize],
) -> Vec<WindowPlacement> {
    let splits = weights_to_splits(stack_weights);
    compute_layout_with_splits(work_area, windows, params, &splits, &[], min_sizes)
}

/// Converts legacy pairwise `stack_weights` into independent per-split ratios in `[0.15, 0.85]`.
fn weights_to_splits(weights: &[f32]) -> Vec<f32> {
    if weights.len() < 2 || !weights.iter().all(|w| w.is_finite() && *w > 0.0) {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(weights.len() - 1);
    for pair in weights.windows(2) {
        let sum = pair[0] + pair[1];
        let ratio = if sum.is_finite() && sum > 0.0 {
            pair[0] / sum
        } else {
            0.5
        };
        out.push(ratio.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO));
    }
    out
}

/// Computes layout using independent per-node `stack_splits` and `master_splits` ratios
/// (for 7+ windows, `master_splits` stores heap-indexed binary-tree ratios: `0` = hero `W1` vs
/// tail `W7+`, left/right children at `2*i + 1` / `2*i + 2`), so resizing any inner border in
/// `W7..W14+` never shifts `W1` or the Stack!
pub(crate) fn compute_layout_with_splits(
    work_area: Rect,
    windows: &[WindowId],
    params: LayoutParams,
    stack_splits: &[f32],
    master_splits: &[f32],
    min_sizes: &[MinSize],
) -> Vec<WindowPlacement> {
    if windows.is_empty() || !work_area.is_valid() {
        return Vec::new();
    }

    let outer = params.outer_gap.max(0);
    let inner = params.inner_gap.max(0);
    let usable = inset_rect(work_area, outer);

    if params.mode == LayoutMode::Monocle || windows.len() == 1 {
        return windows
            .iter()
            .map(|&id| WindowPlacement { id, rect: usable })
            .collect();
    }

    let n = windows.len();
    let (master_indices, stack_indices) = partition_master_stack(params.master_count, n);
    let ratio = if params.master_ratio.is_finite() {
        params
            .master_ratio
            .clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO)
    } else {
        0.55
    };
    let min_for = |idx: usize| -> MinSize { min_sizes.get(idx).copied().unwrap_or_default() };

    // If all windows belong to the master region, divide the full usable area among them.
    if stack_indices.is_empty() {
        let rects = match params.orientation {
            Orientation::MasterLeft | Orientation::MasterRight => {
                let mins: Vec<i32> = (0..n).map(|i| min_for(i).height).collect();
                split_vertical(usable, n, inner, &[], &mins)
            }
            Orientation::MasterTop | Orientation::MasterBottom => {
                let mins: Vec<i32> = (0..n).map(|i| min_for(i).width).collect();
                split_horizontal(usable, n, inner, &[], &mins)
            }
        };
        return windows
            .iter()
            .copied()
            .zip(rects)
            .map(|(id, rect)| WindowPlacement { id, rect })
            .collect();
    }

    let split_top_bottom = matches!(
        params.orientation,
        Orientation::MasterLeft | Orientation::MasterRight
    );
    let master_min_vec: Vec<MinSize> = master_indices.iter().map(|&i| min_for(i)).collect();
    let stack_min_vec: Vec<MinSize> = stack_indices.iter().map(|&i| min_for(i)).collect();
    let m_sub = master_region_min_size(
        &master_min_vec,
        inner,
        split_top_bottom,
        params.master_count,
    );
    let s_sub = stack_region_min_size(&stack_min_vec, inner, split_top_bottom);
    let (m_min_p, s_min_p) = if split_top_bottom {
        (m_sub.width, s_sub.width)
    } else {
        (m_sub.height, s_sub.height)
    };

    let (master_area, stack_area) =
        split_master_stack(usable, ratio, inner, params.orientation, m_min_p, s_min_p);

    let master_rects = layout_master_region(
        master_area,
        inner,
        split_top_bottom,
        params.master_count,
        master_splits,
        &master_min_vec,
    );

    let stack_rects = layout_stack_region(
        stack_area,
        inner,
        split_top_bottom,
        stack_splits,
        &stack_min_vec,
    );

    // Emit placements in the original `windows` slice order so callers can index by `windows`.
    let mut out = vec![
        WindowPlacement {
            id: WindowId(0),
            rect: usable
        };
        n
    ];
    for (&idx, rect) in master_indices.iter().zip(master_rects) {
        out[idx] = WindowPlacement {
            id: windows[idx],
            rect,
        };
    }
    for (&idx, rect) in stack_indices.iter().zip(stack_rects) {
        out[idx] = WindowPlacement {
            id: windows[idx],
            rect,
        };
    }
    out
}

fn split_ratio_or_half(splits: &[f32], idx: usize) -> f32 {
    splits
        .get(idx)
        .copied()
        .filter(|r| r.is_finite())
        .map_or(0.5, |r| {
            r.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO)
        })
}

fn add_min_gap(a: i32, b: i32, gap: i32) -> i32 {
    if a > 0 && b > 0 {
        a.saturating_add(b).saturating_add(gap.max(0))
    } else {
        a.max(b)
    }
}

fn combine_min_pair(a: MinSize, b: MinSize, gap: i32, split_top_bottom: bool) -> MinSize {
    if split_top_bottom {
        MinSize {
            width: a.width.max(b.width),
            height: add_min_gap(a.height, b.height, gap),
        }
    } else {
        MinSize {
            width: add_min_gap(a.width, b.width, gap),
            height: a.height.max(b.height),
        }
    }
}

/// Computes exact minimum size for the symmetric 2x2 grid `[W3/W6 | W4/W5]`.
fn symmetric_grid_min_size(grid: [MinSize; 4], gap: i32, split_top_bottom: bool) -> MinSize {
    let col_a = combine_min_pair(grid[0], grid[3], gap, split_top_bottom);
    let col_b = combine_min_pair(grid[1], grid[2], gap, split_top_bottom);
    combine_min_pair(col_a, col_b, gap, !split_top_bottom)
}

fn master_region_min_size(
    master_min_vec: &[MinSize],
    inner: i32,
    split_top_bottom: bool,
    master_count: usize,
) -> MinSize {
    if master_min_vec.len() >= 3 && master_count == 1 {
        let tail = subtree_min_size_balanced(&master_min_vec[1..], inner, !split_top_bottom);
        combine_min_pair(master_min_vec[0], tail, inner, split_top_bottom)
    } else {
        subtree_min_size(master_min_vec, inner, split_top_bottom)
    }
}

fn stack_region_min_size(stack_min_vec: &[MinSize], inner: i32, split_top_bottom: bool) -> MinSize {
    if stack_min_vec.len() == 5 {
        let tail = symmetric_grid_min_size(
            [
                stack_min_vec[1],
                stack_min_vec[2],
                stack_min_vec[3],
                stack_min_vec[4],
            ],
            inner,
            split_top_bottom,
        );
        combine_min_pair(stack_min_vec[0], tail, inner, split_top_bottom)
    } else {
        subtree_min_size(stack_min_vec, inner, split_top_bottom)
    }
}

fn layout_stack_region(
    stack_area: Rect,
    inner: i32,
    split_top_bottom: bool,
    stack_splits: &[f32],
    stack_min_vec: &[MinSize],
) -> Vec<Rect> {
    if stack_min_vec.len() == 5 {
        // Special symmetric 5-window stack: W2 top/leading, below it a clean 2x2 grid:
        // [W3 / W6] on the left and [W4 / W5] on the right (W6 splits W3 horizontally!).
        let tail_min = symmetric_grid_min_size(
            [
                stack_min_vec[1],
                stack_min_vec[2],
                stack_min_vec[3],
                stack_min_vec[4],
            ],
            inner,
            split_top_bottom,
        );
        let r0 = split_ratio_or_half(stack_splits, 0);
        let r1 = split_ratio_or_half(stack_splits, 1);
        let r2 = split_ratio_or_half(stack_splits, 2);
        let r3 = split_ratio_or_half(stack_splits, 3);
        let (outer_pair, col_a, col_b) = if split_top_bottom {
            let p = split_vertical(
                stack_area,
                2,
                inner,
                &[r0, 1.0 - r0],
                &[stack_min_vec[0].height, tail_min.height],
            );
            let cols = split_horizontal(
                p[1],
                2,
                inner,
                &[r1, 1.0 - r1],
                &[
                    stack_min_vec[1].width.max(stack_min_vec[4].width),
                    stack_min_vec[2].width.max(stack_min_vec[3].width),
                ],
            );
            let left = split_vertical(
                cols[0],
                2,
                inner,
                &[r3, 1.0 - r3],
                &[stack_min_vec[1].height, stack_min_vec[4].height],
            );
            let right = split_vertical(
                cols[1],
                2,
                inner,
                &[r2, 1.0 - r2],
                &[stack_min_vec[2].height, stack_min_vec[3].height],
            );
            (p, left, right)
        } else {
            let p = split_horizontal(
                stack_area,
                2,
                inner,
                &[r0, 1.0 - r0],
                &[stack_min_vec[0].width, tail_min.width],
            );
            let rows = split_vertical(
                p[1],
                2,
                inner,
                &[r1, 1.0 - r1],
                &[
                    stack_min_vec[1].height.max(stack_min_vec[4].height),
                    stack_min_vec[2].height.max(stack_min_vec[3].height),
                ],
            );
            let top = split_horizontal(
                rows[0],
                2,
                inner,
                &[r3, 1.0 - r3],
                &[stack_min_vec[1].width, stack_min_vec[4].width],
            );
            let bot = split_horizontal(
                rows[1],
                2,
                inner,
                &[r2, 1.0 - r2],
                &[stack_min_vec[2].width, stack_min_vec[3].width],
            );
            (p, top, bot)
        };
        return vec![outer_pair[0], col_a[0], col_b[0], col_b[1], col_a[1]];
    }

    let mut out = Vec::with_capacity(stack_min_vec.len());
    split_dwindle_stack(
        stack_area,
        inner,
        split_top_bottom,
        stack_splits,
        stack_min_vec,
        &mut out,
    );
    out
}

fn layout_master_region(
    master_area: Rect,
    inner: i32,
    split_top_bottom: bool,
    base_master_count: usize,
    master_splits: &[f32],
    master_min_vec: &[MinSize],
) -> Vec<Rect> {
    let mut out = Vec::with_capacity(master_min_vec.len());
    if master_min_vec.len() >= 3 && base_master_count == 1 {
        // Keep the original hero Master (index 0) at `master_splits[0]` (default 50%), and
        // balance all overflow windows (`W7, W8, ..., W14+`) with heap-indexed splits (`1..`).
        let tail_min = subtree_min_size_balanced(&master_min_vec[1..], inner, !split_top_bottom);
        let hero_ratio = master_splits
            .first()
            .copied()
            .filter(|r| r.is_finite() && *r > 0.0)
            .map_or(0.5, |r| {
                r.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO)
            });
        let pair = if split_top_bottom {
            split_vertical(
                master_area,
                2,
                inner,
                &[hero_ratio, 1.0 - hero_ratio],
                &[master_min_vec[0].height, tail_min.height],
            )
        } else {
            split_horizontal(
                master_area,
                2,
                inner,
                &[hero_ratio, 1.0 - hero_ratio],
                &[master_min_vec[0].width, tail_min.width],
            )
        };
        out.push(pair[0]);
        split_balanced(
            pair[1],
            inner,
            !split_top_bottom,
            &master_min_vec[1..],
            master_splits,
            1,
            &mut out,
        );
    } else {
        let hero_slice = master_splits
            .first()
            .filter(|r| r.is_finite() && **r > 0.0)
            .map_or(&[][..], |_| &master_splits[..1]);
        split_dwindle_stack(
            master_area,
            inner,
            split_top_bottom,
            hero_slice,
            master_min_vec,
            &mut out,
        );
    }
    out
}

/// Finds the best geometric neighbor of `from` in `direction` among `placements`.
///
/// Works seamlessly across all 4 rotations (`MasterLeft`, `MasterTop`, `MasterRight`,
/// `MasterBottom`) and any number of master/stack windows.
pub fn find_neighbor(
    placements: &[WindowPlacement],
    from: WindowId,
    direction: Direction,
) -> Option<WindowId> {
    let src = placements.iter().find(|p| p.id == from)?.rect;
    find_neighbor_rect(
        placements.iter().map(|p| (p.id, p.rect)),
        from,
        src,
        direction,
    )
}

/// Generic geometric neighbor finder usable for both windows and monitors.
pub fn find_neighbor_rect<T: Copy + PartialEq>(
    items: impl IntoIterator<Item = (T, Rect)>,
    from_id: T,
    src: Rect,
    direction: Direction,
) -> Option<T> {
    let (src_center_x, src_center_y) = src.center_x2();
    let mut best: Option<(T, (u8, i64, i64, i64))> = None;

    for (cand_id, cand) in items {
        if cand_id == from_id || !cand.is_valid() {
            continue;
        }
        let (cand_center_x, cand_center_y) = cand.center_x2();

        let (in_dir, primary_gap, primary_center_dist, secondary_overlap, secondary_center_dist) =
            match direction {
                Direction::Left => (
                    cand_center_x < src_center_x,
                    (i64::from(src.x) - i64::from(cand.right())).max(0),
                    src_center_x - cand_center_x,
                    interval_overlap(src.y, src.bottom(), cand.y, cand.bottom()),
                    (src_center_y - cand_center_y).abs(),
                ),
                Direction::Right => (
                    cand_center_x > src_center_x,
                    (i64::from(cand.x) - i64::from(src.right())).max(0),
                    cand_center_x - src_center_x,
                    interval_overlap(src.y, src.bottom(), cand.y, cand.bottom()),
                    (src_center_y - cand_center_y).abs(),
                ),
                Direction::Up => (
                    cand_center_y < src_center_y,
                    (i64::from(src.y) - i64::from(cand.bottom())).max(0),
                    src_center_y - cand_center_y,
                    interval_overlap(src.x, src.right(), cand.x, cand.right()),
                    (src_center_x - cand_center_x).abs(),
                ),
                Direction::Down => (
                    cand_center_y > src_center_y,
                    (i64::from(cand.y) - i64::from(src.bottom())).max(0),
                    cand_center_y - src_center_y,
                    interval_overlap(src.x, src.right(), cand.x, cand.right()),
                    (src_center_x - cand_center_x).abs(),
                ),
            };

        if !in_dir {
            continue;
        }

        // Strongly prefer candidates that overlap along the perpendicular axis (direct neighbors),
        // then smallest edge-to-edge gap, then smallest perpendicular center offset, then closest center.
        let overlap_tier: u8 = u8::from(secondary_overlap <= 0);
        let score = (
            overlap_tier,
            primary_gap,
            secondary_center_dist,
            primary_center_dist,
        );

        match best {
            None => best = Some((cand_id, score)),
            Some((_, best_score)) if score < best_score => best = Some((cand_id, score)),
            _ => {}
        }
    }

    best.map(|(id, _)| id)
}

fn interval_overlap(a_start: i32, a_end: i32, b_start: i32, b_end: i32) -> i64 {
    let start = i64::from(a_start.max(b_start));
    let end = i64::from(a_end.min(b_end));
    (end - start).max(0)
}

fn inset_rect(rect: Rect, gap: i32) -> Rect {
    let max_gap_x = (rect.width - 1).max(0) / 2;
    let max_gap_y = (rect.height - 1).max(0) / 2;
    let inset_x = gap.clamp(0, max_gap_x);
    let inset_y = gap.clamp(0, max_gap_y);
    Rect {
        x: rect.x.saturating_add(inset_x),
        y: rect.y.saturating_add(inset_y),
        width: (rect.width - 2 * inset_x).max(1),
        height: (rect.height - 2 * inset_y).max(1),
    }
}

fn adjust_primary_split_for_mins(
    avail: i32,
    desired_master: i32,
    master_min: i32,
    stack_min: i32,
) -> (i32, i32) {
    let mut master = desired_master.clamp(1, avail - 1);
    let floor = (avail / 2).clamp(1, SOFT_MIN_FLEX_PX);

    if stack_min > 0 && (avail - master) < stack_min {
        let min_master = master_min.max(floor).min(avail - 1);
        let max_master = (avail - stack_min).max(min_master).min(avail - 1);
        if master > max_master {
            master = max_master;
        }
    } else if master_min > 0 && master < master_min {
        let min_stack = stack_min.max(floor).min(avail - 1);
        let max_master = (avail - min_stack).max(1).min(avail - 1);
        master = master_min.min(max_master);
    }

    let stack = (avail - master).max(1);
    (master, stack)
}

fn split_master_stack(
    area: Rect,
    ratio: f32,
    gap: i32,
    orientation: Orientation,
    master_min_primary: i32,
    stack_min_primary: i32,
) -> (Rect, Rect) {
    match orientation {
        Orientation::MasterLeft | Orientation::MasterRight => {
            let eff_gap = gap.clamp(0, (area.width - 2).max(0));
            let avail = (area.width - eff_gap).max(2);
            let desired_w = ((avail as f32) * ratio).round() as i32;
            let (master_w, stack_w) = adjust_primary_split_for_mins(
                avail,
                desired_w,
                master_min_primary,
                stack_min_primary,
            );

            if orientation == Orientation::MasterLeft {
                let master = Rect::new(area.x, area.y, master_w, area.height);
                let stack = Rect::new(
                    area.x.saturating_add(master_w).saturating_add(eff_gap),
                    area.y,
                    stack_w,
                    area.height,
                );
                (master, stack)
            } else {
                let stack = Rect::new(area.x, area.y, stack_w, area.height);
                let master = Rect::new(
                    area.x.saturating_add(stack_w).saturating_add(eff_gap),
                    area.y,
                    master_w,
                    area.height,
                );
                (master, stack)
            }
        }
        Orientation::MasterTop | Orientation::MasterBottom => {
            let eff_gap = gap.clamp(0, (area.height - 2).max(0));
            let avail = (area.height - eff_gap).max(2);
            let desired_h = ((avail as f32) * ratio).round() as i32;
            let (master_h, stack_h) = adjust_primary_split_for_mins(
                avail,
                desired_h,
                master_min_primary,
                stack_min_primary,
            );

            if orientation == Orientation::MasterTop {
                let master = Rect::new(area.x, area.y, area.width, master_h);
                let stack = Rect::new(
                    area.x,
                    area.y.saturating_add(master_h).saturating_add(eff_gap),
                    area.width,
                    stack_h,
                );
                (master, stack)
            } else {
                let stack = Rect::new(area.x, area.y, area.width, stack_h);
                let master = Rect::new(
                    area.x,
                    area.y.saturating_add(stack_h).saturating_add(eff_gap),
                    area.width,
                    master_h,
                );
                (master, stack)
            }
        }
    }
}

/// Recursively estimates the minimum bounding box required by a dwindle-split stack slice.
fn subtree_min_size(min_sizes: &[MinSize], gap: i32, split_top_bottom: bool) -> MinSize {
    match min_sizes {
        [] => MinSize::default(),
        [only] => *only,
        [first, rest @ ..] => {
            let tail = subtree_min_size(rest, gap, !split_top_bottom);
            let add_gap = |a: i32, b: i32| {
                if a > 0 && b > 0 {
                    a.saturating_add(b).saturating_add(gap.max(0))
                } else {
                    a.max(b)
                }
            };
            if split_top_bottom {
                MinSize {
                    width: first.width.max(tail.width),
                    height: add_gap(first.height, tail.height),
                }
            } else {
                MinSize {
                    width: add_gap(first.width, tail.width),
                    height: first.height.max(tail.height),
                }
            }
        }
    }
}

/// Recursively estimates the minimum bounding box for a fairly balanced (`half = len / 2`) subtree.
fn subtree_min_size_balanced(min_sizes: &[MinSize], gap: i32, split_top_bottom: bool) -> MinSize {
    match min_sizes {
        [] => MinSize::default(),
        [only] => *only,
        _ => {
            let mid = min_sizes.len() / 2;
            let a = subtree_min_size_balanced(&min_sizes[..mid], gap, !split_top_bottom);
            let b = subtree_min_size_balanced(&min_sizes[mid..], gap, !split_top_bottom);
            let add_gap = |x: i32, y: i32| {
                if x > 0 && y > 0 {
                    x.saturating_add(y).saturating_add(gap.max(0))
                } else {
                    x.max(y)
                }
            };
            if split_top_bottom {
                MinSize {
                    width: a.width.max(b.width),
                    height: add_gap(a.height, b.height),
                }
            } else {
                MinSize {
                    width: add_gap(a.width, b.width),
                    height: a.height.max(b.height),
                }
            }
        }
    }
}

/// Fairly partitions `area` among all windows (`mid = len / 2`) alternating split direction,
/// so 4+ overflow windows form an even 2x2 / 2x3 grid instead of spiraling into tiny crumbs.
fn split_balanced(
    area: Rect,
    gap: i32,
    split_top_bottom: bool,
    min_sizes: &[MinSize],
    splits: &[f32],
    node_idx: usize,
    out: &mut Vec<Rect>,
) {
    match min_sizes {
        [] => {}
        [_only] => out.push(area),
        _ => {
            let mid = min_sizes.len() / 2;
            let left_mins = &min_sizes[..mid];
            let right_mins = &min_sizes[mid..];
            let a_min = subtree_min_size_balanced(left_mins, gap, !split_top_bottom);
            let b_min = subtree_min_size_balanced(right_mins, gap, !split_top_bottom);
            let total = min_sizes.len() as f32;
            let ratio = splits
                .get(node_idx)
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .map_or(mid as f32 / total, |r| {
                    r.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO)
                });
            let weights = [ratio, 1.0 - ratio];

            let pair = if split_top_bottom {
                split_vertical(area, 2, gap, &weights, &[a_min.height, b_min.height])
            } else {
                split_horizontal(area, 2, gap, &weights, &[a_min.width, b_min.width])
            };
            split_balanced(
                pair[0],
                gap,
                !split_top_bottom,
                left_mins,
                splits,
                node_idx.saturating_mul(2).saturating_add(1),
                out,
            );
            split_balanced(
                pair[1],
                gap,
                !split_top_bottom,
                right_mins,
                splits,
                node_idx.saturating_mul(2).saturating_add(2),
                out,
            );
        }
    }
}

/// Recursively lays out the stack region using alternating dwindle splits:
/// - 1 stack window: fills `area`
/// - 2 stack windows: horizontal split (top/bottom in `MasterLeft`/`MasterRight`, side-by-side when rotated)
/// - 3+ stack windows: keeps the first slot at the top/left and dwindles the remaining area
///   alternating vertical -> horizontal -> vertical so tiles never collapse into thin strips.
///
/// Each internal node consumes its own independent ratio from `splits` (default `0.5`).
fn split_dwindle_stack(
    area: Rect,
    gap: i32,
    split_top_bottom: bool,
    splits: &[f32],
    min_sizes: &[MinSize],
    out: &mut Vec<Rect>,
) {
    match min_sizes {
        [] => {}
        [_only] => out.push(area),
        [first_min, rest_mins @ ..] => {
            let tail_min = subtree_min_size(rest_mins, gap, !split_top_bottom);
            let ratio = splits
                .first()
                .copied()
                .filter(|r| r.is_finite())
                .map_or(0.5, |r| {
                    r.clamp(MIN_STACK_SPLIT_RATIO, MAX_STACK_SPLIT_RATIO)
                });
            let pair_weights: [f32; 2] = [ratio, 1.0 - ratio];

            let pair_rects = if split_top_bottom {
                split_vertical(
                    area,
                    2,
                    gap,
                    &pair_weights,
                    &[first_min.height, tail_min.height],
                )
            } else {
                split_horizontal(
                    area,
                    2,
                    gap,
                    &pair_weights,
                    &[first_min.width, tail_min.width],
                )
            };

            out.push(pair_rects[0]);
            let next_splits = if splits.len() > 1 { &splits[1..] } else { &[] };
            split_dwindle_stack(
                pair_rects[1],
                gap,
                !split_top_bottom,
                next_splits,
                rest_mins,
                out,
            );
        }
    }
}

fn split_vertical(
    area: Rect,
    count: usize,
    gap: i32,
    weights: &[f32],
    min_sizes: &[i32],
) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![area];
    }
    let segments = split_axis_constrained(area.y, area.height, count, gap, weights, min_sizes);
    segments
        .into_iter()
        .map(|(y, height)| Rect::new(area.x, y, area.width, height))
        .collect()
}

fn split_horizontal(
    area: Rect,
    count: usize,
    gap: i32,
    weights: &[f32],
    min_sizes: &[i32],
) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![area];
    }
    let segments = split_axis_constrained(area.x, area.width, count, gap, weights, min_sizes);
    segments
        .into_iter()
        .map(|(x, width)| Rect::new(x, area.y, width, area.height))
        .collect()
}

/// Divides `[start, start + total)` into `count` segments separated by `gap`, respecting
/// `weights` and redistributing spare space from flexible slots when any slot enforces a
/// minimum size (`min_sizes`), with zero pixel drift.
fn split_axis_constrained(
    start: i32,
    total: i32,
    count: usize,
    gap: i32,
    weights: &[f32],
    min_sizes: &[i32],
) -> Vec<(i32, i32)> {
    let has_min = min_sizes.iter().take(count).any(|&m| m > 0);
    if !has_min {
        return split_axis_weighted(start, total, count, gap, weights);
    }

    let count_i32 = i32::try_from(count).unwrap_or(i32::MAX);
    let gaps_count = (count_i32 - 1).max(0);
    let max_gap_total = (total - count_i32).max(0);
    let eff_gap = if gaps_count > 0 {
        gap.clamp(0, max_gap_total / gaps_count)
    } else {
        0
    };
    let avail = (total - eff_gap.saturating_mul(gaps_count)).max(count_i32);

    let soft_floor = (avail / count_i32).clamp(1, SOFT_MIN_FLEX_PX);
    let eff_mins: Vec<i32> = (0..count)
        .map(|i| min_sizes.get(i).copied().unwrap_or(0).max(soft_floor))
        .collect();

    let sum_mins: i64 = eff_mins.iter().map(|&m| i64::from(m)).sum();
    if sum_mins > i64::from(avail) {
        // Total minimum demands exceed monitor space: distribute proportionally to demand
        // so flexible windows keep a readable slice and constrained apps get maximum space.
        let demand_weights: Vec<f32> = eff_mins.iter().map(|&m| m as f32).collect();
        return split_axis_weighted(start, total, count, gap, &demand_weights);
    }

    let weight_sum: f32 = weights.iter().sum();
    let valid_weights = weights.len() == count
        && weights.iter().all(|w| w.is_finite() && *w > 0.0)
        && weight_sum.is_finite()
        && weight_sum > 0.0;
    let norm_weights: Vec<f32> = if valid_weights {
        weights.to_vec()
    } else {
        vec![1.0; count]
    };

    // Water-filling redistribution: lock slots whose weighted share is below their minimum,
    // then redistribute remaining space proportionally among flexible neighbors.
    let mut locked: Vec<Option<i32>> = vec![None; count];
    let mut sizes = vec![1i32; count];

    for _ in 0..=count {
        let locked_sum: i32 = locked.iter().flatten().copied().sum();
        let rem_avail = (avail - locked_sum).max(0);
        let unlocked_indices: Vec<usize> = (0..count).filter(|&i| locked[i].is_none()).collect();

        if unlocked_indices.is_empty() {
            for i in 0..count {
                sizes[i] = locked[i].unwrap_or(1);
            }
            if let Some(last) = sizes.last_mut() {
                *last = last.saturating_add(rem_avail);
            }
            break;
        }

        let rem_weight: f32 = unlocked_indices.iter().map(|&i| norm_weights[i]).sum();
        let mut remaining = rem_avail;
        let mut newly_locked = false;

        for (pos, &idx) in unlocked_indices.iter().enumerate() {
            let slots_left = (unlocked_indices.len() - 1 - pos) as i32;
            let share = if slots_left == 0 {
                remaining.max(1)
            } else {
                let ideal = ((rem_avail as f32) * (norm_weights[idx] / rem_weight)).round() as i32;
                ideal.clamp(1, (remaining - slots_left).max(1))
            };
            sizes[idx] = share;
            remaining = remaining.saturating_sub(share);
        }

        for &idx in &unlocked_indices {
            if sizes[idx] < eff_mins[idx] {
                locked[idx] = Some(eff_mins[idx]);
                newly_locked = true;
            }
        }

        if !newly_locked {
            for (i, val) in locked.iter().enumerate() {
                if let Some(v) = *val {
                    sizes[i] = v;
                }
            }
            break;
        }
    }

    let mut out = Vec::with_capacity(count);
    let mut cursor = start;
    for size in sizes {
        let s = size.max(1);
        out.push((cursor, s));
        cursor = cursor.saturating_add(s).saturating_add(eff_gap);
    }
    out
}

/// Divides `[start, start + total)` into `count` segments separated by `gap` proportionally
/// to `weights` (falling back to equal division if `weights` is empty/invalid), with zero drift.
fn split_axis_weighted(
    start: i32,
    total: i32,
    count: usize,
    gap: i32,
    weights: &[f32],
) -> Vec<(i32, i32)> {
    let weight_sum: f32 = weights.iter().sum();
    let valid_weights = weights.len() == count
        && weights.iter().all(|w| w.is_finite() && *w > 0.0)
        && weight_sum.is_finite()
        && weight_sum > 0.0;
    if !valid_weights {
        return split_axis(start, total, count, gap);
    }

    let count_i32 = i32::try_from(count).unwrap_or(i32::MAX);
    let gaps_count = (count_i32 - 1).max(0);
    let max_gap_total = (total - count_i32).max(0);
    let eff_gap = if gaps_count > 0 {
        gap.clamp(0, max_gap_total / gaps_count)
    } else {
        0
    };

    let avail = (total - eff_gap.saturating_mul(gaps_count)).max(count_i32);

    let mut out = Vec::with_capacity(count);
    let mut cursor = start;
    let mut remaining = avail;

    for (idx, &w) in weights.iter().enumerate() {
        let slots_left = (count - 1 - idx) as i32;
        let size = if slots_left == 0 {
            remaining.max(1)
        } else {
            let ideal = ((avail as f32) * (w / weight_sum)).round() as i32;
            ideal.clamp(1, (remaining - slots_left).max(1))
        };
        out.push((cursor, size));
        remaining = remaining.saturating_sub(size);
        cursor = cursor.saturating_add(size).saturating_add(eff_gap);
    }
    out
}

/// Divides `[start, start + total)` into `count` segments separated by `gap` without rounding drift.
fn split_axis(start: i32, total: i32, count: usize, gap: i32) -> Vec<(i32, i32)> {
    let count_i32 = i32::try_from(count).unwrap_or(i32::MAX);
    let gaps_count = (count_i32 - 1).max(0);
    let max_gap_total = (total - count_i32).max(0);
    let eff_gap = if gaps_count > 0 {
        gap.clamp(0, max_gap_total / gaps_count)
    } else {
        0
    };

    let avail = (total - eff_gap.saturating_mul(gaps_count)).max(count_i32);
    let base = avail / count_i32;
    let rem = avail % count_i32;

    let mut out = Vec::with_capacity(count);
    let mut cursor = start;
    for i in 0..count_i32 {
        let size = base + i32::from(i < rem);
        out.push((cursor, size.max(1)));
        cursor = cursor.saturating_add(size).saturating_add(eff_gap);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1040);

    fn assert_no_overlaps_and_in_bounds(work_area: Rect, placements: &[WindowPlacement]) {
        for (i, a) in placements.iter().enumerate() {
            assert!(a.rect.is_valid(), "invalid rect: {:?}", a.rect);
            assert!(a.rect.x >= work_area.x, "x out of bounds: {:?}", a.rect);
            assert!(a.rect.y >= work_area.y, "y out of bounds: {:?}", a.rect);
            assert!(
                a.rect.right() <= work_area.right(),
                "right out of bounds: {:?}",
                a.rect
            );
            assert!(
                a.rect.bottom() <= work_area.bottom(),
                "bottom out of bounds: {:?}",
                a.rect
            );
            for b in &placements[i + 1..] {
                assert!(
                    !a.rect.intersects(b.rect),
                    "overlap between {a:?} and {b:?}"
                );
            }
        }
    }

    #[test]
    fn empty_windows_returns_empty() {
        let out = compute_layout(SCREEN, &[], LayoutParams::default());
        assert_eq!(out, Vec::new());
    }

    #[test]
    fn single_window_respects_fixed_outer_gaps_no_smart_gaps() {
        let params = LayoutParams {
            inner_gap: 10,
            outer_gap: 12,
            ..LayoutParams::default()
        };
        let out = compute_layout(SCREEN, &[WindowId(1)], params);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].rect, Rect::new(12, 12, 1896, 1016));
    }

    #[test]
    fn master_left_with_three_stack_windows_dwindles_cleanly() {
        let params = LayoutParams {
            inner_gap: 8,
            outer_gap: 8,
            master_ratio: 0.5,
            master_count: 1,
            orientation: Orientation::MasterLeft,
            mode: LayoutMode::MasterStack,
        };
        let ids = [WindowId(1), WindowId(2), WindowId(3), WindowId(4)];
        let out = compute_layout(SCREEN, &ids, params);
        assert_eq!(out.len(), 4);
        assert_no_overlaps_and_in_bounds(SCREEN, &out);

        // Master (1) is left half; right stack starts with horizontal split (2 top),
        // then dwindles vertically on the bottom half (3 bottom-left | 4 bottom-right).
        assert_eq!(out[0].rect.x, 8);
        assert_eq!(out[0].rect.y, 8);
        assert_eq!(out[0].rect.height, 1024);
        assert_eq!(out[1].rect.x, out[0].rect.right() + 8);
        assert_eq!(out[1].rect.right(), 1912);
        assert_eq!(out[2].rect.y, out[1].rect.bottom() + 8);
        assert_eq!(out[3].rect.y, out[1].rect.bottom() + 8);
        assert_eq!(out[3].rect.x, out[2].rect.right() + 8);
        assert_eq!(out[2].rect.bottom(), 1032);
        assert_eq!(out[3].rect.bottom(), 1032);
        assert_eq!(out[3].rect.right(), 1912);
    }

    #[test]
    fn dwindle_stack_auto_splits_master_at_seven_and_balances_cleanly() {
        let params = LayoutParams::default();
        let ids5 = [
            WindowId(1),
            WindowId(2),
            WindowId(3),
            WindowId(4),
            WindowId(5),
        ];
        let out5 = compute_layout(SCREEN, &ids5, params);
        assert_eq!(out5.len(), 5);
        assert_no_overlaps_and_in_bounds(SCREEN, &out5);
        // At 5 windows: Master full height; W5 splits W4 horizontally on the bottom-right.
        assert_eq!(out5[0].rect.height, 1024);
        assert!(out5[4].rect.y > out5[3].rect.y);
        assert_eq!(out5[4].rect.x, out5[3].rect.x);

        let ids6 = [
            WindowId(1),
            WindowId(2),
            WindowId(3),
            WindowId(4),
            WindowId(5),
            WindowId(6),
        ];
        let out6 = compute_layout(SCREEN, &ids6, params);
        assert_eq!(out6.len(), 6);
        assert_no_overlaps_and_in_bounds(SCREEN, &out6);
        // At 6 windows: Master STILL full height; W6 splits W3 horizontally to complete 2x2 grid!
        assert_eq!(out6[0].rect.height, 1024);
        assert_eq!(out6[1].rect, out5[1].rect);
        assert_eq!(out6[3].rect, out5[3].rect);
        assert_eq!(out6[4].rect, out5[4].rect);
        assert_eq!(out6[5].rect.x, out6[2].rect.x);
        assert_eq!(out6[5].rect.width, out6[2].rect.width);
        assert_eq!(out6[5].rect.y, out6[2].rect.bottom() + params.inner_gap);

        let ids7: Vec<WindowId> = (1..=7).map(WindowId).collect();
        let out7 = compute_layout(SCREEN, &ids7, params);
        assert_no_overlaps_and_in_bounds(SCREEN, &out7);
        // At 7 windows: W7 splits Master (W1) horizontally without moving W2..W6!
        for i in 1..6 {
            assert_eq!(out7[i].rect, out6[i].rect);
        }
        assert_eq!(out7[6].rect.x, out7[0].rect.x);
        assert_eq!(out7[6].rect.y, out7[0].rect.bottom() + params.inner_gap);

        // At 10 windows: bottom-left balances fairly (W7/W8 left, W9/W10 right)
        let ids10: Vec<WindowId> = (1..=10).map(WindowId).collect();
        let out10 = compute_layout(SCREEN, &ids10, params);
        assert_no_overlaps_and_in_bounds(SCREEN, &out10);
        assert!((out10[6].rect.width - out10[8].rect.width).abs() <= 2);
        assert!((out10[6].rect.height - out10[7].rect.height).abs() <= 2);
        assert!((out10[6].rect.height - out10[9].rect.height).abs() <= 2);
        assert_eq!(effective_master_count(1, 10), 5);
    }

    #[test]
    fn all_four_rotations_are_valid_and_distinct() {
        let ids = [WindowId(1), WindowId(2), WindowId(3)];
        let mut orient = Orientation::MasterLeft;
        let mut layouts = Vec::new();
        for _ in 0..4 {
            let params = LayoutParams {
                inner_gap: 6,
                outer_gap: 10,
                master_ratio: 0.6,
                master_count: 1,
                orientation: orient,
                mode: LayoutMode::MasterStack,
            };
            let out = compute_layout(SCREEN, &ids, params);
            assert_no_overlaps_and_in_bounds(SCREEN, &out);
            layouts.push(out);
            orient = orient.rotate_cw();
        }
        assert_eq!(orient, Orientation::MasterLeft);

        // MasterLeft: master x < stack x
        assert!(layouts[0][0].rect.x < layouts[0][1].rect.x);
        // MasterTop: master y < stack y, stack windows side by side
        assert!(layouts[1][0].rect.y < layouts[1][1].rect.y);
        assert!(layouts[1][1].rect.x < layouts[1][2].rect.x);
        // MasterRight: master x > stack x
        assert!(layouts[2][0].rect.x > layouts[2][1].rect.x);
        // MasterBottom: master y > stack y
        assert!(layouts[3][0].rect.y > layouts[3][1].rect.y);
    }

    #[test]
    fn monocle_gives_every_window_full_usable_area_with_fixed_outer_gaps() {
        let params = LayoutParams {
            inner_gap: 8,
            outer_gap: 10,
            mode: LayoutMode::Monocle,
            ..LayoutParams::default()
        };
        let ids = [WindowId(1), WindowId(2), WindowId(3)];
        let out = compute_layout(SCREEN, &ids, params);
        assert_eq!(out.len(), 3);
        let expected = Rect::new(10, 10, 1900, 1020);
        for p in out {
            assert_eq!(p.rect, expected);
        }
    }

    #[test]
    fn multiple_masters_supported_cleanly() {
        let params = LayoutParams {
            inner_gap: 8,
            outer_gap: 8,
            master_ratio: 0.5,
            master_count: 2,
            orientation: Orientation::MasterLeft,
            mode: LayoutMode::MasterStack,
        };
        let ids = [WindowId(1), WindowId(2), WindowId(3), WindowId(4)];
        let out = compute_layout(SCREEN, &ids, params);
        assert_no_overlaps_and_in_bounds(SCREEN, &out);
        // First 2 on left, last 2 on right
        assert_eq!(out[0].rect.x, out[1].rect.x);
        assert_eq!(out[2].rect.x, out[3].rect.x);
        assert!(out[0].rect.right() < out[2].rect.x);
    }

    #[test]
    fn extreme_gaps_and_tiny_screen_never_panic_or_produce_negative_size() {
        let tiny = Rect::new(-1920, 0, 50, 40);
        let params = LayoutParams {
            inner_gap: 500,
            outer_gap: 500,
            master_ratio: f32::NAN,
            master_count: 0,
            orientation: Orientation::MasterLeft,
            mode: LayoutMode::MasterStack,
        };
        let ids = [WindowId(1), WindowId(2), WindowId(3)];
        let out = compute_layout(tiny, &ids, params);
        assert_eq!(out.len(), 3);
        for p in &out {
            assert!(p.rect.is_valid());
        }
    }

    #[test]
    fn geometric_neighbor_master_left_matches_user_workflow() {
        let ids = [WindowId(1), WindowId(2), WindowId(3), WindowId(4)];
        let out = compute_layout(SCREEN, &ids, LayoutParams::default());

        // Dwindle stack layout: [1 | (2 / (3 | 4))]
        // From top-right stack (2): Left -> Master (1), Down -> 3 or 4
        assert_eq!(
            find_neighbor(&out, WindowId(2), Direction::Left),
            Some(WindowId(1))
        );
        assert!(matches!(
            find_neighbor(&out, WindowId(2), Direction::Down),
            Some(WindowId(3 | 4))
        ));
        assert_eq!(find_neighbor(&out, WindowId(2), Direction::Up), None);
        // W4's center sits to the right of W2's center in the dwindle grid
        assert_eq!(
            find_neighbor(&out, WindowId(2), Direction::Right),
            Some(WindowId(4))
        );

        // From bottom-left stack (3): Up -> 2, Right -> 4, Left -> 1
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Up),
            Some(WindowId(2))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Right),
            Some(WindowId(4))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Left),
            Some(WindowId(1))
        );

        // From bottom-right stack (4): Up -> 2, Left -> 3, Right -> None
        assert_eq!(
            find_neighbor(&out, WindowId(4), Direction::Up),
            Some(WindowId(2))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(4), Direction::Left),
            Some(WindowId(3))
        );
        assert_eq!(find_neighbor(&out, WindowId(4), Direction::Right), None);

        // From Master (1): Right goes into stack
        assert!(find_neighbor(&out, WindowId(1), Direction::Right).is_some());
        assert_eq!(find_neighbor(&out, WindowId(1), Direction::Left), None);
    }

    #[test]
    fn geometric_neighbor_master_top_matches_rotated_workflow() {
        let params = LayoutParams {
            orientation: Orientation::MasterTop,
            ..LayoutParams::default()
        };
        let ids = [WindowId(1), WindowId(2), WindowId(3), WindowId(4)];
        let out = compute_layout(SCREEN, &ids, params);

        // Rotated dwindle stack below Master (1): [2 | (3 / 4)]
        assert_eq!(
            find_neighbor(&out, WindowId(2), Direction::Up),
            Some(WindowId(1))
        );
        assert!(matches!(
            find_neighbor(&out, WindowId(2), Direction::Right),
            Some(WindowId(3 | 4))
        ));
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Left),
            Some(WindowId(2))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Down),
            Some(WindowId(4))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(4), Direction::Up),
            Some(WindowId(3))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Up),
            Some(WindowId(1))
        );
    }

    #[test]
    fn weighted_stack_layout_respects_weights_and_has_zero_drift() {
        let params = LayoutParams::default();
        let ids = [WindowId(1), WindowId(2), WindowId(3)];
        let out = compute_layout_weighted(SCREEN, &ids, params, &[1.5, 0.5]);
        assert_no_overlaps_and_in_bounds(SCREEN, &out);
        // Stack 1 has 3x the weight of Stack 2
        let s1 = out[1].rect;
        let s2 = out[2].rect;
        assert!(s1.height > s2.height * 2);
        // Bottom of Stack 2 aligns cleanly with the outer-gap bottom edge
        assert_eq!(s2.bottom(), SCREEN.bottom() - params.outer_gap);
        assert_eq!(s2.y - s1.bottom(), params.inner_gap);
    }

    #[test]
    fn constrained_layout_borrows_from_flexible_neighbors_and_handles_impossible_mins() {
        let params = LayoutParams::default();
        let ids = [WindowId(1), WindowId(2), WindowId(3), WindowId(4)];
        let small_screen = Rect::new(0, 0, 1280, 760);

        // Extreme case: sum of requested mins (120 flex + 400 + 400 = 920) exceeds usable height (744).
        // Must still stay strictly in bounds, non-overlapping, and keep flexible window readable.
        let mins = [
            MinSize::default(),
            MinSize::default(),
            MinSize {
                width: 0,
                height: 400,
            },
            MinSize {
                width: 0,
                height: 400,
            },
        ];
        let out = compute_layout_constrained(small_screen, &ids, params, &[], &mins);
        assert_no_overlaps_and_in_bounds(small_screen, &out);
        // With dwindle stack, W3 & W4 sit side-by-side below W2 so both receive full height demand
        assert!(out[1].rect.height >= 120);
        assert!(out[2].rect.height >= 400);
        assert!(out[3].rect.height >= 400);
        assert_eq!(
            out[2].rect.bottom(),
            small_screen.bottom() - params.outer_gap
        );
        assert_eq!(
            out[3].rect.bottom(),
            small_screen.bottom() - params.outer_gap
        );

        // Primary-axis constraint: stack window requires 650px width on 1280px screen
        let wide_mins = [
            MinSize::default(),
            MinSize {
                width: 650,
                height: 0,
            },
        ];
        let out_wide = compute_layout_constrained(small_screen, &ids[..2], params, &[], &wide_mins);
        assert_no_overlaps_and_in_bounds(small_screen, &out_wide);
        assert!(out_wide[1].rect.width >= 650);
    }

    #[test]
    fn symmetric_six_window_grid_uses_exact_column_min_sizes() {
        let screen = Rect::new(0, 0, 1440, 996);
        let params = LayoutParams {
            inner_gap: 8,
            outer_gap: 8,
            master_ratio: 0.55,
            master_count: 1,
            orientation: Orientation::MasterLeft,
            mode: LayoutMode::MasterStack,
        };
        let ids: Vec<WindowId> = (1..=6).map(WindowId).collect();

        // Case 1: W3 & W4 sit in separate columns (min height = max(300, 300) = 300, NOT 608).
        let side_by_side = [
            MinSize::default(),
            MinSize::default(),
            MinSize {
                width: 0,
                height: 300,
            },
            MinSize {
                width: 0,
                height: 300,
            },
            MinSize::default(),
            MinSize::default(),
        ];
        let out1 = compute_layout_constrained(screen, &ids, params, &[], &side_by_side);
        assert_no_overlaps_and_in_bounds(screen, &out1);
        assert!(
            out1[1].rect.height >= 480,
            "W2 must not be crushed: got {}",
            out1[1].rect.height
        );

        // Case 2: W3 & W6 stack vertically in the same column (min height = 300 + 300 + 8 = 608).
        let same_column = [
            MinSize::default(),
            MinSize::default(),
            MinSize {
                width: 0,
                height: 300,
            },
            MinSize::default(),
            MinSize::default(),
            MinSize {
                width: 0,
                height: 300,
            },
        ];
        let out2 = compute_layout_constrained(screen, &ids, params, &[], &same_column);
        assert_no_overlaps_and_in_bounds(screen, &out2);
        assert!(out2[2].rect.height >= 300);
        assert!(out2[5].rect.height >= 300);
    }
}
