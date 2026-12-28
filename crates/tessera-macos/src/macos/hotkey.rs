//! Event-driven global hotkeys via macOS Carbon `RegisterEventHotKey`.
//! Does NOT install a `CGEventTap` keylogger — normal typing and passwords never touch Tessera.

use std::collections::HashMap;
use std::ffi::c_void;

use tessera_config::KeybindingConfig;
use tessera_core::Command;

use crate::keymap::to_mac_hotkey;

const K_EVENT_CLASS_KEYBOARD: u32 = 0x6B65_7962; // 'keyb'
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = 0x2D2D_2D2D; // '----'
const TYPE_EVENT_HOT_KEY_ID: u32 = 0x686B_6964; // 'hkid'
const HOTKEY_SIGNATURE: u32 = 0x5453_5241; // 'TSRA'

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct EventHotKeyID {
    pub signature: u32,
    pub id: u32,
}

type EventHandlerProc =
    unsafe extern "C" fn(next: *mut c_void, event: *mut c_void, user_data: *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: EventHandlerProc,
        num_types: usize,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RemoveEventHandler(handler_ref: *mut c_void) -> i32;
    fn RegisterEventHotKey(
        in_hot_key_code: u32,
        in_hot_key_modifiers: u32,
        in_hot_key_id: EventHotKeyID,
        in_target: *mut c_void,
        in_options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(in_hot_key_ref: *mut c_void) -> i32;
    fn GetEventParameter(
        in_event: *mut c_void,
        in_name: u32,
        in_desired_type: u32,
        out_actual_type: *mut u32,
        in_buffer_size: usize,
        out_actual_size: *mut usize,
        out_data: *mut c_void,
    ) -> i32;
    pub(crate) fn RunApplicationEventLoop();
    pub(crate) fn QuitApplicationEventLoop();
}

/// RAII registry owning all Carbon hotkeys and the application event handler.
#[derive(Debug)]
pub(crate) struct HotkeyRegistry {
    handler_ref: *mut c_void,
    refs: Vec<*mut c_void>,
    bindings: HashMap<u32, Command>,
}

impl HotkeyRegistry {
    pub(crate) fn new(handler: EventHandlerProc) -> Result<Self, crate::MacError> {
        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let mut handler_ref: *mut c_void = std::ptr::null_mut();
        // SAFETY: Installs a handler scoped strictly to `kEventHotKeyPressed` on this app's target.
        let status = unsafe {
            InstallEventHandler(
                GetApplicationEventTarget(),
                handler,
                1,
                &spec,
                std::ptr::null_mut(),
                &mut handler_ref,
            )
        };
        if status != 0 || handler_ref.is_null() {
            return Err(crate::MacError::Platform {
                operation: "InstallEventHandler",
                detail: format!("Carbon OSStatus {status}"),
            });
        }
        Ok(Self {
            handler_ref,
            refs: Vec::new(),
            bindings: HashMap::new(),
        })
    }

    pub(crate) fn apply(&mut self, keybindings: &[KeybindingConfig]) {
        self.clear();
        // SAFETY: `GetApplicationEventTarget` returns the main Carbon event target.
        let target = unsafe { GetApplicationEventTarget() };
        for (idx, kb) in keybindings.iter().enumerate() {
            let Some(mac_key) = to_mac_hotkey(kb.hotkey) else {
                eprintln!(
                    "[tessera-macos] warning: unmapped key `{}` skipped",
                    kb.raw_keys
                );
                continue;
            };
            let id = (idx as u32) + 1;
            let hk_id = EventHotKeyID {
                signature: HOTKEY_SIGNATURE,
                id,
            };
            let mut hk_ref: *mut c_void = std::ptr::null_mut();
            // SAFETY: Registers a single explicit shortcut; no passive keystroke capture occurs.
            let status = unsafe {
                RegisterEventHotKey(
                    mac_key.key_code,
                    mac_key.modifiers,
                    hk_id,
                    target,
                    0,
                    &mut hk_ref,
                )
            };
            if status == 0 && !hk_ref.is_null() {
                self.refs.push(hk_ref);
                self.bindings.insert(id, kb.command.clone());
            } else {
                eprintln!(
                    "[tessera-macos] warning: could not register hotkey `{}` (status={status})",
                    kb.raw_keys
                );
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        for hk_ref in self.refs.drain(..) {
            // SAFETY: Each pointer was returned by `RegisterEventHotKey`.
            let _ = unsafe { UnregisterEventHotKey(hk_ref) };
        }
        self.bindings.clear();
    }

    pub(crate) fn command_for(&self, id: u32) -> Option<Command> {
        self.bindings.get(&id).cloned()
    }
}

impl Drop for HotkeyRegistry {
    fn drop(&mut self) {
        self.clear();
        if !self.handler_ref.is_null() {
            // SAFETY: `handler_ref` was returned by `InstallEventHandler`.
            let _ = unsafe { RemoveEventHandler(self.handler_ref) };
            self.handler_ref = std::ptr::null_mut();
        }
    }
}

/// Extracts the hotkey ID from a Carbon `kEventHotKeyPressed` event.
///
/// # Safety
/// `event` must be a valid `EventRef` supplied to the installed keyboard handler.
pub(crate) unsafe fn extract_hotkey_id(event: *mut c_void) -> Option<u32> {
    let mut hk_id = EventHotKeyID {
        signature: 0,
        id: 0,
    };
    let mut actual_size: usize = 0;
    // SAFETY: `hk_id` buffer matches `std::mem::size_of::<EventHotKeyID>()`.
    let status = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>(),
            &mut actual_size,
            std::ptr::from_mut(&mut hk_id).cast::<c_void>(),
        )
    };
    if status == 0 && hk_id.signature == HOTKEY_SIGNATURE {
        Some(hk_id.id)
    } else {
        None
    }
}
