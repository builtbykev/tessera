use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

/// Enables `PerMonitorV2` DPI awareness so multi-monitor setups with mixed scaling
/// (e.g., 100% + 150%) report true physical pixel coordinates.
pub(crate) fn enable_per_monitor_v2_dpi() {
    // SAFETY: `SetProcessDpiAwarenessContext` is safe to call once at process startup
    // with the predefined constant `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}
