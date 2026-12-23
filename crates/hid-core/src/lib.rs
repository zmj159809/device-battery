pub mod bluetooth;
pub mod guard;
pub mod hotplug;
pub mod std_battery;
pub mod topology;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum HidCoreError {
    #[error("Windows CfgMgr32 call `{func}` failed with CONFIGRET({code})")]
    ConfigRet { func: &'static str, code: u32 },
    #[error("Windows API error: {0}")]
    Win32(#[from] windows_core::Error),
    #[error("HID preparsed data unavailable for path")]
    NoPreparsedData,
    #[error("HIDP call `{func}` failed with NTSTATUS(0x{status:08X})")]
    HidpStatus { func: &'static str, status: u32 },
    #[error("HID write rejected by safety policy: {0}")]
    PolicyRejected(String),
    #[error("HID write budget exhausted ({limit} writes max)")]
    WriteBudgetExhausted { limit: usize },
    #[error("HID report length mismatch: expected {expected} bytes, got {actual}")]
    ReportLengthMismatch { expected: usize, actual: usize },
    #[error("HID device path rejected before open: {0}")]
    PathRejected(String),
    #[error("HID overlapped I/O failed during `{op}`: {source}")]
    IoFailed {
        op: &'static str,
        source: windows_core::Error,
    },
}

impl HidCoreError {
    pub fn is_transient_io(&self) -> bool {
        use windows::Win32::Foundation::{
            ERROR_BUSY, ERROR_OPERATION_ABORTED, ERROR_RETRY, ERROR_SEM_TIMEOUT, ERROR_TIMEOUT,
        };

        let Self::IoFailed { op, source } = self else {
            return false;
        };
        let code = source.code();
        // CancelIoEx can turn a write deadline into ERROR_OPERATION_ABORTED.
        (*op == "WriteFile(timeout)" && code == ERROR_OPERATION_ABORTED.to_hresult())
            || [ERROR_TIMEOUT, ERROR_SEM_TIMEOUT, ERROR_BUSY, ERROR_RETRY]
                .iter()
                .any(|err| code == err.to_hresult())
    }
}
