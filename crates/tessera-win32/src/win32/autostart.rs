use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HWND};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::{AutostartStatus, PlatformError};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "Tessera";
const MAX_AUTOSTART_BYTES: u32 = 4096;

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

fn copy_and_sync(src: &mut fs::File, dst: &mut fs::File) -> std::io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
    }
    dst.sync_all()
}

fn is_same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Copies `exe_path` into `install_dir\tessera.exe` (if not already running from there)
/// and registers that permanent path in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub(crate) fn install_and_enable_autostart(
    exe_path: &Path,
    install_dir: &Path,
) -> Result<PathBuf, PlatformError> {
    fs::create_dir_all(install_dir).map_err(|e| PlatformError::Win32 {
        operation: "create_dir_all(install_dir)",
        detail: e.to_string(),
    })?;

    let target_exe = install_dir.join("tessera.exe");
    let registered_path = if is_same_path(exe_path, &target_exe) {
        target_exe
    } else {
        // Atomic copy via `.tmp` + `sync_all()` + `.old` swap (never overwrites `tessera.exe`
        // in place or leaves a truncated image on disk-full/crash).
        let tmp_exe = install_dir.join("tessera.exe.tmp");
        let old_exe = install_dir.join("tessera.exe.old");
        let _ = fs::remove_file(&tmp_exe);
        let _ = fs::remove_file(&old_exe);

        let mut src = fs::File::open(exe_path).map_err(|e| PlatformError::Win32 {
            operation: "open(current_exe)",
            detail: e.to_string(),
        })?;
        let mut dst = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_exe)
            .map_err(|e| PlatformError::Win32 {
                operation: "create(tessera.exe.tmp)",
                detail: e.to_string(),
            })?;
        let copy_res = copy_and_sync(&mut src, &mut dst);
        drop(dst);
        if let Err(e) = copy_res {
            let _ = fs::remove_file(&tmp_exe);
            return Err(PlatformError::Win32 {
                operation: "copy(tessera.exe.tmp)",
                detail: e.to_string(),
            });
        }

        let mut last_err = None;
        for attempt in 0..10 {
            let had_existing = fs::symlink_metadata(&target_exe).is_ok();
            if had_existing {
                if let Err(e) = fs::rename(&target_exe, &old_exe) {
                    last_err = Some(e);
                    if attempt < 9 {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    continue;
                }
            }
            match fs::rename(&tmp_exe, &target_exe) {
                Ok(()) => {
                    let _ = fs::remove_file(&old_exe);
                    last_err = None;
                    break;
                }
                Err(e) => {
                    if had_existing {
                        let _ = fs::rename(&old_exe, &target_exe);
                    }
                    last_err = Some(e);
                    if attempt < 9 {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            }
        }
        if let Some(e) = last_err {
            let _ = fs::remove_file(&tmp_exe);
            return Err(PlatformError::Win32 {
                operation: "replace(tessera.exe)",
                detail: e.to_string(),
            });
        }
        target_exe
    };

    enable_autostart(&registered_path)?;
    Ok(registered_path)
}

/// If user autostart is currently enabled and points at `install_dir\tessera.exe`,
/// refreshes it when the running binary is outside `install_dir`.
pub(crate) fn sync_autostart_binary_if_enabled(exe_path: &Path, install_dir: &Path) {
    let Ok(AutostartStatus::Enabled(cmd)) = autostart_status() else {
        return;
    };
    let target_exe = install_dir.join("tessera.exe");
    let cleaned_cmd = cmd.trim_matches('"');
    if !is_same_path(Path::new(cleaned_cmd), &target_exe) {
        return;
    }
    let _ = install_and_enable_autostart(exe_path, install_dir);
}

/// Opens `dir` in Windows Explorer so the user can edit `config.yaml` with one click.
pub(crate) fn open_folder_in_explorer(hwnd: HWND, dir: &Path) {
    let _ = fs::create_dir_all(dir);
    if !dir.is_dir() {
        return;
    }
    let verb = to_wide_null(OsStr::new("explore"));
    let path_w = to_wide_null(dir.as_os_str());
    // SAFETY: `verb` and `path_w` are valid null-terminated UTF-16 strings pointing to an existing dir.
    unsafe {
        let _ = ShellExecuteW(
            hwnd,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Registers Tessera in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` using a
/// quoted executable path (mitigates unquoted-path hijacking, requires no Admin privileges).
pub(crate) fn enable_autostart(exe_path: &Path) -> Result<(), PlatformError> {
    let canonical = exe_path
        .canonicalize()
        .unwrap_or_else(|_| exe_path.to_path_buf());
    // Strip extended-length prefix (`\\?\UNC\` -> `\\`, `\\?\` -> ``) so Explorer/Run parses it.
    let display = canonical.to_string_lossy();
    let cleaned = if let Some(unc) = display.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        display.strip_prefix(r"\\?\").unwrap_or(&display).to_owned()
    };
    let quoted = format!("\"{cleaned}\"");

    let subkey = to_wide_null(OsStr::new(RUN_SUBKEY));
    let value_name = to_wide_null(OsStr::new(VALUE_NAME));
    let data_wide = to_wide_null(OsStr::new(&quoted));

    let mut hkey = HKEY::default();
    // SAFETY: `subkey` is null-terminated UTF-16 and `hkey` is a valid out-pointer.
    let open_res = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if open_res.is_err() {
        return Err(PlatformError::Win32 {
            operation: "RegCreateKeyExW(Run)",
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
    if open_res == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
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
    if open_res == ERROR_FILE_NOT_FOUND {
        return Ok(AutostartStatus::Disabled);
    }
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
    if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
        return Ok(AutostartStatus::Disabled);
    }

    if byte_len > MAX_AUTOSTART_BYTES {
        return Err(PlatformError::Win32 {
            operation: "RegQueryValueExW(size)",
            detail: format!("unexpectedly large value ({byte_len} bytes)"),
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
    if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
        return Ok(AutostartStatus::Disabled);
    }

    let read_u16 = ((actual_bytes as usize) / 2).min(buf.len());
    let slice = &buf[..read_u16];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let value = String::from_utf16_lossy(&slice[..end]);
    Ok(AutostartStatus::Enabled(value))
}
