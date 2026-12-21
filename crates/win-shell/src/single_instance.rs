//! Named Windows mutex guard preventing duplicate app instances.

use crate::{WinShellError, to_wide};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows_core::PCWSTR;

/// Default mutex name for the main device-battery application.
pub const DEFAULT_MUTEX_NAME: &str = "Local\\DeviceBatterySingleInstance";

/// Owns an acquired named Windows mutex and closes its handle on drop.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

// The mutex is created unowned (`binitialowner = false`), so closing the kernel handle
// from another thread is safe and carries no thread-affinity requirement.
unsafe impl Send for SingleInstanceGuard {}

impl SingleInstanceGuard {
    /// Attempts to acquire the default single-instance mutex (`Local\DeviceBatterySingleInstance`).
    ///
    /// Returns `Ok(None)` if another instance already holds the mutex.
    pub fn acquire_default() -> Result<Option<Self>, WinShellError> {
        Self::try_acquire(DEFAULT_MUTEX_NAME)
    }

    /// Attempts to acquire a named Windows mutex.
    ///
    /// Returns `Ok(None)` when the mutex already exists.
    pub fn try_acquire(name: &str) -> Result<Option<Self>, WinShellError> {
        let wide = to_wide(name);
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
            .map_err(|err| WinShellError::MutexCreate(err.to_string()))?;
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SingleInstanceGuard;

    #[test]
    fn duplicate_acquire_returns_none_until_dropped() {
        let name = format!("Local\\DeviceBatteryTestMutex_{}", std::process::id());
        let first = SingleInstanceGuard::try_acquire(&name)
            .expect("first acquire should succeed")
            .expect("first guard should be acquired");
        let second =
            SingleInstanceGuard::try_acquire(&name).expect("second acquire should not error");
        assert!(second.is_none());
        drop(first);
        let third = SingleInstanceGuard::try_acquire(&name)
            .expect("third acquire should succeed")
            .expect("mutex should be acquirable after drop");
        drop(third);
    }
}
