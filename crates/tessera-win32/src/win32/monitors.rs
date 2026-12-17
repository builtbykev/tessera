use tessera_core::{MonitorId, MonitorInfo, Rect};
use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

/// Enumerates all currently active display monitors and their usable work areas (excluding taskbars).
pub(crate) fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let ptr = std::ptr::from_mut(&mut monitors).cast::<std::ffi::c_void>();

    // SAFETY: `enum_monitor_proc` runs synchronously during `EnumDisplayMonitors`,
    // so `monitors` remains validly borrowed for the entire duration of the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitor_proc),
            LPARAM(ptr as isize),
        )
    };

    // Keep deterministic ordering: primary monitor first, then left-to-right, top-to-bottom.
    monitors.sort_by_key(|m| (!m.primary, m.work_area.x, m.work_area.y));
    monitors
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list_ptr = lparam.0 as *mut Vec<MonitorInfo>;
    if list_ptr.is_null() {
        return BOOL(0);
    }

    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };

    // SAFETY: `info.cbSize` is initialized properly and `hmonitor` was provided by Windows.
    if unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
        let rc = info.rcWork;
        let work_area = Rect::new(
            rc.left,
            rc.top,
            rc.right.saturating_sub(rc.left),
            rc.bottom.saturating_sub(rc.top),
        );
        if work_area.is_valid() {
            // SAFETY: `list_ptr` points to the stack-local `Vec<MonitorInfo>` in `enumerate_monitors`.
            let list = unsafe { &mut *list_ptr };
            list.push(MonitorInfo {
                id: MonitorId(hmonitor.0 as isize),
                work_area,
                primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
    }

    BOOL(1)
}
