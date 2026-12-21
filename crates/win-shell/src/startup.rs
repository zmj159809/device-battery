//! Per-user launch-at-startup registration under `HKCU\...\Run`.

use crate::{WinShellError, to_wide};
use std::path::Path;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, NO_ERROR, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_core::PCWSTR;

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const STARTUP_VALUE_NAME: &str = "DeviceBattery";

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// Formats the quoted command line written to the `Run` registry key.
pub fn format_startup_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Returns `true` when the `DeviceBattery` startup entry exists and is non-empty.
pub fn is_launch_at_startup_enabled() -> bool {
    let subkey = to_wide(RUN_KEY_PATH);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    };
    if status != NO_ERROR {
        return false;
    }
    let _guard = RegKeyGuard(hkey);

    let value_name = to_wide(STARTUP_VALUE_NAME);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;
    let query_size = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_len),
        )
    };
    if query_size != NO_ERROR || value_type != REG_SZ || byte_len == 0 {
        return false;
    }

    let mut bytes = vec![0u8; byte_len as usize];
    let query_data = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(bytes.as_mut_ptr()),
            Some(&mut byte_len),
        )
    };
    if query_data != NO_ERROR || value_type != REG_SZ {
        return false;
    }

    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let text = String::from_utf16_lossy(&units);
    !text.trim_end_matches('\0').trim().is_empty()
}

/// Enables or disables launching the current executable at Windows sign-in.
pub fn set_launch_at_startup(enabled: bool) -> Result<(), WinShellError> {
    let subkey = to_wide(RUN_KEY_PATH);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != NO_ERROR {
        return Err(registry_error("open Run key", status));
    }
    let _guard = RegKeyGuard(hkey);

    let value_name = to_wide(STARTUP_VALUE_NAME);
    if enabled {
        let exe = std::env::current_exe()
            .map_err(|err| WinShellError::ExecutablePath(err.to_string()))?;
        let command = format_startup_command(&exe);
        let wide = to_wide(&command);
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
        let set_status = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_SZ,
                Some(&bytes),
            )
        };
        if set_status != NO_ERROR {
            return Err(registry_error("set DeviceBattery startup value", set_status));
        }
    } else {
        let delete_status = unsafe { RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr())) };
        if delete_status != NO_ERROR && delete_status != ERROR_FILE_NOT_FOUND {
            return Err(registry_error(
                "delete DeviceBattery startup value",
                delete_status,
            ));
        }
    }
    Ok(())
}

fn registry_error(action: &str, code: WIN32_ERROR) -> WinShellError {
    WinShellError::Registry(format!("{action} (Win32 error {})", code.0))
}

#[cfg(test)]
mod tests {
    use super::format_startup_command;
    use std::path::Path;

    #[test]
    fn format_startup_command_wraps_exe_path_in_quotes() {
        let path = Path::new(r"C:\Program Files\Device Battery\device-battery.exe");
        assert_eq!(
            format_startup_command(path),
            r#""C:\Program Files\Device Battery\device-battery.exe""#
        );
    }
}
