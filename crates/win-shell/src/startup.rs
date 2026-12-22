//! Per-user launch-at-startup registration.
//!
//! Uses native WinRT `StartupTask` when running inside an MSIX package, and falls back
//! to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` for unpackaged builds.

use crate::{WinShellError, to_wide};
use std::path::Path;
use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, NO_ERROR, WIN32_ERROR,
};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_core::{HSTRING, PCWSTR};

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const STARTUP_VALUE_NAME: &str = "DeviceBattery";
/// Must match `<desktop:StartupTask TaskId="...">` in `packaging/msix/AppxManifest.xml`.
pub const STARTUP_TASK_ID: &str = "DeviceBatteryStartup";

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// Returns `true` when the current process runs with an MSIX package identity.
pub fn is_packaged_msix() -> bool {
    let mut len: u32 = 0;
    let status = unsafe { GetCurrentPackageFullName(&mut len, None) };
    status == ERROR_INSUFFICIENT_BUFFER || status == NO_ERROR
}

fn ensure_process_mta() {
    static MTA_INIT: std::sync::Once = std::sync::Once::new();
    MTA_INIT.call_once(|| {
        // Keep the process MTA alive for the lifetime of the process so WinRT
        // `FactoryCache<StartupTask, IStartupTaskStatics>` pointers cached by
        // `windows-core` are never invalidated by apartment teardown (`RoUninitialize`).
        let _ = unsafe { CoIncrementMTAUsage() };
    });
}

fn with_winrt_mta<T, F>(f: F) -> Result<T, WinShellError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, WinShellError> + Send + 'static,
{
    std::thread::spawn(move || {
        ensure_process_mta();
        f()
    })
    .join()
    .map_err(|_| WinShellError::Registry("MSIX StartupTask worker thread panicked".into()))?
}

fn is_msix_startup_enabled() -> Result<bool, WinShellError> {
    with_winrt_mta(|| {
        let task_id = HSTRING::from(STARTUP_TASK_ID);
        let task = StartupTask::GetAsync(&task_id)
            .and_then(|op| op.join())
            .map_err(|err| WinShellError::Registry(format!("StartupTask::GetAsync failed: {err}")))?;
        let state = task
            .State()
            .map_err(|err| WinShellError::Registry(format!("StartupTask::State failed: {err}")))?;
        Ok(matches!(
            state,
            StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy
        ))
    })
}

fn set_msix_startup_enabled(enabled: bool) -> Result<(), WinShellError> {
    with_winrt_mta(move || {
        let task_id = HSTRING::from(STARTUP_TASK_ID);
        let task = StartupTask::GetAsync(&task_id)
            .and_then(|op| op.join())
            .map_err(|err| WinShellError::Registry(format!("StartupTask::GetAsync failed: {err}")))?;
        if enabled {
            let state = task
                .RequestEnableAsync()
                .and_then(|op| op.join())
                .map_err(|err| {
                    WinShellError::Registry(format!("StartupTask::RequestEnableAsync failed: {err}"))
                })?;
            match state {
                StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy => Ok(()),
                StartupTaskState::DisabledByUser => Err(WinShellError::Registry(
                    "已在 Windows 设置 → 应用 → 启动 中禁用，请在系统设置中重新开启".into(),
                )),
                StartupTaskState::DisabledByPolicy => Err(WinShellError::Registry(
                    "开机自启已被系统策略禁用".into(),
                )),
                _ => Err(WinShellError::Registry(format!(
                    "未能开启 MSIX 开机自启（状态码 {}）",
                    state.0
                ))),
            }
        } else {
            task.Disable()
                .map_err(|err| WinShellError::Registry(format!("StartupTask::Disable failed: {err}")))
        }
    })
}

/// Formats the quoted command line written to the `Run` registry key.
pub fn format_startup_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Returns `true` when launch-at-startup is currently enabled.
pub fn is_launch_at_startup_enabled() -> bool {
    if is_packaged_msix() {
        return is_msix_startup_enabled().unwrap_or(false);
    }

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
    if is_packaged_msix() {
        return set_msix_startup_enabled(enabled);
    }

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

    #[test]
    fn unpackaged_test_runner_reports_non_msix_and_valid_task_id() {
        assert!(!super::is_packaged_msix());
        assert_eq!(super::STARTUP_TASK_ID, "DeviceBatteryStartup");
    }

    #[test]
    fn repeated_startup_task_calls_do_not_crash() {
        for _ in 0..3 {
            let _ = super::is_msix_startup_enabled();
        }
    }
}
