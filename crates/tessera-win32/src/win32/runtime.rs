use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tessera_config::{KeybindingConfig, TesseraConfig, DEFAULT_CONFIG_YAML};
use tessera_core::{Command, PlatformCommand, TesseraEngine, WindowId};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, WPARAM,
};
use windows::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetWindowTextW, KillTimer, LoadIconW,
    LoadImageW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, HICON,
    IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, MB_ICONINFORMATION, MB_OK, MF_CHECKED,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, OBJID_WINDOW, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, SPI_SETWORKAREA, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WINDOW_EX_STYLE,
    WINDOW_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_COMMAND, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_HOTKEY, WM_NULL, WM_POWERBROADCAST,
    WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
};

use crate::journal::{HiddenWindowEntry, RecoveryJournal};
use crate::win32::{autostart, dpi, monitors, window};
use crate::{AutostartStatus, PlatformError};

const CONTROL_WINDOW_CLASS: &str = "TesseraMessageWindow";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

const WM_APP_WINEVENT: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_CTRL_QUIT: u32 = WM_APP + 3;

const TRAY_ICON_ID: u32 = 1;
const MENU_OPEN_FOLDER: usize = 1000;
const MENU_RELOAD: usize = 1001;
const MENU_RESET_CONFIG: usize = 1002;
const MENU_PAUSE: usize = 1003;
const MENU_AUTOSTART: usize = 1004;
const MENU_RESTORE: usize = 1005;
const MENU_QUIT: usize = 1006;

/// Suppression window preventing async `ShowWindowAsync(SW_HIDE)` feedback/bounce races.
const SELF_HIDE_SUPPRESSION: Duration = Duration::from_millis(250);

/// Global control window handle so `WinEventHook` callbacks & Ctrl+C handler can post messages safely.
static CONTROL_HWND: AtomicIsize = AtomicIsize::new(0);
/// Global emergency list of currently hidden windows (with PID + creation time) for panic recovery.
static LIVE_HIDDEN_ENTRIES: OnceLock<Mutex<Vec<HiddenWindowEntry>>> = OnceLock::new();
static OWNS_INSTANCE: AtomicBool = AtomicBool::new(false);
static JOURNAL_PATH: OnceLock<PathBuf> = OnceLock::new();
/// Dynamic `TaskbarCreated` message ID (sent when `explorer.exe` restarts).
static TASKBAR_CREATED_MSG: OnceLock<u32> = OnceLock::new();

fn live_hidden_store() -> &'static Mutex<Vec<HiddenWindowEntry>> {
    LIVE_HIDDEN_ENTRIES.get_or_init(|| Mutex::new(Vec::new()))
}

fn update_live_hidden(entries: &[HiddenWindowEntry]) {
    if let Ok(mut guard) = live_hidden_store().lock() {
        guard.clear();
        guard.extend_from_slice(entries);
    }
}

/// Called from the global panic hook (or re-entrant `WM_ENDSESSION`) before aborting.
/// Only runs if this process actually owns the single-instance mutex so a crashing second
/// instance can never unhide windows or delete `state.json` owned by the live instance.
pub(crate) fn emergency_restore_all(journal_path: &Path) {
    if !OWNS_INSTANCE.load(Ordering::Acquire) {
        return;
    }
    // Restore already-captured live entries FIRST (before any disk I/O allocation) and use
    // `try_lock()` so panicking while holding the mutex never deadlocks.
    if let Ok(guard) = live_hidden_store().try_lock() {
        if !guard.is_empty() {
            let _ = window::restore_windows_emergency(&guard);
        }
    }
    let journal = RecoveryJournal::new(journal_path.to_path_buf());
    if let Ok(disk_entries) = journal.load_hidden() {
        if !disk_entries.is_empty() {
            let _ = window::restore_windows_emergency(&disk_entries);
        }
    }
    let _ = journal.clear();
}

struct SingleInstanceGuard(HANDLE);

impl SingleInstanceGuard {
    /// Acquires the single-instance mutex. If a *different* (e.g. older) Tessera version
    /// is currently running, cleanly asks it to restore windows & exit so updates happen
    /// seamlessly with a single double-click. If the *same* version is already running,
    /// displays a clear informational dialog and returns `AlreadyRunning`.
    fn acquire_or_replace() -> Result<Self, PlatformError> {
        if let Some(guard) = Self::try_acquire()? {
            return Ok(guard);
        }

        let current_title = format!("Tessera {APP_VERSION}");
        if let Some((old_hwnd, old_title)) = find_running_control_window() {
            if old_title == current_title {
                show_info_dialog(
                    "Tessera",
                    &format!("Tessera v{APP_VERSION} is already running in your system tray."),
                );
                return Err(PlatformError::AlreadyRunning);
            }

            // Different version is running (e.g., user launched an updated tessera.exe):
            // ask the older instance to cleanly restore windows and exit.
            // SAFETY: `old_hwnd` belongs to an existing Tessera control window.
            let _ = unsafe { PostMessageW(old_hwnd, WM_APP_CTRL_QUIT, WPARAM(0), LPARAM(0)) };

            for _ in 0..80 {
                std::thread::sleep(Duration::from_millis(50));
                if let Some(guard) = Self::try_acquire()? {
                    return Ok(guard);
                }
            }
        }

        show_info_dialog(
            "Tessera",
            "Another instance of Tessera is already running. Please close it via the system tray first.",
        );
        Err(PlatformError::AlreadyRunning)
    }

    fn try_acquire() -> Result<Option<Self>, PlatformError> {
        let name = to_wide_null(OsStr::new("Local\\TesseraSingleInstanceMutex"));
        // SAFETY: `name` is null-terminated UTF-16; returned handle is owned by `SingleInstanceGuard`.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.map_err(|e| {
            PlatformError::Win32 {
                operation: "CreateMutexW",
                detail: e.to_string(),
            }
        })?;

        // SAFETY: `GetLastError` immediately inspects the result of `CreateMutexW` on this thread.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: Close the duplicate handle before returning.
            let _ = unsafe { CloseHandle(handle) };
            return Ok(None);
        }

        Ok(Some(Self(handle)))
    }
}

fn find_running_control_window() -> Option<(HWND, String)> {
    let class_w = to_wide_null(OsStr::new(CONTROL_WINDOW_CLASS));
    // SAFETY: `class_w` is null-terminated UTF-16.
    let hwnd = unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) }.ok()?;
    if hwnd.0.is_null() {
        return None;
    }
    let mut buf = [0u16; 128];
    // SAFETY: `buf` is a valid writable UTF-16 buffer.
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let title = if len > 0 {
        String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
    } else {
        String::new()
    };
    Some((hwnd, title))
}

fn show_info_dialog(title: &str, body: &str) {
    let title_w = to_wide_null(OsStr::new(title));
    let body_w = to_wide_null(OsStr::new(body));
    // SAFETY: Standard Win32 informational dialog with null-terminated UTF-16 strings.
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        OWNS_INSTANCE.store(false, Ordering::Release);
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid mutex handle owned exclusively by this guard.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

struct ControlWindowGuard(HWND);

impl Drop for ControlWindowGuard {
    fn drop(&mut self) {
        CONTROL_HWND.store(0, Ordering::Release);
        if !self.0 .0.is_null() {
            // SAFETY: `self.0` is our owned message window created in `create_control_window`.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
}

struct WinEventHookGuard(HWINEVENTHOOK);

impl Drop for WinEventHookGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an active hook handle created by `SetWinEventHook`.
            let _ = unsafe { UnhookWinEvent(self.0) };
        }
    }
}

struct HotkeyRegistry {
    hwnd: HWND,
    bindings: HashMap<i32, Command>,
}

impl HotkeyRegistry {
    fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            bindings: HashMap::new(),
        }
    }

    fn apply(&mut self, keybindings: &[KeybindingConfig]) {
        self.clear();
        for (idx, kb) in keybindings.iter().enumerate() {
            let id = (idx as i32) + 1;
            let mods = HOT_KEY_MODIFIERS(kb.hotkey.modifiers.to_win32_bits()) | MOD_NOREPEAT;
            // SAFETY: `self.hwnd` is our owned message window; `RegisterHotKey` does not
            // intercept normal keystrokes (unlike `WH_KEYBOARD_LL`).
            let ok = unsafe { RegisterHotKey(self.hwnd, id, mods, kb.hotkey.key.0) };
            if ok.is_ok() {
                self.bindings.insert(id, kb.command.clone());
            } else {
                eprintln!(
                    "[tessera] warning: could not register hotkey `{}` (already in use by another app or Windows)",
                    kb.raw_keys
                );
            }
        }
    }

    fn clear(&mut self) {
        for &id in self.bindings.keys() {
            // SAFETY: Unregisters hotkey IDs previously registered on `self.hwnd`.
            let _ = unsafe { UnregisterHotKey(self.hwnd, id) };
        }
        self.bindings.clear();
    }

    fn command_for(&self, id: i32) -> Option<Command> {
        self.bindings.get(&id).cloned()
    }
}

impl Drop for HotkeyRegistry {
    fn drop(&mut self) {
        self.clear();
    }
}

struct TrayIconGuard {
    hwnd: HWND,
    enabled: bool,
    active: bool,
}

impl TrayIconGuard {
    fn new(hwnd: HWND, enabled: bool) -> Self {
        let mut guard = Self {
            hwnd,
            enabled,
            active: false,
        };
        if enabled {
            guard.add();
        }
        guard
    }

    fn add(&mut self) {
        if self.active {
            return;
        }
        let nid = build_tray_data(self.hwnd);
        // SAFETY: `nid` has valid `cbSize` and `hWnd`.
        if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            self.active = true;
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if enabled {
            self.add();
        } else {
            self.remove();
        }
    }

    fn readd(&mut self) {
        if self.enabled {
            self.active = false;
            self.add();
        }
    }

    fn remove(&mut self) {
        if !self.active {
            return;
        }
        let nid = build_tray_data(self.hwnd);
        // SAFETY: Deletes the tray icon registered for `self.hwnd`.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        self.active = false;
    }
}

impl Drop for TrayIconGuard {
    fn drop(&mut self) {
        self.remove();
    }
}

fn load_app_tray_icon() -> HICON {
    // SAFETY: Loads the shared embedded Resource ID 1 (`assets/tessera.ico`) at 16x16 for the
    // system tray (`LR_SHARED` caches the handle in Windows so it never leaks GDI handles).
    // Falls back cleanly to `IDI_APPLICATION` if no resource is embedded (e.g. unit tests).
    unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        if let Ok(handle) = LoadImageW(
            hinstance,
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTCOLOR | LR_SHARED,
        ) {
            if !handle.is_invalid() {
                return HICON(handle.0);
            }
        }
        LoadIconW(HINSTANCE::default(), IDI_APPLICATION).unwrap_or_default()
    }
}

fn build_tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: load_app_tray_icon(),
        ..Default::default()
    };

    let tip = format!("Tessera v{APP_VERSION}");
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }
    nid
}

const TIMER_SETTLE_ID: usize = 1;
const SETTLE_CHECK_INTERVAL_MS: u32 = 200;
const SETTLE_WINDOW_DURATION: Duration = Duration::from_secs(3);
const SETTLE_MAX_CHECKS: u8 = 15;
const SETTLE_DRIFT_THRESHOLD_PX: i32 = 6;

struct RuntimeState {
    engine: TesseraEngine,
    hotkeys: HotkeyRegistry,
    tray: TrayIconGuard,
    journal: RecoveryJournal,
    ctrl_hwnd: HWND,
    app_dir: PathBuf,
    config_path: PathBuf,
    self_elevated: bool,
    /// Windows recently hidden by Tessera so async `HIDE` / `MINIMIZE` / `FOREGROUND`
    /// feedback events cannot cause spurious window removal or workspace bounce-back.
    suppressed_hides: HashMap<WindowId, Instant>,
    /// Newly opened windows watched briefly via a self-cancelling timer (0% idle CPU) to catch
    /// browsers like Firefox that overwrite their tiled rect during startup or upgrade from a
    /// non-resizable splash frame to a normal tiled window.
    settling_windows: HashMap<WindowId, (Instant, u8)>,
    settle_timer_active: bool,
    /// Tracks window currently being moved/resized by the user so `handle_settle_tick`
    /// never snaps it back mid-drag.
    dragging_window: Option<WindowId>,
    /// Tracks the window currently displaying Tessera's native DWM focus border so we reset
    /// the previous window cleanly on focus changes, pause, reload, or exit.
    last_bordered: Option<(WindowId, [u8; 3])>,
}

impl RuntimeState {
    fn is_self_hide_suppressed(&mut self, id: WindowId) -> bool {
        let now = Instant::now();
        self.suppressed_hides.retain(|_, until| *until > now);
        self.suppressed_hides.contains_key(&id)
    }

    fn track_settling(&mut self, id: WindowId) {
        self.settling_windows
            .insert(id, (Instant::now() + SETTLE_WINDOW_DURATION, 0));
        if !self.settle_timer_active {
            // SAFETY: Registers a lightweight self-cancelling UI-thread timer on our control window.
            let ok = unsafe {
                SetTimer(
                    self.ctrl_hwnd,
                    TIMER_SETTLE_ID,
                    SETTLE_CHECK_INTERVAL_MS,
                    None,
                )
            };
            self.settle_timer_active = ok != 0;
        }
    }

    fn stop_settle_timer_if_idle(&mut self) {
        if self.settling_windows.is_empty() && self.settle_timer_active {
            // SAFETY: Kills the settle timer when no windows are settling (0.0% idle CPU).
            let _ = unsafe { KillTimer(self.ctrl_hwnd, TIMER_SETTLE_ID) };
            self.settle_timer_active = false;
        }
    }

    fn handle_settle_tick(&mut self) {
        if self.engine.is_paused() {
            self.settling_windows.clear();
            self.stop_settle_timer_if_idle();
            return;
        }

        let now = Instant::now();
        let ids: Vec<WindowId> = self.settling_windows.keys().copied().collect();
        let mut to_remove: Vec<WindowId> = Vec::new();
        let mut cmds: Vec<PlatformCommand> = Vec::new();

        for id in ids {
            if self.dragging_window == Some(id) {
                continue;
            }
            let Some((deadline, checks)) = self.settling_windows.get_mut(&id) else {
                continue;
            };
            if now >= *deadline || *checks >= SETTLE_MAX_CHECKS || !window::is_valid_window(id) {
                to_remove.push(id);
                continue;
            }
            *checks = checks.saturating_add(1);

            let hwnd = window::hwnd_from_id(id);
            if !self.engine.contains_window(id) {
                if let Some(info) = window::inspect_window(hwnd, self.self_elevated) {
                    cmds.extend(self.engine.add_window(&info));
                    if self.engine.contains_window(id) {
                        *checks = 0;
                    }
                }
                continue;
            }
            if self.engine.is_auto_floated(id) {
                if let Some(info) = window::inspect_window(hwnd, self.self_elevated) {
                    if !info.floating_hint {
                        cmds.extend(self.engine.promote_if_resizable(&info));
                        to_remove.push(id);
                    }
                }
                continue;
            }

            if let Some(expected) = self.engine.expected_tiled_rect(id) {
                if let Some(actual) = window::get_window_visible_rect(hwnd) {
                    let drifted = (actual.x - expected.x).abs() >= SETTLE_DRIFT_THRESHOLD_PX
                        || (actual.y - expected.y).abs() >= SETTLE_DRIFT_THRESHOLD_PX
                        || (actual.width - expected.width).abs() >= SETTLE_DRIFT_THRESHOLD_PX
                        || (actual.height - expected.height).abs() >= SETTLE_DRIFT_THRESHOLD_PX;
                    if drifted {
                        cmds.extend(self.engine.reapply_layout_for_window(id));
                    }
                }
            }
        }

        for id in to_remove {
            self.settling_windows.remove(&id);
        }
        self.stop_settle_timer_if_idle();

        if !cmds.is_empty() {
            self.dispatch_platform_commands(cmds);
        }
    }

    fn dispatch_platform_commands(&mut self, cmds: Vec<PlatformCommand>) {
        for cmd in cmds {
            match cmd {
                PlatformCommand::ApplyLayout(placements) => {
                    let overflows = window::apply_layout(&placements);
                    if !overflows.is_empty() {
                        // Single non-recursive pass: safely redistribute spare space from flexible
                        // neighbors when an app enforces a Windows minimum size.
                        for cmd2 in self.engine.report_window_min_sizes(&overflows) {
                            if let PlatformCommand::ApplyLayout(p2) = cmd2 {
                                let _ = window::apply_layout(&p2);
                            }
                        }
                    }
                }
                PlatformCommand::ShowWindow(id) => {
                    self.suppressed_hides.remove(&id);
                    window::show_window(id);
                }
                PlatformCommand::HideWindow { id, method } => {
                    self.suppressed_hides
                        .insert(id, Instant::now() + SELF_HIDE_SUPPRESSION);
                    window::hide_window(id, method);
                }
                PlatformCommand::FocusWindow(id) => window::focus_window(id),
                PlatformCommand::RaiseWindow(id) => window::raise_window(id),
                PlatformCommand::CloseWindow(id) => window::close_window(id),
            }
        }

        let hidden = self.engine.hidden_windows();
        let hidden_entries = window::snapshot_hidden_entries(&hidden);
        update_live_hidden(&hidden_entries);
        if let Err(err) = self.journal.sync_hidden(&hidden_entries) {
            eprintln!("[tessera] warning: failed to update recovery journal: {err}");
        }
        self.sync_focus_border();
    }

    fn sync_focus_border(&mut self) {
        let desired = if self.engine.is_paused() {
            None
        } else {
            self.engine
                .focused_window()
                .zip(self.engine.focused_border_color())
        };
        if desired == self.last_bordered {
            return;
        }
        if let Some((prev_id, _)) = self.last_bordered.take() {
            if desired.map(|(id, _)| id) != Some(prev_id) {
                window::set_window_border_color(prev_id, None);
            }
        }
        if let Some((next_id, rgb)) = desired {
            window::set_window_border_color(next_id, Some(rgb));
            self.last_bordered = Some((next_id, rgb));
        }
    }

    fn clear_focus_border(&mut self) {
        if let Some((prev_id, _)) = self.last_bordered.take() {
            window::set_window_border_color(prev_id, None);
        }
    }

    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            Command::ReloadConfig => self.reload_config(),
            Command::Quit => {
                self.restore_and_quit();
            }
            other => {
                let out = self.engine.execute(other);
                self.dispatch_platform_commands(out);
            }
        }
    }

    fn reload_config(&mut self) {
        match TesseraConfig::load_from_path(&self.config_path) {
            Ok(new_cfg) => {
                self.hotkeys.apply(&new_cfg.keybindings);
                self.tray.set_enabled(new_cfg.show_tray_icon);
                let cmds = self
                    .engine
                    .reload_config(new_cfg.engine, &new_cfg.workspaces);
                self.dispatch_platform_commands(cmds);
                self.sync_focus_border();
                eprintln!("[tessera] config reloaded cleanly.");
            }
            Err(err) => {
                eprintln!(
                    "[tessera] config reload rejected (keeping previous active config): {err}"
                );
            }
        }
    }

    fn reset_config_to_default(&mut self) {
        if let Some(parent) = self.config_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if self.config_path.exists() {
            let mut backup = self.config_path.as_os_str().to_os_string();
            backup.push(".bak");
            if let Err(err) = std::fs::copy(&self.config_path, PathBuf::from(backup)) {
                eprintln!("[tessera] failed to back up config.yaml before reset: {err}");
                return;
            }
        }
        if let Err(err) = std::fs::write(&self.config_path, DEFAULT_CONFIG_YAML) {
            eprintln!("[tessera] failed to reset config.yaml: {err}");
            return;
        }
        self.reload_config();
    }

    fn toggle_autostart(&self) {
        let currently_enabled = matches!(
            autostart::autostart_status(),
            Ok(AutostartStatus::Enabled(_))
        );
        if currently_enabled {
            if let Err(err) = autostart::disable_autostart() {
                eprintln!("[tessera] failed to disable autostart: {err}");
            }
        } else if let Ok(exe) = std::env::current_exe() {
            if let Err(err) = autostart::install_and_enable_autostart(&exe, &self.app_dir) {
                eprintln!("[tessera] failed to enable autostart: {err}");
            }
        }
    }

    fn open_config_folder(&self, hwnd: HWND) {
        let dir = self
            .config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(self.app_dir.as_path());
        autostart::open_folder_in_explorer(hwnd, dir);
    }

    fn restore_all_windows(&mut self) {
        self.clear_focus_border();
        let cmds = self.engine.restore_all_commands();
        self.dispatch_platform_commands(cmds);
    }

    fn restore_and_quit(&mut self) {
        self.restore_all_windows();
        // SAFETY: Signals the Win32 `GetMessageW` loop to exit cleanly.
        unsafe { PostQuitMessage(0) };
    }

    fn handle_win_event(&mut self, event: u32, hwnd: HWND) {
        let id = window::id_from_hwnd(hwnd);
        match event {
            EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED | EVENT_SYSTEM_MINIMIZEEND => {
                if self.is_self_hide_suppressed(id) {
                    return;
                }
                if !self.engine.contains_window(id) {
                    if let Some(info) = window::inspect_window(hwnd, self.self_elevated) {
                        let cmds = self.engine.add_window(&info);
                        self.dispatch_platform_commands(cmds);
                        if self.engine.contains_window(id) {
                            self.track_settling(id);
                        }
                    } else if window::is_pending_toplevel(hwnd) {
                        // Browser/UWP window may still be cloaked or 0x0 during cold start; retry briefly.
                        self.track_settling(id);
                    }
                } else if self.engine.is_auto_floated(id) {
                    if let Some(info) = window::inspect_window(hwnd, self.self_elevated) {
                        let cmds = self.engine.promote_if_resizable(&info);
                        self.dispatch_platform_commands(cmds);
                    }
                }
            }
            EVENT_OBJECT_DESTROY => {
                self.suppressed_hides.remove(&id);
                self.settling_windows.remove(&id);
                self.stop_settle_timer_if_idle();
                let cmds = self.engine.remove_window(id);
                self.dispatch_platform_commands(cmds);
            }
            EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED | EVENT_SYSTEM_MINIMIZESTART => {
                if self.is_self_hide_suppressed(id) {
                    return;
                }
                if !self.engine.is_window_hidden(id) {
                    let cmds = self.engine.remove_window(id);
                    self.dispatch_platform_commands(cmds);
                }
            }
            EVENT_SYSTEM_FOREGROUND => {
                // Ignore transient foreground bounce-back from a window currently being hidden.
                if self.is_self_hide_suppressed(id) || self.engine.is_window_hidden(id) {
                    return;
                }
                // Catch UWP/WinUI apps (e.g., Microsoft Store, Settings) that were still cloaked
                // during `EVENT_OBJECT_SHOW` and first become visible on foreground activation.
                if !self.engine.contains_window(id) {
                    if let Some(info) = window::inspect_window(hwnd, self.self_elevated) {
                        let cmds = self.engine.add_window(&info);
                        self.dispatch_platform_commands(cmds);
                        if self.engine.contains_window(id) {
                            self.track_settling(id);
                        } else {
                            // Ignored window (e.g. Taskmgr.exe rule) now has focus -> clear border.
                            self.clear_focus_border();
                        }
                    } else {
                        if window::is_pending_toplevel(hwnd) {
                            self.track_settling(id);
                        }
                        // Elevated/unmanaged window now has focus -> clear border on previous tile.
                        self.clear_focus_border();
                    }
                    return;
                }
                if self.engine.is_auto_floated(id) {
                    if let Some(info) = window::inspect_window(hwnd, self.self_elevated) {
                        let promote = self.engine.promote_if_resizable(&info);
                        if !promote.is_empty() {
                            self.dispatch_platform_commands(promote);
                        }
                    }
                }
                let cmds = self.engine.on_window_focused(id);
                self.dispatch_platform_commands(cmds);
            }
            EVENT_SYSTEM_MOVESIZESTART => {
                self.dragging_window = Some(id);
                self.settling_windows.remove(&id);
                self.stop_settle_timer_if_idle();
            }
            EVENT_SYSTEM_MOVESIZEEND => {
                if self.dragging_window == Some(id) {
                    self.dragging_window = None;
                }
                self.settling_windows.remove(&id);
                self.stop_settle_timer_if_idle();
                if window::is_iconic_or_zoomed(hwnd) {
                    return;
                }
                let target_mon = window::monitor_of_window(hwnd);
                let visible_rect = window::get_window_visible_rect(hwnd);
                let mut pt = POINT::default();
                // SAFETY: Read-only Win32 cursor query with valid out-pointer.
                let drop_point = unsafe { GetCursorPos(&mut pt) }
                    .is_ok()
                    .then_some((pt.x, pt.y));
                let cmds =
                    self.engine
                        .on_window_move_size_end(id, target_mon, visible_rect, drop_point);
                self.dispatch_platform_commands(cmds);
            }
            _ => {}
        }
    }

    fn handle_display_change(&mut self) {
        let new_monitors = monitors::enumerate_monitors();
        let cmds = self.engine.update_monitors(new_monitors);
        self.dispatch_platform_commands(cmds);
    }
}

thread_local! {
    static RUNTIME: RefCell<Option<RuntimeState>> = const { RefCell::new(None) };
    static DEFERRED_MSGS: RefCell<VecDeque<(u32, WPARAM, LPARAM)>> = const { RefCell::new(VecDeque::new()) };
}

fn flush_deferred_messages(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    loop {
        let next = DEFERRED_MSGS.with(|q| q.borrow_mut().pop_front());
        let Some((msg, wparam, lparam)) = next else {
            break;
        };
        // SAFETY: Re-queues deferred re-entrant messages onto our control window.
        let _ = unsafe { PostMessageW(hwnd, msg, wparam, lparam) };
    }
}

const MAX_DEFERRED_MSGS: usize = 256;

fn with_runtime_or_defer(
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    f: impl FnOnce(&mut RuntimeState),
) {
    let ran = RUNTIME.with(|cell| {
        if let Ok(mut borrowed) = cell.try_borrow_mut() {
            if let Some(rt) = borrowed.as_mut() {
                f(rt);
            }
            true
        } else {
            false
        }
    });
    if ran {
        let raw = CONTROL_HWND.load(Ordering::Acquire);
        if raw != 0 {
            flush_deferred_messages(HWND(raw as *mut c_void));
        }
    } else if msg == WM_ENDSESSION && wparam.0 != 0 {
        if let Some(jp) = JOURNAL_PATH.get() {
            emergency_restore_all(jp);
        }
    } else {
        let requeue_msg = if msg == WM_DESTROY {
            WM_APP_CTRL_QUIT
        } else {
            msg
        };
        DEFERRED_MSGS.with(|q| {
            let mut queue = q.borrow_mut();
            if queue.len() < MAX_DEFERRED_MSGS {
                queue.push_back((requeue_msg, wparam, lparam));
            }
        });
    }
}

/// Starts the 100% event-driven Windows tiling manager loop.
pub(crate) fn run(
    config: TesseraConfig,
    app_dir: &Path,
    config_path: &Path,
    journal_path: &Path,
) -> Result<(), PlatformError> {
    // Enforce single instance (and seamlessly hand off if a newer version replaced an older one)
    // BEFORE touching state.json, autostart binary, or any windows.
    let _instance_guard = SingleInstanceGuard::acquire_or_replace()?;
    OWNS_INSTANCE.store(true, Ordering::Release);
    let _ = JOURNAL_PATH.set(journal_path.to_path_buf());

    // If Autostart is active and user launched a freshly downloaded binary (e.g., from Downloads),
    // automatically refresh `~/.tessera/tessera.exe` so the next login runs this version.
    if let Ok(exe) = std::env::current_exe() {
        autostart::sync_autostart_binary_if_enabled(&exe, app_dir);
    }

    dpi::enable_per_monitor_v2_dpi();

    // Recover any orphaned windows left behind by a previous hard kill (`TerminateProcess`).
    let journal = RecoveryJournal::new(journal_path.to_path_buf());
    if let Ok(orphans) = journal.load_hidden() {
        if !orphans.is_empty() {
            let count = window::restore_windows_emergency(&orphans);
            eprintln!("[tessera] recovered {count} orphaned window(s) from previous session.");
            let _ = journal.clear();
        }
    }

    let hwnd = create_control_window()?;
    let _window_guard = ControlWindowGuard(hwnd);
    CONTROL_HWND.store(hwnd.0 as isize, Ordering::Release);

    // SAFETY: Registers `TaskbarCreated` so tray icon survives `explorer.exe` restarts.
    let tb_name = to_wide_null(OsStr::new("TaskbarCreated"));
    let tb_msg = unsafe { RegisterWindowMessageW(PCWSTR(tb_name.as_ptr())) };
    let _ = TASKBAR_CREATED_MSG.set(tb_msg);

    // SAFETY: Installs Ctrl+C / console close handler for graceful window restoration.
    let _ctrl_guard = ConsoleCtrlGuard::install();

    let self_elevated = window::is_self_elevated();
    let initial_monitors = monitors::enumerate_monitors();
    let mut engine = TesseraEngine::new(initial_monitors, &config.workspaces, config.engine);

    let mut hotkeys = HotkeyRegistry::new(hwnd);
    hotkeys.apply(&config.keybindings);

    let tray = TrayIconGuard::new(hwnd, config.show_tray_icon);

    // Register out-of-context WinEvent hooks (zero DLL injection, zero polling).
    let _hook_object = install_win_event_hook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE)?;
    let _hook_cloak = install_win_event_hook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED)?;
    let _hook_system = install_win_event_hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND)?;

    let existing_windows = window::enumerate_manageable_windows(self_elevated);
    let mut initial_cmds = Vec::new();
    for info in &existing_windows {
        initial_cmds.extend(engine.add_window(info));
    }

    let mut state = RuntimeState {
        engine,
        hotkeys,
        tray,
        journal,
        ctrl_hwnd: hwnd,
        app_dir: app_dir.to_path_buf(),
        config_path: config_path.to_path_buf(),
        self_elevated,
        suppressed_hides: HashMap::new(),
        settling_windows: HashMap::new(),
        settle_timer_active: false,
        dragging_window: None,
        last_bordered: None,
    };
    state.dispatch_platform_commands(initial_cmds);

    RUNTIME.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    // Blocking Win32 message loop -> 0.0% idle CPU.
    // Note: `GetMessageW` returns > 0 on message, 0 on `WM_QUIT`, and -1 on error (`BOOL(-1).as_bool()` would loop!).
    let mut msg = MSG::default();
    // SAFETY: Standard Win32 message pump for the current thread.
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Ensure every hidden window is restored and RAII guards drop cleanly.
    RUNTIME.with(|cell| {
        if let Some(mut rt) = cell.borrow_mut().take() {
            rt.restore_all_windows();
        }
    });

    Ok(())
}

fn install_win_event_hook(
    min_event: u32,
    max_event: u32,
) -> Result<WinEventHookGuard, PlatformError> {
    // SAFETY: Out-of-context hook (`WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS`)
    // never injects any DLL into foreign processes.
    let hook = unsafe {
        SetWinEventHook(
            min_event,
            max_event,
            HINSTANCE::default(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if hook.is_invalid() {
        return Err(PlatformError::Win32 {
            operation: "SetWinEventHook",
            detail: format!("failed for range {min_event:#x}..={max_event:#x}"),
        });
    }
    Ok(WinEventHookGuard(hook))
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.0.is_null() {
        return;
    }
    // Filter strictly to the 8 events Tessera handles so unrelated system events
    // (menus, scrolling, capture) never wake up our message loop.
    if !matches!(
        event,
        EVENT_OBJECT_DESTROY
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_HIDE
            | EVENT_OBJECT_CLOAKED
            | EVENT_OBJECT_UNCLOAKED
            | EVENT_SYSTEM_FOREGROUND
            | EVENT_SYSTEM_MOVESIZESTART
            | EVENT_SYSTEM_MOVESIZEEND
            | EVENT_SYSTEM_MINIMIZESTART
            | EVENT_SYSTEM_MINIMIZEEND
    ) {
        return;
    }
    // Handle new-window SHOW / UNCLOAKED / MINIMIZEEND events immediately on our UI thread to
    // minimize visible center-screen flashing before tiling; fall back to PostMessageW if re-entrant.
    if matches!(
        event,
        EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED | EVENT_SYSTEM_MINIMIZEEND
    ) {
        let handled = RUNTIME.with(|cell| {
            if let Ok(mut borrowed) = cell.try_borrow_mut() {
                if let Some(rt) = borrowed.as_mut() {
                    rt.handle_win_event(event, hwnd);
                    return true;
                }
            }
            false
        });
        if handled {
            return;
        }
    }

    let ctrl = CONTROL_HWND.load(Ordering::Acquire);
    if ctrl == 0 {
        return;
    }
    // SAFETY: Posts event asynchronously to our message window to keep hook callback instantaneous.
    let _ = unsafe {
        PostMessageW(
            HWND(ctrl as *mut c_void),
            WM_APP_WINEVENT,
            WPARAM(event as usize),
            LPARAM(hwnd.0 as isize),
        )
    };
}

struct ConsoleCtrlGuard(bool);

impl ConsoleCtrlGuard {
    fn install() -> Self {
        // SAFETY: Registers `console_ctrl_handler` for graceful shutdown/close restoration.
        Self(unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), true).is_ok() })
    }
}

impl Drop for ConsoleCtrlGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Deregisters the exact handler installed above.
            let _ = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), false) };
        }
    }
}

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    // For close/logoff/shutdown events Windows may terminate immediately upon return,
    // so restore synchronously instead of relying on an async message post.
    if matches!(
        ctrl_type,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    ) {
        if let Some(jp) = JOURNAL_PATH.get() {
            emergency_restore_all(jp);
        }
        return BOOL(1);
    }
    let ctrl = CONTROL_HWND.load(Ordering::Acquire);
    if ctrl != 0 {
        // SAFETY: Posts clean quit notification to the UI thread so all windows are restored.
        let _ = unsafe {
            PostMessageW(
                HWND(ctrl as *mut c_void),
                WM_APP_CTRL_QUIT,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
    BOOL(1)
}

fn create_control_window() -> Result<HWND, PlatformError> {
    let class_name = to_wide_null(OsStr::new(CONTROL_WINDOW_CLASS));
    let window_title = to_wide_null(OsStr::new(&format!("Tessera {APP_VERSION}")));
    // SAFETY: `GetModuleHandleW(None)` returns the current executable's HMODULE.
    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None) }
        .map(Into::into)
        .unwrap_or_default();

    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    // SAFETY: `wc` is properly initialized with null-terminated class name and versioned title.
    unsafe {
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_title.as_ptr()),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinstance,
            None,
        )
        .map_err(|e| PlatformError::Win32 {
            operation: "CreateWindowExW",
            detail: e.to_string(),
        })
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(&tb_msg) = TASKBAR_CREATED_MSG.get() {
        if tb_msg != 0 && msg == tb_msg {
            with_runtime_or_defer(msg, wparam, lparam, |rt| rt.tray.readd());
            return LRESULT(0);
        }
    }

    match msg {
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            with_runtime_or_defer(msg, wparam, lparam, |rt| {
                if let Some(cmd) = rt.hotkeys.command_for(id) {
                    rt.handle_command(cmd);
                }
            });
            LRESULT(0)
        }
        WM_APP_WINEVENT => {
            let event = wparam.0 as u32;
            let target = HWND(lparam.0 as *mut c_void);
            with_runtime_or_defer(msg, wparam, lparam, |rt| rt.handle_win_event(event, target));
            LRESULT(0)
        }
        WM_APP_TRAY => {
            if (lparam.0 as u32) == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let menu_id = wparam.0 & 0xFFFF;
            with_runtime_or_defer(msg, wparam, lparam, |rt| match menu_id {
                MENU_OPEN_FOLDER => rt.open_config_folder(hwnd),
                MENU_RELOAD => rt.reload_config(),
                MENU_RESET_CONFIG => rt.reset_config_to_default(),
                MENU_PAUSE => rt.handle_command(Command::TogglePause),
                MENU_AUTOSTART => rt.toggle_autostart(),
                MENU_RESTORE => rt.restore_all_windows(),
                MENU_QUIT => rt.restore_and_quit(),
                _ => {}
            });
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_SETTLE_ID {
                with_runtime_or_defer(msg, wparam, lparam, RuntimeState::handle_settle_tick);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            with_runtime_or_defer(msg, wparam, lparam, RuntimeState::handle_display_change);
            LRESULT(0)
        }
        WM_SETTINGCHANGE if wparam.0 == SPI_SETWORKAREA.0 as usize => {
            with_runtime_or_defer(msg, wparam, lparam, RuntimeState::handle_display_change);
            LRESULT(0)
        }
        WM_POWERBROADCAST
            if matches!(
                wparam.0 as u32,
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND
            ) =>
        {
            with_runtime_or_defer(msg, wparam, lparam, RuntimeState::handle_display_change);
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            // `wParam == 0` means Windows cancelled shutdown/logoff; keep running cleanly.
            // When `wParam != 0`, Windows may terminate right after return, so restore synchronously.
            if wparam.0 != 0 {
                with_runtime_or_defer(msg, wparam, lparam, |rt| {
                    rt.clear_focus_border();
                    let hidden = rt.engine.hidden_windows();
                    let entries = window::snapshot_hidden_entries(&hidden);
                    let _ = window::restore_windows_emergency(&entries);
                    let _ = rt.journal.clear();
                    // SAFETY: Ends the message loop immediately on shutdown.
                    unsafe { PostQuitMessage(0) };
                });
            }
            LRESULT(0)
        }
        WM_APP_CTRL_QUIT | WM_DESTROY => {
            with_runtime_or_defer(msg, wparam, lparam, RuntimeState::restore_and_quit);
            LRESULT(0)
        }
        // SAFETY: Delegates unhandled messages to standard Win32 `DefWindowProcW`.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn show_tray_menu(hwnd: HWND) {
    // SAFETY: Creates, displays, and destroys a standard Win32 popup context menu.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let is_paused = RUNTIME.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|b| b.as_ref().map(|rt| rt.engine.is_paused()))
                .unwrap_or(false)
        });
        let autostart_enabled = matches!(
            autostart::autostart_status(),
            Ok(AutostartStatus::Enabled(_))
        );

        let header_txt = to_wide_null(OsStr::new(&format!("Tessera v{APP_VERSION}")));
        let open_txt = to_wide_null(OsStr::new("Open Config Folder"));
        let reload_txt = to_wide_null(OsStr::new("Reload Config"));
        let reset_txt = to_wide_null(OsStr::new("Reset Config to Default"));
        let pause_txt = to_wide_null(OsStr::new(if is_paused {
            "Resume Tiling"
        } else {
            "Pause Tiling"
        }));
        let autostart_txt = to_wide_null(OsStr::new("Autostart with Windows"));
        let restore_txt = to_wide_null(OsStr::new("Restore All Windows"));
        let quit_txt = to_wide_null(OsStr::new("Quit Tessera"));

        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(header_txt.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN_FOLDER, PCWSTR(open_txt.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_RELOAD, PCWSTR(reload_txt.as_ptr()));
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_RESET_CONFIG,
            PCWSTR(reset_txt.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_PAUSE, PCWSTR(pause_txt.as_ptr()));
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if autostart_enabled {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            MENU_AUTOSTART,
            PCWSTR(autostart_txt.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_RESTORE, PCWSTR(restore_txt.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(quit_txt.as_ptr()));

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            // Required by Win32 `TrackPopupMenu` so the tray menu dismisses cleanly on outside click.
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        }
        let _ = DestroyMenu(menu);
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}
