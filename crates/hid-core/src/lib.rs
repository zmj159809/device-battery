pub mod bluetooth;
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
}
