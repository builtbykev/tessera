use crate::types::{Direction, LayoutMode, Orientation, Rect, WindowId, WindowPlacement};

/// Minimum allowed ratio for the master area.
pub const MIN_MASTER_RATIO: f32 = 0.15;
/// Maximum allowed ratio for the master area.
pub const MAX_MASTER_RATIO: f32 = 0.85;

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
    let master_count = params.master_count.clamp(1, n);
    let ratio = if params.master_ratio.is_finite() {
        params
            .master_ratio
            .clamp(MIN_MASTER_RATIO, MAX_MASTER_RATIO)
    } else {
        0.55
    };

    // If all windows belong to the master region, divide the full usable area among them.
    if master_count == n {
        let rects = match params.orientation {
            Orientation::MasterLeft | Orientation::MasterRight => {
                split_vertical(usable, n, inner, &[])
            }
            Orientation::MasterTop | Orientation::MasterBottom => {
                split_horizontal(usable, n, inner, &[])
            }
        };
        return windows
            .iter()
            .copied()
            .zip(rects)
            .map(|(id, rect)| WindowPlacement { id, rect })
            .collect();
    }

    let stack_count = n - master_count;
    let (master_area, stack_area) = split_master_stack(usable, ratio, inner, params.orientation);

    let (master_rects, stack_rects) = match params.orientation {
        Orientation::MasterLeft | Orientation::MasterRight => (
            split_vertical(master_area, master_count, inner, &[]),
            split_vertical(stack_area, stack_count, inner, stack_weights),
        ),
        Orientation::MasterTop | Orientation::MasterBottom => (
            split_horizontal(master_area, master_count, inner, &[]),
            split_horizontal(stack_area, stack_count, inner, stack_weights),
        ),
    };

    let mut out = Vec::with_capacity(n);
    for (&id, rect) in windows[..master_count].iter().zip(master_rects) {
        out.push(WindowPlacement { id, rect });
    }
    for (&id, rect) in windows[master_count..].iter().zip(stack_rects) {
        out.push(WindowPlacement { id, rect });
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

fn split_master_stack(area: Rect, ratio: f32, gap: i32, orientation: Orientation) -> (Rect, Rect) {
    match orientation {
        Orientation::MasterLeft | Orientation::MasterRight => {
            let eff_gap = gap.clamp(0, (area.width - 2).max(0));
            let avail = (area.width - eff_gap).max(2);
            let master_w = ((avail as f32) * ratio).round() as i32;
            let master_w = master_w.clamp(1, avail - 1);
            let stack_w = (avail - master_w).max(1);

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
            let master_h = ((avail as f32) * ratio).round() as i32;
            let master_h = master_h.clamp(1, avail - 1);
            let stack_h = (avail - master_h).max(1);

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

fn split_vertical(area: Rect, count: usize, gap: i32, weights: &[f32]) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![area];
    }
    let segments = split_axis_weighted(area.y, area.height, count, gap, weights);
    segments
        .into_iter()
        .map(|(y, height)| Rect::new(area.x, y, area.width, height))
        .collect()
}

fn split_horizontal(area: Rect, count: usize, gap: i32, weights: &[f32]) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![area];
    }
    let segments = split_axis_weighted(area.x, area.width, count, gap, weights);
    segments
        .into_iter()
        .map(|(x, width)| Rect::new(x, area.y, width, area.height))
        .collect()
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
    let valid_weights = weights.len() == count
        && weights.iter().all(|w| w.is_finite() && *w > 0.0)
        && weights.iter().sum::<f32>() > 0.0;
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
    let weight_sum: f32 = weights.iter().sum();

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
    fn master_left_with_three_stack_windows_exact_geometry() {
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

        // Master is left half, stack is right half vertically split into 3
        assert_eq!(out[0].rect.x, 8);
        assert_eq!(out[0].rect.y, 8);
        assert_eq!(out[0].rect.height, 1024);
        assert_eq!(out[1].rect.x, out[0].rect.right() + 8);
        assert_eq!(out[1].rect.right(), 1912);
        assert_eq!(out[3].rect.bottom(), 1032);
        assert_eq!(out[2].rect.y, out[1].rect.bottom() + 8);
        assert_eq!(out[3].rect.y, out[2].rect.bottom() + 8);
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

        // From top-right stack (2): Left goes to Master (1), Down goes to middle stack (3)
        assert_eq!(
            find_neighbor(&out, WindowId(2), Direction::Left),
            Some(WindowId(1))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(2), Direction::Down),
            Some(WindowId(3))
        );
        assert_eq!(find_neighbor(&out, WindowId(2), Direction::Up), None);
        assert_eq!(find_neighbor(&out, WindowId(2), Direction::Right), None);

        // From middle stack (3): Up -> 2, Down -> 4, Left -> 1
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Up),
            Some(WindowId(2))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Down),
            Some(WindowId(4))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Left),
            Some(WindowId(1))
        );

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

        // Stack is horizontally arranged below Master (1): [2 | 3 | 4]
        assert_eq!(
            find_neighbor(&out, WindowId(2), Direction::Up),
            Some(WindowId(1))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(2), Direction::Right),
            Some(WindowId(3))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Left),
            Some(WindowId(2))
        );
        assert_eq!(
            find_neighbor(&out, WindowId(3), Direction::Right),
            Some(WindowId(4))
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
}
