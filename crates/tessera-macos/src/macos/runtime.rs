//! Event-driven macOS runtime connecting `TesseraEngine` to `AXUIElement`,
//! `AXObserver`, CoreGraphics displays, and Carbon global hotkeys.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, File};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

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
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;
const O_NONBLOCK: i32 = 0x0004;
const O_NOFOLLOW: i32 = 0x0100;
const ESRCH: i32 = 3;
const K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG: u32 = 1 << 0;
const K_CF_FILE_DESCRIPTOR_READ_CALL_BACK: usize = 1 << 0;
const APPLY_ECHO_SUPPRESSION: Duration = Duration::from_millis(250);
const APP_DISCOVERY_INTERVAL_SECS: f64 = 2.0;

type CFFileDescriptorCallBack =
    unsafe extern "C" fn(f: CFTypeRef, call_back_types: usize, info: *mut c_void);
type CFRunLoopTimerCallBack = unsafe extern "C" fn(timer: CFTypeRef, info: *mut c_void);

#[repr(C)]
struct CFFileDescriptorContext {
    version: isize,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> CFTypeRef>,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFFileDescriptorCreate(
        allocator: CFTypeRef,
        fd: i32,
        close_on_invalidate: bool,
        callout: CFFileDescriptorCallBack,
        context: *const CFFileDescriptorContext,
    ) -> CFTypeRef;
    fn CFFileDescriptorEnableCallBacks(f: CFTypeRef, call_back_types: usize);
    fn CFFileDescriptorCreateRunLoopSource(
        allocator: CFTypeRef,
        f: CFTypeRef,
        order: isize,
    ) -> CFTypeRef;
    fn CFFileDescriptorInvalidate(f: CFTypeRef);
    fn CFRunLoopTimerCreate(
        allocator: CFTypeRef,
        fire_date: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callout: CFRunLoopTimerCallBack,
        context: *mut c_void,
    ) -> CFTypeRef;
    fn CFRunLoopAddTimer(rl: CFTypeRef, timer: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopRemoveTimer(rl: CFTypeRef, timer: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopTimerInvalidate(timer: CFTypeRef);
}

const K_CG_EVENT_SOURCE_STATE_COMBINED: i32 = 0;
const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
}

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    fn pipe(fds: *mut i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn read(fd: i32, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: i32, buf: *const c_void, count: usize) -> isize;
    fn close(fd: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static SIGNAL_PIPE_RD: AtomicI32 = AtomicI32::new(-1);
static SIGNAL_PIPE_WR: AtomicI32 = AtomicI32::new(-1);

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
    if let Ok(guard) = live_hidden_store().try_lock() {
        for item in guard.iter() {
            ax::set_minimized(item.0.as_ptr(), false);
        }
    }
}

struct LockGuard {
    _file: File,
}

impl LockGuard {
    fn acquire() -> Result<Self, MacError> {
        use std::os::unix::fs::OpenOptionsExt;

        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| MacError::Platform {
                operation: "HOME",
                detail: "HOME is not set to a non-empty path".into(),
            })?;
        let dir = PathBuf::from(home).join(".tessera");
        fs::create_dir_all(&dir).map_err(|e| MacError::Platform {
            operation: "create_lock_dir",
            detail: e.to_string(),
        })?;
        let path = dir.join("tessera-macos.lock");
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .custom_flags(O_NOFOLLOW)
            .open(&path)
            .map_err(|e| MacError::Platform {
                operation: "open_lockfile",
                detail: e.to_string(),
            })?;
        // SAFETY: `file` holds a valid open file descriptor; never unlink on drop to avoid flock races.
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            return Err(if err.kind() == std::io::ErrorKind::WouldBlock {
                MacError::AlreadyRunning
            } else {
                MacError::Platform {
                    operation: "flock",
                    detail: err.to_string(),
                }
            });
        }
        Ok(Self { _file: file })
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
    /// Per-window deadline ignoring async `AXObserver` echoes after `ApplyLayout`.
    suppress_until: HashMap<WindowId, Instant>,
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

    fn prune_dead_pids(&mut self) {
        let dead: Vec<i32> = self
            .observers
            .keys()
            .copied()
            .filter(|&pid| {
                // SAFETY: Signal 0 only checks whether the process exists.
                unsafe {
                    kill(pid, 0) != 0
                        && std::io::Error::last_os_error().raw_os_error() == Some(ESRCH)
                }
            })
            .collect();
        for pid in dead {
            self.observers.remove(&pid);
            self.app_names.remove(&pid);
        }
    }

    fn sync_existing_windows(&mut self) {
        self.prune_dead_pids();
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
                    let deadline = Instant::now() + APPLY_ECHO_SUPPRESSION;
                    for p in &placements {
                        self.suppress_until.insert(p.id, deadline);
                    }
                    ax::apply_layout(&placements, &self.elements);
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
        let mut next: Vec<SendCf> = Vec::new();
        for id in self.engine.hidden_windows() {
            if let Some(el) = self.elements.get(&id) {
                // SAFETY: `el.as_ptr()` is a valid owned AXUIElement reference.
                if let Some(retained) = unsafe { CfOwned::retain(el.as_ptr()) } {
                    next.push(SendCf(retained));
                }
            }
        }
        if let Ok(mut guard) = live_hidden_store().lock() {
            *guard = next;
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
                // Avoid snapping windows back while the left mouse button is still held down.
                // SAFETY: Read-only CoreGraphics mouse button state query.
                if unsafe {
                    CGEventSourceButtonState(
                        K_CG_EVENT_SOURCE_STATE_COMBINED,
                        K_CG_MOUSE_BUTTON_LEFT,
                    )
                } {
                    return;
                }
                if let Some(id) = self.id_for_element(element) {
                    let now = Instant::now();
                    self.suppress_until.retain(|_, &mut until| until > now);
                    if self.suppress_until.contains_key(&id) {
                        return;
                    }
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

unsafe extern "C" fn display_reconfig_cb(_display: u32, flags: u32, _user_info: *mut c_void) {
    if flags & K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG != 0 {
        return;
    }
    with_runtime(MacRuntime::handle_display_change);
}

unsafe extern "C" fn signal_pipe_callback(
    _f: CFTypeRef,
    _call_back_types: usize,
    _info: *mut c_void,
) {
    let rd = SIGNAL_PIPE_RD.load(Ordering::Relaxed);
    if rd >= 0 {
        let mut buf = [0u8; 16];
        // SAFETY: Drains notification bytes from our non-blocking self-pipe.
        while unsafe { read(rd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) } > 0 {}
    }
    // SAFETY: Runs on the main CFRunLoop thread (NOT inside the signal handler).
    unsafe { hotkey::QuitApplicationEventLoop() };
}

unsafe extern "C" fn discovery_timer_callback(_timer: CFTypeRef, _info: *mut c_void) {
    with_runtime(MacRuntime::sync_existing_windows);
}

extern "C" fn unix_signal_handler(_sig: i32) {
    // Strictly POSIX async-signal-safe: atomic flag + single-byte write to non-blocking self-pipe.
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    let wr = SIGNAL_PIPE_WR.load(Ordering::Relaxed);
    if wr >= 0 {
        let byte: u8 = 1;
        // SAFETY: `write(2)` is async-signal-safe per POSIX.
        let _ = unsafe { write(wr, std::ptr::from_ref(&byte).cast::<c_void>(), 1) };
    }
}

struct SignalPipeGuard {
    fd_ref: Option<CfOwned>,
    source: Option<CfOwned>,
    rd: i32,
    wr: i32,
}

impl SignalPipeGuard {
    fn install() -> Result<Self, MacError> {
        let mut fds = [-1i32; 2];
        // SAFETY: Valid writable 2-element fd array.
        if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
            return Err(MacError::Platform {
                operation: "pipe",
                detail: std::io::Error::last_os_error().to_string(),
            });
        }
        let (rd, wr) = (fds[0], fds[1]);
        for fd in [rd, wr] {
            // SAFETY: Marks both pipe descriptors non-blocking and close-on-exec.
            unsafe {
                let flags = fcntl(fd, F_GETFL, 0);
                if flags >= 0 {
                    let _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK);
                }
                let _ = fcntl(fd, F_SETFD, FD_CLOEXEC);
            }
        }
        SIGNAL_PIPE_RD.store(rd, Ordering::Release);
        SIGNAL_PIPE_WR.store(wr, Ordering::Release);

        let ctx = CFFileDescriptorContext {
            version: 0,
            info: std::ptr::null_mut(),
            retain: None,
            release: None,
            copy_description: None,
        };
        // SAFETY: Creates a main-run-loop `CFFileDescriptor` watching `rd` (we close manually on drop).
        let fd_ref = unsafe {
            CfOwned::from_raw(CFFileDescriptorCreate(
                std::ptr::null(),
                rd,
                false,
                signal_pipe_callback,
                &ctx,
            ))
        };
        let source = fd_ref.as_ref().and_then(|f| {
            // SAFETY: Enables read callback and attaches run-loop source on main thread.
            unsafe {
                CFFileDescriptorEnableCallBacks(f.as_ptr(), K_CF_FILE_DESCRIPTOR_READ_CALL_BACK);
                let src = CfOwned::from_raw(CFFileDescriptorCreateRunLoopSource(
                    std::ptr::null(),
                    f.as_ptr(),
                    0,
                ))?;
                CFRunLoopAddSource(CFRunLoopGetCurrent(), src.as_ptr(), kCFRunLoopCommonModes);
                Some(src)
            }
        });
        Ok(Self {
            fd_ref,
            source,
            rd,
            wr,
        })
    }
}

impl Drop for SignalPipeGuard {
    fn drop(&mut self) {
        SIGNAL_PIPE_WR.store(-1, Ordering::Release);
        SIGNAL_PIPE_RD.store(-1, Ordering::Release);
        if let Some(src) = &self.source {
            // SAFETY: Detaches signal pipe source from main run loop before invalidating.
            unsafe {
                CFRunLoopRemoveSource(CFRunLoopGetCurrent(), src.as_ptr(), kCFRunLoopCommonModes);
            }
        }
        if let Some(f) = &self.fd_ref {
            // SAFETY: Invalidates `CFFileDescriptor` before closing `rd`.
            unsafe { CFFileDescriptorInvalidate(f.as_ptr()) };
        }
        for fd in [self.rd, self.wr] {
            if fd >= 0 {
                // SAFETY: Closes owned pipe descriptor exactly once.
                unsafe {
                    let _ = close(fd);
                }
            }
        }
    }
}

struct DiscoveryTimerGuard(CfOwned);

impl DiscoveryTimerGuard {
    fn install() -> Option<Self> {
        // SAFETY: Creates a repeating CoreFoundation timer firing every 2 s on the main run loop.
        unsafe {
            let fire_at = CFAbsoluteTimeGetCurrent() + APP_DISCOVERY_INTERVAL_SECS;
            let timer = CfOwned::from_raw(CFRunLoopTimerCreate(
                std::ptr::null(),
                fire_at,
                APP_DISCOVERY_INTERVAL_SECS,
                0,
                0,
                discovery_timer_callback,
                std::ptr::null_mut(),
            ))?;
            CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer.as_ptr(), kCFRunLoopCommonModes);
            Some(Self(timer))
        }
    }
}

impl Drop for DiscoveryTimerGuard {
    fn drop(&mut self) {
        // SAFETY: Removes and invalidates owned CoreFoundation timer on main thread.
        unsafe {
            CFRunLoopRemoveTimer(
                CFRunLoopGetCurrent(),
                self.0.as_ptr(),
                kCFRunLoopCommonModes,
            );
            CFRunLoopTimerInvalidate(self.0.as_ptr());
        }
    }
}

pub(crate) fn run(config: TesseraConfig, config_path: &Path) -> Result<(), MacError> {
    let _lock = LockGuard::acquire()?;
    if !ax::ensure_accessibility_trusted(true) {
        return Err(MacError::AccessibilityDenied);
    }

    SHUTDOWN_REQUESTED.store(false, Ordering::Release);
    let _signal_pipe = SignalPipeGuard::install()?;
    // SAFETY: Registers strictly async-signal-safe SIGINT/SIGTERM self-pipe handlers.
    unsafe {
        signal(SIGINT, unix_signal_handler);
        signal(SIGTERM, unix_signal_handler);
    }

    let monitors = display::enumerate_monitors();
    let engine = TesseraEngine::new(monitors, &config.workspaces, config.engine);
    let mut hotkeys = HotkeyRegistry::new(carbon_hotkey_handler)?;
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
        suppress_until: HashMap::new(),
    };
    rt.sync_existing_windows();

    RUNTIME.with(|cell| {
        *cell.borrow_mut() = Some(rt);
    });

    let _discovery_timer = DiscoveryTimerGuard::install();

    // Guard against signals delivered between handler registration and entering the event loop.
    if !SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
        // Blocking Carbon + CFRunLoop event loop (0.0% idle CPU).
        // SAFETY: Executed on the main thread after installing handlers and observers.
        unsafe { hotkey::RunApplicationEventLoop() };
    }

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
