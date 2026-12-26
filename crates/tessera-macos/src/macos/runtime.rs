//! Event-driven macOS runtime connecting `TesseraEngine` to `AXUIElement`,
//! `AXObserver`, CoreGraphics displays, and Carbon global hotkeys.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, File};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use tessera_config::TesseraConfig;
use tessera_core::{Command, PlatformCommand, TesseraEngine, WindowId};

use crate::macos::ax::{
    self, AXObserverAddNotification, AXObserverCreate, AXObserverGetRunLoopSource,
    AXUIElementCreateApplication, AXUIElementGetPid,
};
use crate::macos::cf::{
    cf_string, cf_to_string, kCFRunLoopCommonModes, CFRunLoopAddSource, CFRunLoopGetCurrent,
    CFRunLoopRemoveSource, CFTypeRef, CfOwned,
};
use crate::macos::display;
use crate::macos::hotkey::{self, HotkeyRegistry};
use crate::MacError;

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

/// Retained `AXUIElement` wrapper for emergency restore on panic (guaranteed non-dangling).
struct SendCf(CfOwned);

// SAFETY: Apple documents `AXUIElementRef` as safe to retain and send across threads for cleanup.
unsafe impl Send for SendCf {}

/// Global emergency list of minimized windows accessible from the panic hook.
static LIVE_HIDDEN: OnceLock<Mutex<Vec<SendCf>>> = OnceLock::new();

fn live_hidden_store() -> &'static Mutex<Vec<SendCf>> {
    LIVE_HIDDEN.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn emergency_restore_all() {
    if let Ok(guard) = live_hidden_store().lock() {
        for item in guard.iter() {
            ax::set_minimized(item.0.as_ptr(), false);
        }
    }
}

struct LockGuard {
    _file: File,
    path: PathBuf,
}

impl LockGuard {
    fn acquire(config_path: &Path) -> Result<Self, MacError> {
        let dir = config_path.parent().unwrap_or(Path::new("."));
        let _ = fs::create_dir_all(dir);
        let path = dir.join("tessera-macos.lock");
        let file = File::create(&path).map_err(|e| MacError::Platform {
            operation: "create_lockfile",
            detail: e.to_string(),
        })?;
        // SAFETY: `file` holds a valid open file descriptor.
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc != 0 {
            return Err(MacError::AlreadyRunning);
        }
        Ok(Self { _file: file, path })
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct ObserverEntry {
    _observer: CfOwned,
    source: CFTypeRef,
}

impl Drop for ObserverEntry {
    fn drop(&mut self) {
        if !self.source.is_null() {
            // SAFETY: Removes the run-loop source before releasing the observer.
            unsafe {
                CFRunLoopRemoveSource(CFRunLoopGetCurrent(), self.source, kCFRunLoopCommonModes);
            }
        }
    }
}

struct MacRuntime {
    engine: TesseraEngine,
    hotkeys: HotkeyRegistry,
    config_path: PathBuf,
    next_window_id: isize,
    elements: HashMap<WindowId, CfOwned>,
    app_names: HashMap<i32, String>,
    observers: HashMap<i32, ObserverEntry>,
    applying_layout: bool,
}

impl MacRuntime {
    fn alloc_id(&mut self) -> WindowId {
        let id = WindowId(self.next_window_id);
        self.next_window_id = self.next_window_id.saturating_add(1);
        id
    }

    fn id_for_element(&self, raw: CFTypeRef) -> Option<WindowId> {
        // SAFETY: `raw` is a valid non-null AXUIElement reference.
        let probe = unsafe { CfOwned::retain(raw) }?;
        self.elements
            .iter()
            .find_map(|(&id, el)| (el == &probe).then_some(id))
    }

    fn ensure_observer_for_pid(&mut self, pid: i32) {
        if self.observers.contains_key(&pid) || pid <= 0 {
            return;
        }
        let mut obs_raw: CFTypeRef = std::ptr::null();
        // SAFETY: Creates an `AXObserver` bound to `pid`.
        let err = unsafe { AXObserverCreate(pid, ax_observer_callback, &mut obs_raw) };
        if err != 0 {
            return;
        }
        let Some(observer) = (unsafe { CfOwned::from_raw(obs_raw) }) else {
            return;
        };
        let Some(app) = (unsafe { CfOwned::from_raw(AXUIElementCreateApplication(pid)) }) else {
            return;
        };
        let notifs = [
            "AXWindowCreated",
            "AXUIElementDestroyed",
            "AXFocusedWindowChanged",
            "AXWindowResized",
            "AXWindowMoved",
            "AXWindowMiniaturized",
            "AXWindowDeminiaturized",
        ];
        for name in notifs {
            if let Some(n) = cf_string(name) {
                // SAFETY: Subscribes to standard Accessibility notifications for `app`.
                let _ = unsafe {
                    AXObserverAddNotification(
                        observer.as_ptr(),
                        app.as_ptr(),
                        n.as_ptr(),
                        std::ptr::null_mut(),
                    )
                };
            }
        }
        // SAFETY: Adds the observer's run-loop source to the main CFRunLoop.
        let source = unsafe { AXObserverGetRunLoopSource(observer.as_ptr()) };
        if !source.is_null() {
            unsafe { CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes) };
        }
        self.observers.insert(
            pid,
            ObserverEntry {
                _observer: observer,
                source,
            },
        );
    }

    fn sync_existing_windows(&mut self) {
        let monitors = display::enumerate_monitors();
        let apps = ax::discover_gui_apps();
        let mut cmds = Vec::new();
        for (pid, name) in apps {
            self.app_names.entry(pid).or_insert_with(|| name.clone());
            self.ensure_observer_for_pid(pid);
            for el in ax::windows_for_pid(pid) {
                if self.id_for_element(el.as_ptr()).is_some() {
                    continue;
                }
                let id = self.alloc_id();
                if let Some(info) = ax::inspect_ax_window(id, el.as_ptr(), &name, &monitors) {
                    self.elements.insert(id, el);
                    cmds.extend(self.engine.add_window(&info));
                }
            }
        }
        self.dispatch(cmds);
    }

    fn dispatch(&mut self, cmds: Vec<PlatformCommand>) {
        for cmd in cmds {
            match cmd {
                PlatformCommand::ApplyLayout(placements) => {
                    self.applying_layout = true;
                    ax::apply_layout(&placements, &self.elements);
                    self.applying_layout = false;
                }
                PlatformCommand::ShowWindow(id) => {
                    if let Some(el) = self.elements.get(&id) {
                        ax::set_minimized(el.as_ptr(), false);
                    }
                }
                PlatformCommand::HideWindow { id, .. } => {
                    if let Some(el) = self.elements.get(&id) {
                        ax::set_minimized(el.as_ptr(), true);
                    }
                }
                PlatformCommand::FocusWindow(id) | PlatformCommand::RaiseWindow(id) => {
                    if let Some(el) = self.elements.get(&id) {
                        ax::raise_and_focus(el.as_ptr());
                    }
                }
                PlatformCommand::CloseWindow(id) => {
                    if let Some(el) = self.elements.get(&id) {
                        ax::close_window(el.as_ptr());
                    }
                }
            }
        }
        self.update_emergency_store();
    }

    fn update_emergency_store(&self) {
        if let Ok(mut guard) = live_hidden_store().lock() {
            guard.clear();
            for id in self.engine.hidden_windows() {
                if let Some(el) = self.elements.get(&id) {
                    // SAFETY: `el.as_ptr()` is a valid owned AXUIElement reference.
                    if let Some(retained) = unsafe { CfOwned::retain(el.as_ptr()) } {
                        guard.push(SendCf(retained));
                    }
                }
            }
        }
    }

    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            Command::ReloadConfig => match TesseraConfig::load_from_path(&self.config_path) {
                Ok(new_cfg) => {
                    self.hotkeys.apply(&new_cfg.keybindings);
                    let cmds = self
                        .engine
                        .reload_config(new_cfg.engine, &new_cfg.workspaces);
                    self.dispatch(cmds);
                    eprintln!("[tessera-macos] config reloaded cleanly.");
                }
                Err(err) => {
                    eprintln!("[tessera-macos] config reload rejected: {err}");
                }
            },
            Command::Quit => {
                self.restore_all();
                // SAFETY: Stops the Carbon event loop cleanly on the main thread.
                unsafe { hotkey::QuitApplicationEventLoop() };
            }
            other => {
                let cmds = self.engine.execute(other);
                self.dispatch(cmds);
            }
        }
    }

    fn restore_all(&mut self) {
        let cmds = self.engine.restore_all_commands();
        self.dispatch(cmds);
    }

    fn handle_ax_event(&mut self, element: CFTypeRef, notification: &str) {
        if element.is_null() {
            return;
        }
        let mut pid: i32 = 0;
        // SAFETY: Queries owning PID for the notification's element.
        let _ = unsafe { AXUIElementGetPid(element, &mut pid) };
        match notification {
            "AXWindowCreated" => {
                if self.id_for_element(element).is_some() {
                    return;
                }
                let monitors = display::enumerate_monitors();
                let name = self.app_names.get(&pid).cloned().unwrap_or_default();
                if let Some(owned) = unsafe { CfOwned::retain(element) } {
                    let id = self.alloc_id();
                    if let Some(info) = ax::inspect_ax_window(id, owned.as_ptr(), &name, &monitors)
                    {
                        self.elements.insert(id, owned);
                        let cmds = self.engine.add_window(&info);
                        self.dispatch(cmds);
                    }
                }
            }
            "AXWindowDeminiaturized" => {
                if let Some(id) = self.id_for_element(element) {
                    let cmds = self.engine.on_window_focused(id);
                    self.dispatch(cmds);
                } else {
                    self.handle_ax_event(element, "AXWindowCreated");
                }
            }
            "AXUIElementDestroyed" => {
                if let Some(id) = self.id_for_element(element) {
                    let cmds = self.engine.remove_window(id);
                    self.elements.remove(&id);
                    self.dispatch(cmds);
                }
            }
            "AXWindowMiniaturized" => {
                if let Some(id) = self.id_for_element(element) {
                    if !self.engine.is_window_hidden(id) {
                        let cmds = self.engine.remove_window(id);
                        self.elements.remove(&id);
                        self.dispatch(cmds);
                    }
                }
            }
            "AXFocusedWindowChanged" => {
                if let Some(id) = self.id_for_element(element) {
                    let cmds = self.engine.on_window_focused(id);
                    self.dispatch(cmds);
                }
            }
            "AXWindowResized" | "AXWindowMoved" => {
                if self.applying_layout {
                    return;
                }
                if let Some(id) = self.id_for_element(element) {
                    let monitors = display::enumerate_monitors();
                    if let Some(rect) = ax::get_window_rect(element) {
                        // Ignore echo events matching the layout Tessera just applied.
                        if let Some(exp) = self.engine.expected_tiled_rect(id) {
                            let same = (rect.x - exp.x).abs() <= 2
                                && (rect.y - exp.y).abs() <= 2
                                && (rect.width - exp.width).abs() <= 2
                                && (rect.height - exp.height).abs() <= 2;
                            if same {
                                return;
                            }
                        }
                        let mon_id = ax::nearest_monitor(rect, &monitors);
                        let cmds =
                            self.engine
                                .on_window_move_size_end(id, mon_id, Some(rect), None);
                        self.dispatch(cmds);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_display_change(&mut self) {
        let monitors = display::enumerate_monitors();
        let cmds = self.engine.update_monitors(monitors);
        self.dispatch(cmds);
    }
}

thread_local! {
    static RUNTIME: RefCell<Option<MacRuntime>> = const { RefCell::new(None) };
}

fn with_runtime(f: impl FnOnce(&mut MacRuntime)) {
    RUNTIME.with(|cell| {
        if let Ok(mut borrowed) = cell.try_borrow_mut() {
            if let Some(rt) = borrowed.as_mut() {
                f(rt);
            }
        }
    });
}

unsafe extern "C" fn carbon_hotkey_handler(
    _next: *mut c_void,
    event: *mut c_void,
    _user_data: *mut c_void,
) -> i32 {
    // SAFETY: `event` is guaranteed valid by Carbon during callback dispatch.
    if let Some(id) = unsafe { hotkey::extract_hotkey_id(event) } {
        with_runtime(|rt| {
            if let Some(cmd) = rt.hotkeys.command_for(id) {
                rt.handle_command(cmd);
            }
        });
    }
    0
}

unsafe extern "C" fn ax_observer_callback(
    _observer: CFTypeRef,
    element: CFTypeRef,
    notification: CFTypeRef,
    _refcon: *mut c_void,
) {
    // SAFETY: `notification` is a valid CFStringRef provided by `AXObserver`.
    let Some(name) = (unsafe { cf_to_string(notification) }) else {
        return;
    };
    with_runtime(|rt| rt.handle_ax_event(element, &name));
}

unsafe extern "C" fn display_reconfig_cb(_display: u32, _flags: u32, _user_info: *mut c_void) {
    with_runtime(MacRuntime::handle_display_change);
}

extern "C" fn unix_signal_handler(_sig: i32) {
    // Async-signal-safe: stop the event loop so `run()` restores all minimized windows cleanly
    // on the main thread (never lock a Mutex inside a POSIX signal handler).
    // SAFETY: Requests loop termination only.
    unsafe { hotkey::QuitApplicationEventLoop() };
}

pub(crate) fn run(config: TesseraConfig, config_path: &Path) -> Result<(), MacError> {
    let _lock = LockGuard::acquire(config_path)?;
    if !ax::ensure_accessibility_trusted(true) {
        return Err(MacError::AccessibilityDenied);
    }

    // SAFETY: Registers graceful SIGINT/SIGTERM restore handlers.
    unsafe {
        signal(SIGINT, unix_signal_handler);
        signal(SIGTERM, unix_signal_handler);
    }

    let monitors = display::enumerate_monitors();
    let engine = TesseraEngine::new(monitors, &config.workspaces, config.engine);
    let mut hotkeys = HotkeyRegistry::new(carbon_hotkey_handler);
    hotkeys.apply(&config.keybindings);

    // SAFETY: Registers live CoreGraphics display reconfiguration notifications.
    let _ = unsafe {
        display::CGDisplayRegisterReconfigurationCallback(display_reconfig_cb, std::ptr::null_mut())
    };

    let mut rt = MacRuntime {
        engine,
        hotkeys,
        config_path: config_path.to_path_buf(),
        next_window_id: 1,
        elements: HashMap::new(),
        app_names: HashMap::new(),
        observers: HashMap::new(),
        applying_layout: false,
    };
    rt.sync_existing_windows();

    RUNTIME.with(|cell| {
        *cell.borrow_mut() = Some(rt);
    });

    // Blocking Carbon + CFRunLoop event loop (0.0% idle CPU).
    // SAFETY: Executed on the main thread after installing handlers and observers.
    unsafe { hotkey::RunApplicationEventLoop() };

    // SAFETY: Unregisters display callback and restores all minimized windows.
    unsafe {
        let _ = display::CGDisplayRemoveReconfigurationCallback(
            display_reconfig_cb,
            std::ptr::null_mut(),
        );
    }
    RUNTIME.with(|cell| {
        if let Some(mut state) = cell.borrow_mut().take() {
            state.restore_all();
        }
    });
    Ok(())
}
