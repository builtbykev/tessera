//! macOS display enumeration and reconfiguration callback via CoreGraphics.

use std::ffi::c_void;

use tessera_core::{MonitorId, MonitorInfo, Rect};

use crate::macos::cf::CGRect;

const MAX_DISPLAYS: usize = 16;
/// Conservative default menu bar height (points) so tiled windows never sit underneath it.
const MENU_BAR_INSET_PT: i32 = 25;

pub(crate) type DisplayReconfigCallback =
    unsafe extern "C" fn(display: u32, flags: u32, user_info: *mut c_void);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(max_displays: u32, active: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayIsMain(display: u32) -> u32;
    pub(crate) fn CGDisplayRegisterReconfigurationCallback(
        callback: DisplayReconfigCallback,
        user_info: *mut c_void,
    ) -> i32;
    pub(crate) fn CGDisplayRemoveReconfigurationCallback(
        callback: DisplayReconfigCallback,
        user_info: *mut c_void,
    ) -> i32;
}

/// Enumerates all active displays in deterministic order (primary first, left-to-right).
pub(crate) fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut ids = [0u32; MAX_DISPLAYS];
    let mut count: u32 = 0;

    // SAFETY: `ids` has capacity `MAX_DISPLAYS` and `count` is a valid out-pointer.
    let err = unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count) };
    if err != 0 || count == 0 {
        return Vec::new();
    }

    let n = (count as usize).min(MAX_DISPLAYS);
    let mut monitors = Vec::with_capacity(n);
    for &did in &ids[..n] {
        // SAFETY: `did` was returned as an active display ID by `CGGetActiveDisplayList`.
        let (bounds, is_main) = unsafe { (CGDisplayBounds(did), CGDisplayIsMain(did) != 0) };
        let inset = if is_main { MENU_BAR_INSET_PT } else { 0 };
        let width = bounds.size.width.round() as i32;
        let height = (bounds.size.height.round() as i32).saturating_sub(inset);
        let work_area = Rect::new(
            bounds.origin.x.round() as i32,
            (bounds.origin.y.round() as i32).saturating_add(inset),
            width,
            height,
        );
        if work_area.is_valid() {
            monitors.push(MonitorInfo {
                id: MonitorId(did as isize),
                work_area,
                primary: is_main,
            });
        }
    }

    monitors.sort_by_key(|m| (!m.primary, m.work_area.x, m.work_area.y));
    monitors
}
