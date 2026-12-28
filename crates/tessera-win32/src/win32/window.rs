use std::ffi::c_void;
use std::path::Path;

use crate::journal::HiddenWindowEntry;
use tessera_core::{HideMethod, MinSize, MonitorId, Rect, WindowId, WindowInfo, WindowPlacement};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, FILETIME, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CLOAKED,
    DWMWA_COLOR_DEFAULT, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, BringWindowToTop, DeferWindowPos, EndDeferWindowPos, EnumWindows,
    GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, PostMessageW, SetForegroundWindow, SetWindowPlacement,
    SetWindowPos, ShowWindow, ShowWindowAsync, GWL_EXSTYLE, GWL_STYLE, GW_OWNER, HWND_TOP,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_RESTORE, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, WINDOWPLACEMENT, WM_CLOSE,
    WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_EX_DLGMODALFRAME, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_POPUP, WS_THICKFRAME,
};

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned Win32 kernel handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Known Windows Shell / system classes that must never be tiled or hidden.
const IGNORED_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "TaskListThumbnailWnd",
    "NotifyIconOverflowWindow",
    "MultitaskingViewFrame",
    "Windows.UI.Core.CoreWindow",
    "ForegroundStaging",
    "ApplicationManager_DesktopShellWindow",
    "Shell_InputSwitchTopLevelWindow",
    "EdgeUiInputTopWndClass",
    "TesseraMessageWindow",
];

pub(crate) fn hwnd_from_id(id: WindowId) -> HWND {
    HWND(id.0 as *mut c_void)
}

pub(crate) fn id_from_hwnd(hwnd: HWND) -> WindowId {
    WindowId(hwnd.0 as isize)
}

pub(crate) fn is_valid_window(id: WindowId) -> bool {
    let hwnd = hwnd_from_id(id);
    // SAFETY: Read-only window validity check on `hwnd`.
    unsafe { IsWindow(hwnd).as_bool() }
}

/// Fast check whether `hwnd` is an alive, unowned top-level window from another process that
/// might finish initializing shortly (e.g., Firefox/Chrome cold start or a cloaked UWP app).
pub(crate) fn is_pending_toplevel(hwnd: HWND) -> bool {
    // SAFETY: Read-only Win32 queries on `hwnd`.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.0.is_null() {
                return false;
            }
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if (style & WS_CHILD.0) != 0 {
            return false;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let is_tool = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
        let is_app = (ex_style & WS_EX_APPWINDOW.0) != 0;
        let is_noactivate = (ex_style & WS_EX_NOACTIVATE.0) != 0;
        if (is_tool && !is_app) || is_noactivate {
            return false;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let class = get_window_class(hwnd);
        !(class.is_empty()
            || IGNORED_CLASSES
                .iter()
                .any(|&c| c.eq_ignore_ascii_case(&class)))
    }
}

pub(crate) fn monitor_of_window(hwnd: HWND) -> MonitorId {
    // SAFETY: `MonitorFromWindow` is safe on any HWND and returns a valid nearest HMONITOR.
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    MonitorId(hmon.0 as isize)
}

pub(crate) fn is_iconic_or_zoomed(hwnd: HWND) -> bool {
    // SAFETY: Read-only Win32 window state checks.
    unsafe { IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() }
}

/// Returns the visible screen-space bounding box of `hwnd` (using `DWMWA_EXTENDED_FRAME_BOUNDS`
/// so Windows 10/11 invisible drop shadows do not skew mouse-drag resize math).
pub(crate) fn get_window_visible_rect(hwnd: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: Read-only DWM / Win32 rect query with valid out-pointer.
    let ok = unsafe {
        if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            std::ptr::from_mut(&mut rect).cast::<c_void>(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top;

        if dwm_ok {
            true
        } else {
            GetWindowRect(hwnd, &mut rect).is_ok()
        }
    };

    if !ok {
        return None;
    }

    let r = Rect::new(
        rect.left,
        rect.top,
        rect.right.saturating_sub(rect.left),
        rect.bottom.saturating_sub(rect.top),
    );
    r.is_valid().then_some(r)
}

/// Checks once whether Tessera itself is running elevated (standard deployment is non-elevated).
pub(crate) fn is_self_elevated() -> bool {
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle that does not need closing.
    let proc_handle = unsafe { GetCurrentProcess() };
    is_handle_elevated(proc_handle).unwrap_or(false)
}

/// Enumerates all currently visible, manageable top-level windows.
pub(crate) fn enumerate_manageable_windows(self_elevated: bool) -> Vec<WindowInfo> {
    struct Ctx {
        self_elevated: bool,
        out: Vec<WindowInfo>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx_ptr = lparam.0 as *mut Ctx;
        if ctx_ptr.is_null() {
            return BOOL(0);
        }
        // SAFETY: `ctx_ptr` points to the stack-local `Ctx` during synchronous `EnumWindows`.
        let ctx = unsafe { &mut *ctx_ptr };
        if let Some(info) = inspect_window(hwnd, ctx.self_elevated) {
            ctx.out.push(info);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        self_elevated,
        out: Vec::new(),
    };
    let ptr = std::ptr::from_mut(&mut ctx).cast::<c_void>();

    // SAFETY: `EnumWindows` executes `callback` synchronously on the current thread.
    let _ = unsafe { EnumWindows(Some(callback), LPARAM(ptr as isize)) };
    ctx.out
}

/// Inspects a Win32 window and returns `Some(WindowInfo)` only if it is safe and appropriate
/// for Tessera to manage. Returns `None` for cloaked, system, elevated (UIPI), or fullscreen windows.
pub(crate) fn inspect_window(hwnd: HWND, self_elevated: bool) -> Option<WindowInfo> {
    // SAFETY: Read-only Win32 window inspection queries on `hwnd`.
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool()
        {
            return None;
        }

        // Skip cloaked UWP/VirtualDesktop windows (invisible to the user on Windows 10/11).
        let mut cloaked: u32 = 0;
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            std::ptr::from_mut(&mut cloaked).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        if dwm_ok.is_ok() && cloaked != 0 {
            return None;
        }

        // Skip owned windows (sub-dialogs, popups, tooltips owned by a parent app window).
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.0.is_null() {
                return None;
            }
        }

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;

        if (style & WS_CHILD.0) != 0 {
            return None;
        }

        let is_tool = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
        let is_app = (ex_style & WS_EX_APPWINDOW.0) != 0;
        let is_noactivate = (ex_style & WS_EX_NOACTIVATE.0) != 0;

        if (is_tool && !is_app) || is_noactivate {
            return None;
        }

        let class = get_window_class(hwnd);
        if class.is_empty()
            || IGNORED_CLASSES
                .iter()
                .any(|&c| c.eq_ignore_ascii_case(&class))
        {
            return None;
        }

        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);
        if width <= 0 || height <= 0 {
            return None;
        }

        // Skip exclusive / borderless fullscreen apps (e.g., games, fullscreen video).
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mon_info).as_bool() {
            let m = mon_info.rcMonitor;
            let covers_monitor = rect.left <= m.left
                && rect.top <= m.top
                && rect.right >= m.right
                && rect.bottom >= m.bottom;
            let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
            if covers_monitor && !has_caption {
                return None;
            }
        }

        // Query owning process: enforce UIPI compliance by ignoring elevated windows when unprivileged.
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }

        let proc_handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => HandleGuard(h),
            Err(_) => {
                // Access denied typically means a higher-privilege or protected system process.
                return None;
            }
        };

        if !self_elevated && is_handle_elevated(proc_handle.0).unwrap_or(true) {
            return None;
        }

        let process = get_process_basename(proc_handle.0);
        let title = get_window_title(hwnd);

        let is_dialog = (ex_style & WS_EX_DLGMODALFRAME.0) != 0;
        let is_popup_only = (style & WS_POPUP.0) != 0 && (style & WS_THICKFRAME.0) == 0;
        let is_non_resizable = (style & WS_THICKFRAME.0) == 0;
        let floating_hint = is_dialog || is_popup_only || is_non_resizable;

        Some(WindowInfo {
            id: id_from_hwnd(hwnd),
            process,
            class,
            title,
            monitor: MonitorId(hmon.0 as isize),
            floating_hint,
        })
    }
}

/// Tolerance in pixels before treating a window's post-layout size as a Windows minimum-size floor.
const MIN_SIZE_TOLERANCE_PX: i32 = 4;

/// Applies an entire workspace layout atomically in a single compositor frame using
/// `BeginDeferWindowPos` / `DeferWindowPos` / `EndDeferWindowPos`, compensating for
/// Windows 10/11 invisible DWM drop-shadow margins.
///
/// Responsive windows are positioned synchronously (no `SWP_ASYNCWINDOWPOS`) to eliminate
/// multi-frame center-screen flashing; hung windows fall back to `SWP_ASYNCWINDOWPOS`
/// (detected via `IsHungAppWindow`) so an unresponsive app can never freeze Tessera.
///
/// Returns observed minimum sizes (`MinSize`) for any synchronous windows that Windows refused
/// to shrink to their target slot (e.g., Office apps enforcing `WM_GETMINMAXINFO`), so the core
/// engine can safely borrow spare space from flexible neighboring tiles without DLL injection.
unsafe fn restore_zoomed_no_activate(hwnd: HWND, hung: bool) {
    if hung {
        // SAFETY: Non-blocking restore for unresponsive windows.
        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
        return;
    }
    // Use `SetWindowPlacement(SW_SHOWNOACTIVATE)` so un-maximizing an unfocused window never
    // steals keyboard focus.
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: `wp.length` matches struct size and `hwnd` is a valid window.
    unsafe {
        if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            wp.showCmd = SW_SHOWNOACTIVATE.0 as u32;
            let _ = SetWindowPlacement(hwnd, &wp);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

pub(crate) fn apply_layout(placements: &[WindowPlacement]) -> Vec<(WindowId, MinSize)> {
    if placements.is_empty() {
        return Vec::new();
    }

    let mut prepared: Vec<(HWND, WindowId, Rect, Rect, bool, bool)> =
        Vec::with_capacity(placements.len());
    for p in placements {
        let hwnd = hwnd_from_id(p.id);
        // SAFETY: Read-only window state checks on `hwnd`.
        let (is_hung, was_zoomed) = unsafe {
            if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                continue;
            }
            let hung = IsHungAppWindow(hwnd).as_bool();
            let zoomed = IsZoomed(hwnd).as_bool();
            if zoomed {
                restore_zoomed_no_activate(hwnd, hung);
            }
            (hung, zoomed)
        };
        let adjusted = if is_hung && was_zoomed {
            p.rect
        } else {
            compensate_dwm_borders(hwnd, p.rect)
        };
        prepared.push((hwnd, p.id, p.rect, adjusted, is_hung, was_zoomed));
    }

    if prepared.is_empty() {
        return Vec::new();
    }

    let base_flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;

    // SAFETY: Standard Win32 `BeginDeferWindowPos` -> `DeferWindowPos` -> `EndDeferWindowPos` batch.
    unsafe {
        let mut applied_batch = false;
        if let Ok(mut hdwp) = BeginDeferWindowPos(prepared.len() as i32) {
            let mut batch_ok = true;
            for &(hwnd, _, _, r, is_hung, _) in &prepared {
                let flags = if is_hung {
                    base_flags | SWP_ASYNCWINDOWPOS
                } else {
                    base_flags
                };
                if let Ok(next) = DeferWindowPos(
                    hdwp,
                    hwnd,
                    HWND::default(),
                    r.x,
                    r.y,
                    r.width,
                    r.height,
                    flags,
                ) {
                    hdwp = next;
                } else {
                    batch_ok = false;
                    break;
                }
            }
            if batch_ok && EndDeferWindowPos(hdwp).is_ok() {
                applied_batch = true;
            }
        }

        if !applied_batch {
            // Safe fallback if a single window closed mid-batch: position remaining windows individually.
            for &(hwnd, _, _, r, is_hung, _) in &prepared {
                if IsWindow(hwnd).as_bool() {
                    let flags = if is_hung {
                        base_flags | SWP_ASYNCWINDOWPOS
                    } else {
                        base_flags
                    };
                    let _ = SetWindowPos(hwnd, HWND::default(), r.x, r.y, r.width, r.height, flags);
                }
            }
        }
    }

    // Read-only post-layout check: detect windows that refused to shrink below their native
    // Windows minimum size (`WM_GETMINMAXINFO`). Skip hung/async windows and windows just
    // restored from maximized (`was_zoomed`) so restore animations never pollute `min_size`.
    let mut overflows = Vec::new();
    for &(hwnd, id, target, _, is_hung, was_zoomed) in &prepared {
        if is_hung || was_zoomed {
            continue;
        }
        if let Some(actual) = get_window_visible_rect(hwnd) {
            let min_w = if actual.width > target.width.saturating_add(MIN_SIZE_TOLERANCE_PX) {
                actual.width
            } else {
                0
            };
            let min_h = if actual.height > target.height.saturating_add(MIN_SIZE_TOLERANCE_PX) {
                actual.height
            } else {
                0
            };
            if min_w > 0 || min_h > 0 {
                overflows.push((
                    id,
                    MinSize {
                        width: min_w,
                        height: min_h,
                    },
                ));
            }
        }
    }
    overflows
}

/// Compensates for Windows 10/11 invisible drop-shadow borders so visible window edges
/// align cleanly to the configured pixel gaps.
fn compensate_dwm_borders(hwnd: HWND, target: Rect) -> Rect {
    let mut win_rect = RECT::default();
    let mut frame_rect = RECT::default();

    // SAFETY: Both structs are valid out-pointers with exact sizes.
    let ok = unsafe {
        GetWindowRect(hwnd, &mut win_rect).is_ok()
            && DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                std::ptr::from_mut(&mut frame_rect).cast::<c_void>(),
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok()
    };

    if !ok || frame_rect.right <= frame_rect.left || frame_rect.bottom <= frame_rect.top {
        return target;
    }

    let left_margin = frame_rect.left.saturating_sub(win_rect.left).clamp(0, 32);
    let top_margin = frame_rect.top.saturating_sub(win_rect.top).clamp(0, 32);
    let right_margin = win_rect.right.saturating_sub(frame_rect.right).clamp(0, 32);
    let bottom_margin = win_rect
        .bottom
        .saturating_sub(frame_rect.bottom)
        .clamp(0, 32);

    Rect::new(
        target.x.saturating_sub(left_margin),
        target.y.saturating_sub(top_margin),
        target
            .width
            .saturating_add(left_margin)
            .saturating_add(right_margin),
        target
            .height
            .saturating_add(top_margin)
            .saturating_add(bottom_margin),
    )
}

pub(crate) fn show_window(id: WindowId) {
    let hwnd = hwnd_from_id(id);
    // SAFETY: `IsWindow` guards handle validity before calling `ShowWindowAsync`.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let cmd = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOWNOACTIVATE
        };
        let _ = ShowWindowAsync(hwnd, cmd);
    }
}

pub(crate) fn hide_window(id: WindowId, method: HideMethod) {
    let hwnd = hwnd_from_id(id);
    // SAFETY: `IsWindow` guards handle validity before calling `ShowWindowAsync`.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let cmd = match method {
            HideMethod::Hide => SW_HIDE,
            HideMethod::Minimize => SW_SHOWMINNOACTIVE,
        };
        let _ = ShowWindowAsync(hwnd, cmd);
    }
}

pub(crate) fn focus_window(id: WindowId) {
    let hwnd = hwnd_from_id(id);
    // SAFETY: `IsWindow` guards handle validity before focusing.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub(crate) fn raise_window(id: WindowId) {
    let hwnd = hwnd_from_id(id);
    // SAFETY: `IsWindow` guards handle validity before raising Z-order.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub(crate) fn close_window(id: WindowId) {
    let hwnd = hwnd_from_id(id);
    // SAFETY: Posts a clean `WM_CLOSE` message so the app can prompt to save unsaved work.
    unsafe {
        if IsWindow(hwnd).as_bool() {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Applies or resets the native Windows 11 window border color via `DWMWA_BORDER_COLOR`.
/// Zero overlays, zero injection, zero CPU overhead; silently ignored on Windows 10.
pub(crate) fn set_window_border_color(id: WindowId, rgb: Option<[u8; 3]>) {
    let hwnd = hwnd_from_id(id);
    let colorref: u32 = match rgb {
        Some([r, g, b]) => u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16),
        None => DWMWA_COLOR_DEFAULT,
    };
    // SAFETY: `IsWindow` guards handle validity and `colorref` is a valid 4-byte COLORREF out-param.
    unsafe {
        if IsWindow(hwnd).as_bool() {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                std::ptr::from_ref(&colorref).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

fn process_creation_time(proc_handle: HANDLE) -> Option<u64> {
    let mut created = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: `proc_handle` is valid and all four `FILETIME` out-pointers are writable.
    let ok =
        unsafe { GetProcessTimes(proc_handle, &mut created, &mut exit, &mut kernel, &mut user) };
    ok.ok()
        .map(|()| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn window_process_identity(hwnd: HWND) -> Option<(u32, u64)> {
    let mut pid: u32 = 0;
    // SAFETY: Valid writable out-pointer for owning PID.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    // SAFETY: Limited read-only query of the owning process start time.
    let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let _guard = HandleGuard(proc_handle);
    let created = process_creation_time(proc_handle)?;
    Some((pid, created))
}

/// Captures `(hwnd, pid, proc_created)` snapshots for currently hidden windows so emergency
/// restoration can verify handle ownership and never unhide recycled `HWND`s.
pub(crate) fn snapshot_hidden_entries(ids: &[WindowId]) -> Vec<HiddenWindowEntry> {
    let mut entries = Vec::with_capacity(ids.len());
    for &id in ids {
        let hwnd = hwnd_from_id(id);
        // SAFETY: Checks `IsWindow` before querying PID and process creation time.
        if unsafe { !IsWindow(hwnd).as_bool() } {
            continue;
        }
        if let Some((pid, proc_created)) = window_process_identity(hwnd) {
            entries.push(HiddenWindowEntry {
                hwnd: id.0,
                pid,
                proc_created,
            });
        }
    }
    entries
}

/// Synchronous, hang-safe emergency restoration used by the panic hook, shutdown handler,
/// and `tessera restore`. Verifies `(pid, proc_created)` before calling `ShowWindow`.
pub(crate) fn restore_windows_emergency(entries: &[HiddenWindowEntry]) -> usize {
    let mut restored = 0usize;
    for &entry in entries {
        let hwnd = hwnd_from_id(entry.window_id());
        // SAFETY: Checks `IsWindow` and verifies owning process identity before showing.
        unsafe {
            if !IsWindow(hwnd).as_bool() {
                continue;
            }
            let Some((pid, created)) = window_process_identity(hwnd) else {
                continue;
            };
            if pid != entry.pid || created != entry.proc_created {
                continue;
            }
            let cmd = if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOWNOACTIVATE
            };
            if IsHungAppWindow(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, cmd);
            } else {
                let _ = ShowWindow(hwnd, cmd);
            }
            restored += 1;
        }
    }
    restored
}

fn is_handle_elevated(proc_handle: HANDLE) -> Option<bool> {
    let mut token = HANDLE::default();
    // SAFETY: `proc_handle` is a valid process handle and `token` is an out-pointer.
    let ok = unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token) };
    if ok.is_err() {
        return None;
    }
    let _guard = HandleGuard(token);

    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    // SAFETY: `elevation` buffer matches `std::mem::size_of::<TOKEN_ELEVATION>()`.
    let info_ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast::<c_void>()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    info_ok.ok().map(|()| elevation.TokenIsElevated != 0)
}

fn get_process_basename(proc_handle: HANDLE) -> String {
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is a writable UTF-16 buffer of length `len`.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    if ok.is_err() || len == 0 {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    Path::new(&full)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(full)
}

fn get_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: `buf` is a valid writable UTF-16 buffer.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
}

fn get_window_title(hwnd: HWND) -> String {
    // SAFETY: Read-only query on `hwnd`.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let cap = (len as usize).min(512) + 1;
    let mut buf = vec![0u16; cap];
    // SAFETY: `buf` is allocated with `cap` UTF-16 code units.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..(copied as usize).min(buf.len())])
}
