//! Minimal, RAII-guarded CoreFoundation & geometry helpers for macOS.

use std::ffi::{c_char, c_void};

pub(crate) type CFTypeRef = *const c_void;
pub(crate) type CFIndex = isize;

pub(crate) const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub(crate) const K_CF_NUMBER_SINT32_TYPE: i32 = 3;
pub(crate) const K_CF_NUMBER_SINT64_TYPE: i32 = 4;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub(crate) static kCFBooleanTrue: CFTypeRef;
    pub(crate) static kCFBooleanFalse: CFTypeRef;
    pub(crate) static kCFRunLoopCommonModes: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;

    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    pub(crate) fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    pub(crate) fn CFArrayGetTypeID() -> usize;
    pub(crate) fn CFEqual(cf1: CFTypeRef, cf2: CFTypeRef) -> bool;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: u32,
        is_external: bool,
    ) -> CFTypeRef;
    fn CFStringGetLength(the_string: CFTypeRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(
        the_string: CFTypeRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> bool;
    pub(crate) fn CFArrayGetCount(the_array: CFTypeRef) -> CFIndex;
    pub(crate) fn CFArrayGetValueAtIndex(the_array: CFTypeRef, idx: CFIndex) -> CFTypeRef;
    pub(crate) fn CFDictionaryGetValue(the_dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: CFIndex,
        key_callbacks: *const u8,
        value_callbacks: *const u8,
    ) -> CFTypeRef;
    fn CFNumberGetValue(number: CFTypeRef, the_type: i32, value_ptr: *mut c_void) -> bool;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> bool;
    pub(crate) fn CFRunLoopGetCurrent() -> CFTypeRef;
    pub(crate) fn CFRunLoopAddSource(rl: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    pub(crate) fn CFRunLoopRemoveSource(rl: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
}

/// Owned CoreFoundation reference that automatically calls `CFRelease` on drop.
#[derive(Debug)]
pub(crate) struct CfOwned(CFTypeRef);

impl CfOwned {
    /// Takes ownership of a CF reference returned by a `Create`/`Copy` function (returns `None` on null).
    ///
    /// # Safety
    /// Caller must guarantee `raw` follows CoreFoundation's Create/Copy ownership rule.
    pub(crate) unsafe fn from_raw(raw: CFTypeRef) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    /// Retains a borrowed CF reference (Get Rule) and returns an owned guard.
    ///
    /// # Safety
    /// `raw` must be null or a valid CoreFoundation object reference.
    pub(crate) unsafe fn retain(raw: CFTypeRef) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is non-null and valid per caller contract.
        unsafe { Self::from_raw(CFRetain(raw)) }
    }

    pub(crate) const fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned non-null CoreFoundation reference.
            unsafe { CFRelease(self.0) };
        }
    }
}

impl PartialEq for CfOwned {
    fn eq(&self, other: &Self) -> bool {
        // SAFETY: Both references are valid non-null CF objects.
        unsafe { CFEqual(self.0, other.0) }
    }
}

/// Creates a `CFString` from a Rust `&str`.
pub(crate) fn cf_string(s: &str) -> Option<CfOwned> {
    let len = CFIndex::try_from(s.len()).ok()?;
    // SAFETY: `s.as_ptr()` is valid for `len` bytes; result follows the Create rule.
    unsafe {
        let raw = CFStringCreateWithBytes(
            std::ptr::null(),
            s.as_ptr(),
            len,
            K_CF_STRING_ENCODING_UTF8,
            false,
        );
        CfOwned::from_raw(raw)
    }
}

/// Reads a `CFString` reference into a Rust `String`.
///
/// # Safety
/// `raw` must be null or a valid `CFStringRef`.
pub(crate) unsafe fn cf_to_string(raw: CFTypeRef) -> Option<String> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: Validates runtime CF type ID before calling `CFString*` functions.
    unsafe {
        if CFGetTypeID(raw) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(raw);
        let max_bytes =
            CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8).checked_add(1)?;
        if max_bytes <= 0 || max_bytes > 16 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; max_bytes as usize];
        let ok = CFStringGetCString(
            raw,
            buf.as_mut_ptr().cast::<c_char>(),
            max_bytes,
            K_CF_STRING_ENCODING_UTF8,
        );
        if !ok {
            return None;
        }
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..nul]).into_owned())
    }
}

/// Reads a `CFNumber` as `i32`.
///
/// # Safety
/// `raw` must be null or a valid `CFNumberRef`.
pub(crate) unsafe fn cf_to_i32(raw: CFTypeRef) -> Option<i32> {
    if raw.is_null() {
        return None;
    }
    let mut out: i32 = 0;
    // SAFETY: Validates runtime CF type ID before calling `CFNumberGetValue`.
    let ok = unsafe {
        if CFGetTypeID(raw) != CFNumberGetTypeID() {
            return None;
        }
        CFNumberGetValue(
            raw,
            K_CF_NUMBER_SINT32_TYPE,
            std::ptr::from_mut(&mut out).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

/// Reads a `CFNumber` as `i64`.
///
/// # Safety
/// `raw` must be null or a valid `CFNumberRef`.
pub(crate) unsafe fn cf_to_i64(raw: CFTypeRef) -> Option<i64> {
    if raw.is_null() {
        return None;
    }
    let mut out: i64 = 0;
    // SAFETY: Validates runtime CF type ID before calling `CFNumberGetValue`.
    let ok = unsafe {
        if CFGetTypeID(raw) != CFNumberGetTypeID() {
            return None;
        }
        CFNumberGetValue(
            raw,
            K_CF_NUMBER_SINT64_TYPE,
            std::ptr::from_mut(&mut out).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

/// Reads a `CFBoolean` as `bool`.
///
/// # Safety
/// `raw` must be null or a valid `CFBooleanRef`.
pub(crate) unsafe fn cf_to_bool(raw: CFTypeRef) -> Option<bool> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: Validates runtime CF type ID before calling `CFBooleanGetValue`.
    unsafe {
        if CFGetTypeID(raw) != CFBooleanGetTypeID() {
            return None;
        }
        Some(CFBooleanGetValue(raw))
    }
}

/// Creates a single-entry `CFDictionary`.
pub(crate) fn cf_dict_single(key: CFTypeRef, value: CFTypeRef) -> Option<CfOwned> {
    let keys = [key];
    let vals = [value];
    // SAFETY: Standard CoreFoundation dictionary callbacks with valid non-null entries.
    unsafe {
        let raw = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
            std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
        );
        CfOwned::from_raw(raw)
    }
}
