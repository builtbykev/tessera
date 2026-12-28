//! macOS Accessibility (`AXUIElement`) window management & discovery.
//! Uses only public Apple APIs (zero private `SkyLight`/`_AXUIElementGetWindow` calls).

use std::collections::HashMap;
use std::ffi::c_void;

use tessera_core::{MonitorId, MonitorInfo, Rect, WindowId, WindowInfo, WindowPlacement};

use crate::macos::cf::{
    cf_dict_single, cf_string, cf_to_bool, cf_to_i32, cf_to_i64, cf_to_string, kCFBooleanFalse,
    kCFBooleanTrue, CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex,
    CFDictionaryGetValue, CFGetTypeID, CFTypeRef, CGPoint, CGSize, CfOwned,
};

const K_AX_VALUE_CG_POINT_TYPE: i32 = 1;
const K_AX_VALUE_CG_SIZE_TYPE: i32 = 2;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP: u32 = 1 << 4;

pub(crate) type AxObserverCallback = unsafe extern "C" fn(
    observer: CFTypeRef,
    element: CFTypeRef,
    notification: CFTypeRef,
    refcon: *mut c_void,
);

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFTypeRef;

    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
    pub(crate) fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFTypeRef) -> i32;
    pub(crate) fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> i32;
    fn AXValueCreate(the_type: i32, value_ptr: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, the_type: i32, value_ptr: *mut c_void) -> bool;
    pub(crate) fn AXObserverCreate(
        application: i32,
        callback: AxObserverCallback,
        out_observer: *mut CFTypeRef,
    ) -> i32;
    pub(crate) fn AXObserverAddNotification(
        observer: CFTypeRef,
        element: CFTypeRef,
        notification: CFTypeRef,
        refcon: *mut c_void,
    ) -> i32;
    pub(crate) fn AXObserverGetRunLoopSource(observer: CFTypeRef) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGWindowOwnerPID: CFTypeRef;
    static kCGWindowOwnerName: CFTypeRef;
    static kCGWindowLayer: CFTypeRef;

    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFTypeRef;
}

/// Checks Accessibility permission, optionally triggering the standard macOS prompt once.
pub(crate) fn ensure_accessibility_trusted(prompt: bool) -> bool {
    // SAFETY: Standard public macOS Accessibility trust check.
    unsafe {
        if AXIsProcessTrusted() {
            return true;
        }
        if !prompt {
            return false;
        }
        let Some(opts) = cf_dict_single(kAXTrustedCheckOptionPrompt, kCFBooleanTrue) else {
            return false;
        };
        AXIsProcessTrustedWithOptions(opts.as_ptr())
    }
}

/// Copies an Accessibility attribute value from `element`.
pub(crate) fn copy_attr(element: CFTypeRef, name: &str) -> Option<CfOwned> {
    let key = cf_string(name)?;
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: `element` and `key` are valid; `out` receives a Copy-rule reference on success.
    let err = unsafe { AXUIElementCopyAttributeValue(element, key.as_ptr(), &mut out) };
    if err != 0 {
        return None;
    }
    // SAFETY: `err == 0` guarantees ownership follows CoreFoundation's Copy rule.
    unsafe { CfOwned::from_raw(out) }
}

/// Reads the current window frame `(x, y, width, height)` in global screen points.
pub(crate) fn get_window_rect(element: CFTypeRef) -> Option<Rect> {
    let pos_val = copy_attr(element, "AXPosition")?;
    let size_val = copy_attr(element, "AXSize")?;
    let mut pt = CGPoint::default();
    let mut sz = CGSize::default();
    // SAFETY: `pt` and `sz` match their respective `AXValueType` constants.
    let ok = unsafe {
        AXValueGetValue(
            pos_val.as_ptr(),
            K_AX_VALUE_CG_POINT_TYPE,
            std::ptr::from_mut(&mut pt).cast::<c_void>(),
        ) && AXValueGetValue(
            size_val.as_ptr(),
            K_AX_VALUE_CG_SIZE_TYPE,
            std::ptr::from_mut(&mut sz).cast::<c_void>(),
        )
    };
    if !ok {
        return None;
    }
    let rect = Rect::new(
        pt.x.round() as i32,
        pt.y.round() as i32,
        sz.width.round() as i32,
        sz.height.round() as i32,
    );
    rect.is_valid().then_some(rect)
}

/// Moves and resizes a window via Accessibility APIs (`AXPosition` + `AXSize`).
pub(crate) fn set_window_rect(element: CFTypeRef, rect: Rect) {
    let pos = CGPoint {
        x: f64::from(rect.x),
        y: f64::from(rect.y),
    };
    let size = CGSize {
        width: f64::from(rect.width.max(1)),
        height: f64::from(rect.height.max(1)),
    };
    let Some(pos_key) = cf_string("AXPosition") else {
        return;
    };
    let Some(size_key) = cf_string("AXSize") else {
        return;
    };
    // SAFETY: `pos` and `size` match their `AXValueType`; `CfOwned` releases after set.
    unsafe {
        if let Some(pos_val) = CfOwned::from_raw(AXValueCreate(
            K_AX_VALUE_CG_POINT_TYPE,
            std::ptr::from_ref(&pos).cast::<c_void>(),
        )) {
            let _ = AXUIElementSetAttributeValue(element, pos_key.as_ptr(), pos_val.as_ptr());
        }
        if let Some(size_val) = CfOwned::from_raw(AXValueCreate(
            K_AX_VALUE_CG_SIZE_TYPE,
            std::ptr::from_ref(&size).cast::<c_void>(),
        )) {
            let _ = AXUIElementSetAttributeValue(element, size_key.as_ptr(), size_val.as_ptr());
        }
    }
}

pub(crate) fn set_minimized(element: CFTypeRef, minimized: bool) {
    let Some(key) = cf_string("AXMinimized") else {
        return;
    };
    // SAFETY: `kCFBooleanTrue` / `kCFBooleanFalse` are valid immortal CFBooleanRefs.
    unsafe {
        let val = if minimized {
            kCFBooleanTrue
        } else {
            kCFBooleanFalse
        };
        let _ = AXUIElementSetAttributeValue(element, key.as_ptr(), val);
    }
}

pub(crate) fn raise_and_focus(element: CFTypeRef) {
    let mut pid: i32 = 0;
    // SAFETY: Activates the owning application first so keyboard focus follows `AXRaise`.
    if unsafe { AXUIElementGetPid(element, &mut pid) } == 0 && pid > 0 {
        if let (Some(app), Some(front_key)) = (
            unsafe { CfOwned::from_raw(AXUIElementCreateApplication(pid)) },
            cf_string("AXFrontmost"),
        ) {
            let _ = unsafe {
                AXUIElementSetAttributeValue(app.as_ptr(), front_key.as_ptr(), kCFBooleanTrue)
            };
        }
    }
    if let Some(action) = cf_string("AXRaise") {
        // SAFETY: Standard Accessibility raise action.
        let _ = unsafe { AXUIElementPerformAction(element, action.as_ptr()) };
    }
    if let Some(main_key) = cf_string("AXMain") {
        // SAFETY: Marks window as main within its owning application.
        let _ = unsafe { AXUIElementSetAttributeValue(element, main_key.as_ptr(), kCFBooleanTrue) };
    }
}

pub(crate) fn close_window(element: CFTypeRef) {
    let Some(btn) = copy_attr(element, "AXCloseButton") else {
        return;
    };
    if let Some(press) = cf_string("AXPress") {
        // SAFETY: Presses the window's standard close button (apps can still prompt to save).
        let _ = unsafe { AXUIElementPerformAction(btn.as_ptr(), press.as_ptr()) };
    }
}

/// Discovers running normal GUI app PIDs and names via `CGWindowListCopyWindowInfo`.
pub(crate) fn discover_gui_apps() -> HashMap<i32, String> {
    let mut apps = HashMap::new();
    let self_pid = std::process::id() as i32;
    // SAFETY: Standard public CoreGraphics window list query including minimized/other-Space apps.
    let Some(list) = (unsafe {
        CfOwned::from_raw(CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_EXCLUDE_DESKTOP,
            0,
        ))
    }) else {
        return apps;
    };

    // SAFETY: `list` is a valid CFArray of CFDictionary entries.
    unsafe {
        let count = CFArrayGetCount(list.as_ptr());
        for i in 0..count {
            let entry = CFArrayGetValueAtIndex(list.as_ptr(), i);
            if entry.is_null() {
                continue;
            }
            let layer = cf_to_i64(CFDictionaryGetValue(entry, kCGWindowLayer)).unwrap_or(1);
            if layer != 0 {
                continue;
            }
            let Some(pid) = cf_to_i32(CFDictionaryGetValue(entry, kCGWindowOwnerPID)) else {
                continue;
            };
            if pid <= 0 || pid == self_pid {
                continue;
            }
            let name =
                cf_to_string(CFDictionaryGetValue(entry, kCGWindowOwnerName)).unwrap_or_default();
            apps.entry(pid).or_insert(name);
        }
    }
    apps
}

/// Inspects an `AXUIElement` window and builds `WindowInfo` if it is a normal manageable window.
pub(crate) fn inspect_ax_window(
    id: WindowId,
    element: CFTypeRef,
    app_name: &str,
    monitors: &[MonitorInfo],
) -> Option<WindowInfo> {
    let role = copy_attr(element, "AXRole").and_then(|v| unsafe { cf_to_string(v.as_ptr()) })?;
    if role != "AXWindow" {
        return None;
    }
    let minimized = copy_attr(element, "AXMinimized")
        .and_then(|v| unsafe { cf_to_bool(v.as_ptr()) })
        .unwrap_or(false);
    if minimized {
        return None;
    }
    let subrole = copy_attr(element, "AXSubrole")
        .and_then(|v| unsafe { cf_to_string(v.as_ptr()) })
        .unwrap_or_default();
    let title = copy_attr(element, "AXTitle")
        .and_then(|v| unsafe { cf_to_string(v.as_ptr()) })
        .unwrap_or_default();
    let rect = get_window_rect(element)?;
    let monitor = nearest_monitor(rect, monitors);
    let floating_hint = subrole != "AXStandardWindow";

    Some(WindowInfo {
        id,
        process: app_name.to_owned(),
        class: subrole,
        title,
        monitor,
        floating_hint,
    })
}

/// Returns the `AXWindow` elements owned by `pid`.
pub(crate) fn windows_for_pid(pid: i32) -> Vec<CfOwned> {
    let mut out = Vec::new();
    // SAFETY: `AXUIElementCreateApplication` follows the Create rule.
    let Some(app) = (unsafe { CfOwned::from_raw(AXUIElementCreateApplication(pid)) }) else {
        return out;
    };
    let Some(arr) = copy_attr(app.as_ptr(), "AXWindows") else {
        return out;
    };
    // SAFETY: Validates runtime CFArray type before calling `CFArrayGetCount`.
    unsafe {
        if CFGetTypeID(arr.as_ptr()) != CFArrayGetTypeID() {
            return out;
        }
        let count = CFArrayGetCount(arr.as_ptr());
        for i in 0..count {
            let item = CFArrayGetValueAtIndex(arr.as_ptr(), i);
            if let Some(owned) = CfOwned::retain(item) {
                out.push(owned);
            }
        }
    }
    out
}

pub(crate) fn nearest_monitor(rect: Rect, monitors: &[MonitorInfo]) -> MonitorId {
    let (cx, cy) = rect.center_x2();
    monitors
        .iter()
        .min_by_key(|m| {
            let (mx, my) = m.work_area.center_x2();
            (cx - mx).abs() + (cy - my).abs()
        })
        .map_or(MonitorId(0), |m| m.id)
}

pub(crate) fn apply_layout(placements: &[WindowPlacement], elements: &HashMap<WindowId, CfOwned>) {
    for p in placements {
        if let Some(el) = elements.get(&p.id) {
            set_window_rect(el.as_ptr(), p.rect);
        }
    }
}
