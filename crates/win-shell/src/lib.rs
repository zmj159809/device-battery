//! Native Windows shell integration (dynamic tray icons, single-instance guard,
//! and startup registry entry).

mod icon_render;
mod single_instance;
mod startup;
mod tray;

pub use icon_render::{TrayIconRgba, render_tray_icon_rgba};
pub use single_instance::SingleInstanceGuard;
pub use startup::{
    STARTUP_TASK_ID, is_launch_at_startup_enabled, is_packaged_msix, set_launch_at_startup,
};
pub use tray::{TrayHandle, TrayHost, wake_existing_instance};

use thiserror::Error;

/// Errors produced by native Windows shell integration.
#[derive(Debug, Error)]
pub enum WinShellError {
    #[error("failed to create single-instance mutex: {0}")]
    MutexCreate(String),
    #[error("registry operation failed: {0}")]
    Registry(String),
    #[error("failed to resolve executable path: {0}")]
    ExecutablePath(String),
    #[error("failed to create tray icon: {0}")]
    IconCreate(String),
    #[error("failed to start tray host thread: {0}")]
    TrayThread(String),
    #[error("failed to create tray message window: {0}")]
    WindowCreate(String),
}

pub(crate) fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn write_wide_fixed<const N: usize>(buf: &mut [u16; N], text: &str) {
    buf.fill(0);
    if N == 0 {
        return;
    }
    let limit = N - 1;
    let mut idx = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if idx + len > limit {
            break;
        }
        ch.encode_utf16(&mut buf[idx..idx + len]);
        idx += len;
    }
}

/// Attach to the parent console when running a GUI-subsystem release build with CLI flags
/// and stdout is not already redirected to a valid pipe or file.
pub fn attach_parent_console_if_missing() {
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let has_valid_stdout = matches!(out, Ok(h) if !h.is_invalid() && !h.0.is_null());
        if !has_valid_stdout {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::write_wide_fixed;

    #[test]
    fn write_wide_fixed_null_terminates_and_truncates_on_char_boundary() {
        let mut buf = [0xFFFFu16; 6];
        write_wide_fixed(&mut buf, "ab😀cd");
        // 'a' (1) + 'b' (1) + '😀' (2) = 4 <= 5; 'c' (1) = 5 <= 5; 'd' truncated.
        assert_eq!(buf[5], 0);
        let end = buf.iter().position(|&c| c == 0).unwrap();
        assert_eq!(String::from_utf16(&buf[..end]).unwrap(), "ab😀c");

        let mut small = [0xFFFFu16; 4];
        write_wide_fixed(&mut small, "ab😀");
        // 'a' (1) + 'b' (1) = 2; '😀' (2) would need 4 > 3, so it is not split.
        assert_eq!(small[3], 0);
        let end = small.iter().position(|&c| c == 0).unwrap();
        assert_eq!(String::from_utf16(&small[..end]).unwrap(), "ab");
    }
}
