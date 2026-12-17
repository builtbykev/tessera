use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};

use crate::{AutostartStatus, PlatformError};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "Tessera";

struct HkeyGuard(HKEY);

impl Drop for HkeyGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an open registry key handle owned exclusively by this guard.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Registers Tessera in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` using a
/// quoted executable path (mitigates unquoted-path hijacking, requires no Admin privileges).
pub(crate) fn enable_autostart(exe_path: &Path) -> Result<(), PlatformError> {
    let canonical = exe_path
        .canonicalize()
        .unwrap_or_else(|_| exe_path.to_path_buf());
    // Strip extended-length prefix (`\\?\`) if present so Explorer/Run parses it cleanly.
    let display = canonical.to_string_lossy();
    let cleaned = display.strip_prefix(r"\\?\").unwrap_or(&display);
    let quoted = format!("\"{cleaned}\"");

    let subkey = to_wide_null(OsStr::new(RUN_SUBKEY));
    let value_name = to_wide_null(OsStr::new(VALUE_NAME));
    let data_wide = to_wide_null(OsStr::new(&quoted));

    let mut hkey = HKEY::default();
    // SAFETY: `subkey` is null-terminated UTF-16 and `hkey` is a valid out-pointer.
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open_res.is_err() {
        return Err(PlatformError::Win32 {
            operation: "RegOpenKeyExW(Run)",
            detail: format!("{open_res:?}"),
        });
    }
    let _guard = HkeyGuard(hkey);

    // SAFETY: `data_wide` is a valid UTF-16 slice whose byte slice lives for this call.
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(
            data_wide.as_ptr().cast::<u8>(),
            data_wide.len().saturating_mul(std::mem::size_of::<u16>()),
        )
    };

    // SAFETY: `hkey` is open with `KEY_SET_VALUE`, `value_name` is null-terminated,
    // and `bytes` contains valid null-terminated UTF-16 for `REG_SZ`.
    let set_res =
        unsafe { RegSetValueExW(hkey, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(bytes)) };
    if set_res.is_err() {
        return Err(PlatformError::Win32 {
            operation: "RegSetValueExW(Tessera)",
            detail: format!("{set_res:?}"),
        });
    }
    Ok(())
}

/// Removes the `Tessera` entry from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub(crate) fn disable_autostart() -> Result<(), PlatformError> {
    let subkey = to_wide_null(OsStr::new(RUN_SUBKEY));
    let value_name = to_wide_null(OsStr::new(VALUE_NAME));

    let mut hkey = HKEY::default();
    // SAFETY: `subkey` is null-terminated UTF-16 and `hkey` is a valid out-pointer.
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open_res.is_err() {
        return Err(PlatformError::Win32 {
            operation: "RegOpenKeyExW(Run)",
            detail: format!("{open_res:?}"),
        });
    }
    let _guard = HkeyGuard(hkey);

    // SAFETY: `hkey` is valid with `KEY_SET_VALUE` and `value_name` is null-terminated.
    let del_res = unsafe { RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr())) };
    if del_res == ERROR_FILE_NOT_FOUND || del_res.is_ok() {
        Ok(())
    } else {
        Err(PlatformError::Win32 {
            operation: "RegDeleteValueW(Tessera)",
            detail: format!("{del_res:?}"),
        })
    }
}

/// Checks whether Tessera is currently registered in the user Run key.
pub(crate) fn autostart_status() -> Result<AutostartStatus, PlatformError> {
    let subkey = to_wide_null(OsStr::new(RUN_SUBKEY));
    let value_name = to_wide_null(OsStr::new(VALUE_NAME));

    let mut hkey = HKEY::default();
    // SAFETY: `subkey` is null-terminated UTF-16 and `hkey` is a valid out-pointer.
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if open_res.is_err() {
        return Err(PlatformError::Win32 {
            operation: "RegOpenKeyExW(Run)",
            detail: format!("{open_res:?}"),
        });
    }
    let _guard = HkeyGuard(hkey);

    let mut value_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;

    // SAFETY: First call queries required buffer size only (`lpData = None`).
    let size_res = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_len),
        )
    };
    if size_res == ERROR_FILE_NOT_FOUND {
        return Ok(AutostartStatus::Disabled);
    }
    if size_res.is_err() {
        return Err(PlatformError::Win32 {
            operation: "RegQueryValueExW(size)",
            detail: format!("{size_res:?}"),
        });
    }

    let u16_len = (byte_len as usize).div_ceil(2).max(1);
    let mut buf = vec![0u16; u16_len];
    let mut actual_bytes = (buf.len() * 2) as u32;

    // SAFETY: `buf` has capacity `actual_bytes` bytes and is valid for writing.
    let read_res = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(PWSTR(buf.as_mut_ptr()).0.cast::<u8>()),
            Some(&mut actual_bytes),
        )
    };
    if read_res.is_err() {
        return Err(PlatformError::Win32 {
            operation: "RegQueryValueExW(read)",
            detail: format!("{read_res:?}"),
        });
    }

    let read_u16 = ((actual_bytes as usize) / 2).min(buf.len());
    let slice = &buf[..read_u16];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let value = String::from_utf16_lossy(&slice[..end]);
    Ok(AutostartStatus::Enabled(value))
}
