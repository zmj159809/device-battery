//! Guarded Windows Overlapped HID transport layer and offline mock replay transport.
//!
//! Safety invariants:
//! - Writes require an explicit expected report length, an optional preparsed Report-ID check,
//!   a per-device frame validator closure, and a hard per-handle write budget.
//! - Overlapped `ReadFile`/`WriteFile` always cancel and wait for completion before returning
//!   on timeout so no kernel I/O can ever outlive a stack buffer.
//! - `PassiveHidReader` opens `GENERIC_READ` only and exposes zero write methods.

use crate::HidCoreError;
use crate::topology::HidInterfaceInfo;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetPreparsedData, HidP_InitializeReportForID,
    HidP_Output, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows_core::PCWSTR;

/// Per-device validator closure checked before every outbound HID report.
pub type WriteValidator = Box<dyn Fn(&[u8]) -> Result<(), String> + Send>;

/// Minimal bidirectional HID report transport abstracted for offline Mock replay tests.
pub trait HidTransport: Send {
    fn write_output(&mut self, report: &[u8]) -> Result<usize, HidCoreError>;
    /// Read one input report into `buf`. Returns `Ok(0)` on clean timeout.
    fn read_input(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, HidCoreError>;
}

struct OwnedHandle(HANDLE);
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedPreparsed(PHIDP_PREPARSED_DATA);
impl Drop for OwnedPreparsed {
    fn drop(&mut self) {
        if self.0.0 != 0 {
            unsafe {
                let _ = HidD_FreePreparsedData(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn create_manual_event() -> Result<OwnedHandle, HidCoreError> {
    let ev = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }?;
    Ok(OwnedHandle(ev))
}

fn clamp_timeout_ms(timeout: Duration) -> u32 {
    timeout.as_millis().min(u128::from(u16::MAX)) as u32
}

/// Verify via Windows `HidP_InitializeReportForID` that `report_id` exists as an Output report
/// on the given handle and matches `expected_len` bytes.
fn verify_output_report_id(
    handle: HANDLE,
    report_id: u8,
    expected_len: usize,
) -> Result<(), HidCoreError> {
    let mut raw_preparsed = PHIDP_PREPARSED_DATA::default();
    if !unsafe { HidD_GetPreparsedData(handle, &mut raw_preparsed) } {
        return Err(HidCoreError::NoPreparsedData);
    }
    let preparsed = OwnedPreparsed(raw_preparsed);
    let mut probe = vec![0u8; expected_len];
    let st = unsafe { HidP_InitializeReportForID(HidP_Output, report_id, preparsed.0, &mut probe) };
    if st != HIDP_STATUS_SUCCESS {
        return Err(HidCoreError::HidpStatus {
            func: "HidP_InitializeReportForID(Output)",
            status: st.0 as u32,
        });
    }
    Ok(())
}

enum ReadRequest<'a> {
    Input(&'a mut [u8]),
    DualSenseCalibration(&'a mut [u8]),
}

fn read_overlapped(
    handle: HANDLE,
    event: HANDLE,
    request: ReadRequest<'_>,
    timeout: Duration,
    stop: Option<&std::sync::atomic::AtomicBool>,
) -> Result<usize, HidCoreError> {
    if stop.is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed)) {
        return Ok(0);
    }
    unsafe {
        let _ = ResetEvent(event);
    }
    let mut overlapped = OVERLAPPED {
        hEvent: event,
        ..Default::default()
    };
    let mut transferred: u32 = 0;

    let (op, res) = match request {
        ReadRequest::Input([]) => return Ok(0),
        ReadRequest::Input(buf) => ("ReadFile", unsafe {
            ReadFile(
                handle,
                Some(buf),
                Some(&mut transferred),
                Some(&mut overlapped),
            )
        }),
        ReadRequest::DualSenseCalibration(buf) => {
            // hidclass.h: HID_OUT_CTL_CODE(100) returns data in the output buffer.
            const IOCTL_HID_GET_FEATURE: u32 = 0x000b_0192;
            buf[0] = 0x05;
            ("IOCTL_HID_GET_FEATURE", unsafe {
                DeviceIoControl(
                    handle,
                    IOCTL_HID_GET_FEATURE,
                    None,
                    0,
                    Some(buf.as_mut_ptr().cast()),
                    buf.len() as u32,
                    Some(&mut transferred),
                    Some(&mut overlapped),
                )
            })
        }
    };
    match res {
        Ok(()) => Ok(transferred as usize),
        Err(err) => {
            if err.code().0 as u32 != (0x8007_0000 | ERROR_IO_PENDING.0)
                && unsafe { GetLastError() } != ERROR_IO_PENDING
            {
                return Err(HidCoreError::IoFailed { op, source: err });
            }
            // Keep a single read pending between stop checks so a late device reply isn't lost.
            let wait = if let Some(stop) = stop {
                let start = std::time::Instant::now();
                loop {
                    let remaining = timeout.saturating_sub(start.elapsed());
                    if remaining.is_zero() || stop.load(std::sync::atomic::Ordering::Relaxed) {
                        break WAIT_TIMEOUT;
                    }
                    let wait = unsafe {
                        WaitForSingleObject(event, clamp_timeout_ms(remaining).clamp(1, 100))
                    };
                    if wait != WAIT_TIMEOUT {
                        break wait;
                    }
                }
            } else {
                unsafe { WaitForSingleObject(event, clamp_timeout_ms(timeout)) }
            };
            if wait == WAIT_OBJECT_0 {
                let mut completed: u32 = 0;
                unsafe { GetOverlappedResult(handle, &overlapped, &mut completed, false) }
                    .map_err(|e| HidCoreError::IoFailed {
                        op: "GetOverlappedResult(Read)",
                        source: e,
                    })?;
                Ok(completed as usize)
            } else if wait == WAIT_TIMEOUT {
                // Cancel and wait synchronously so the kernel never writes to `buf` after return.
                unsafe {
                    let _ = CancelIoEx(handle, Some(&overlapped));
                    let mut completed: u32 = 0;
                    let _ = GetOverlappedResult(handle, &overlapped, &mut completed, true);
                }
                Ok(0)
            } else {
                unsafe {
                    let _ = CancelIoEx(handle, Some(&overlapped));
                    let mut completed: u32 = 0;
                    let _ = GetOverlappedResult(handle, &overlapped, &mut completed, true);
                }
                Err(HidCoreError::IoFailed {
                    op: "WaitForSingleObject(Read)",
                    source: windows_core::Error::from_thread(),
                })
            }
        }
    }
}

/// Execute an overlapped `WriteFile` with guaranteed cancellation/drain before returning.
fn write_overlapped(
    handle: HANDLE,
    event: HANDLE,
    data: &[u8],
    timeout: Duration,
) -> Result<usize, HidCoreError> {
    unsafe {
        let _ = ResetEvent(event);
    }
    let mut overlapped = OVERLAPPED {
        hEvent: event,
        ..Default::default()
    };
    let mut transferred: u32 = 0;

    let res = unsafe {
        WriteFile(
            handle,
            Some(data),
            Some(&mut transferred),
            Some(&mut overlapped),
        )
    };
    match res {
        Ok(()) => Ok(transferred as usize),
        Err(err) => {
            if err.code().0 as u32 != (0x8007_0000 | ERROR_IO_PENDING.0)
                && unsafe { GetLastError() } != ERROR_IO_PENDING
            {
                return Err(HidCoreError::IoFailed {
                    op: "WriteFile",
                    source: err,
                });
            }
            let wait = unsafe { WaitForSingleObject(event, clamp_timeout_ms(timeout)) };
            if wait == WAIT_OBJECT_0 {
                let mut completed: u32 = 0;
                unsafe { GetOverlappedResult(handle, &overlapped, &mut completed, false) }
                    .map_err(|e| HidCoreError::IoFailed {
                        op: "GetOverlappedResult(Write)",
                        source: e,
                    })?;
                Ok(completed as usize)
            } else {
                unsafe {
                    let _ = CancelIoEx(handle, Some(&overlapped));
                    let mut completed: u32 = 0;
                    let _ = GetOverlappedResult(handle, &overlapped, &mut completed, true);
                }
                Err(HidCoreError::IoFailed {
                    op: if wait == WAIT_TIMEOUT {
                        "WriteFile(timeout)"
                    } else {
                        "WaitForSingleObject(Write)"
                    },
                    source: windows_core::Error::from_thread(),
                })
            }
        }
    }
}

/// Guarded bidirectional HID handle enforcing length checks, frame allowlist, and write budget.
pub struct GuardedHidDevice {
    handle: OwnedHandle,
    read_event: OwnedHandle,
    write_event: OwnedHandle,
    expected_output_len: usize,
    max_writes: usize,
    writes_used: usize,
    validator: WriteValidator,
    write_timeout: Duration,
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl GuardedHidDevice {
    /// Open a Windows HID interface for strictly guarded read/write battery queries.
    pub fn open(
        info: &HidInterfaceInfo,
        output_report_id: Option<u8>,
        expected_output_len: usize,
        max_writes: usize,
        validator: WriteValidator,
    ) -> Result<Self, HidCoreError> {
        if info.path.is_empty() {
            return Err(HidCoreError::PathRejected("empty device path".into()));
        }
        if expected_output_len == 0 || usize::from(info.output_report_len) != expected_output_len {
            return Err(HidCoreError::ReportLengthMismatch {
                expected: expected_output_len,
                actual: usize::from(info.output_report_len),
            });
        }

        let wide = to_wide_null(&info.path);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )?
        };
        let handle = OwnedHandle(raw);

        if let Some(report_id) = output_report_id {
            verify_output_report_id(handle.0, report_id, expected_output_len)?;
        }

        let read_event = create_manual_event()?;
        let write_event = create_manual_event()?;

        Ok(Self {
            handle,
            read_event,
            write_event,
            expected_output_len,
            max_writes,
            writes_used: 0,
            validator,
            write_timeout: Duration::from_millis(500),
            stop: None,
        })
    }

    pub fn set_stop_flag(&mut self, stop: Arc<std::sync::atomic::AtomicBool>) {
        self.stop = Some(stop);
    }

    pub fn writes_used(&self) -> usize {
        self.writes_used
    }

    pub fn reset_write_budget(&mut self, max_writes: usize) {
        self.writes_used = 0;
        self.max_writes = max_writes;
    }
}

impl HidTransport for GuardedHidDevice {
    fn write_output(&mut self, report: &[u8]) -> Result<usize, HidCoreError> {
        if self
            .stop
            .as_ref()
            .is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed))
        {
            return Err(HidCoreError::PolicyRejected("polling stopped".into()));
        }
        if self.writes_used >= self.max_writes {
            return Err(HidCoreError::WriteBudgetExhausted {
                limit: self.max_writes,
            });
        }
        if report.len() != self.expected_output_len {
            return Err(HidCoreError::ReportLengthMismatch {
                expected: self.expected_output_len,
                actual: report.len(),
            });
        }
        (self.validator)(report).map_err(HidCoreError::PolicyRejected)?;
        self.writes_used += 1;
        write_overlapped(
            self.handle.0,
            self.write_event.0,
            report,
            self.write_timeout,
        )
    }

    fn read_input(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, HidCoreError> {
        read_overlapped(
            self.handle.0,
            self.read_event.0,
            ReadRequest::Input(buf),
            timeout,
            self.stop.as_deref(),
        )
    }
}

fn dualsense_calibration_len(info: &HidInterfaceInfo) -> Option<usize> {
    if !matches!(
        (info.vendor_id, info.product_id, info.usage_page, info.usage),
        (0x054c, 0x0ce6 | 0x0df2, 1, 5)
    ) || !(78..=4096).contains(&info.input_report_len)
        || !(41..=4096).contains(&info.feature_report_len)
        || !info
            .input_reports
            .iter()
            .any(|r| r.report_id == 0x31 && r.proven_bytes == 78)
        || !info
            .feature_reports
            .iter()
            .any(|r| r.report_id == 5 && r.proven_bytes == 41)
    {
        return None;
    }
    let parent = info.physical_parent_id.as_deref().unwrap_or_default();
    let path = info.path.to_ascii_lowercase();
    let bluetooth = parent.starts_with("pnp:bthenum\\")
        || path.contains("hid#{00001124-0000-1000-8000-00805f9b34fb}")
        || path.contains("hid#bthenum");
    (bluetooth && !parent.starts_with("pnp:usb\\vid_054c&pid_"))
        .then_some(usize::from(info.feature_report_len))
}

/// Read-only Windows HID handle (`GENERIC_READ` only). Exposes zero write operations.
pub struct PassiveHidReader {
    handle: OwnedHandle,
    read_event: OwnedHandle,
    calibration_len: Option<usize>,
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl PassiveHidReader {
    pub fn open(info: &HidInterfaceInfo) -> Result<Self, HidCoreError> {
        if info.path.is_empty() {
            return Err(HidCoreError::PathRejected("empty device path".into()));
        }
        let wide = to_wide_null(&info.path);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )?
        };
        let handle = OwnedHandle(raw);
        let read_event = create_manual_event()?;
        Ok(Self {
            handle,
            read_event,
            calibration_len: dualsense_calibration_len(info),
            stop: None,
        })
    }

    pub fn set_stop_flag(&mut self, stop: Arc<std::sync::atomic::AtomicBool>) {
        self.stop = Some(stop);
    }

    pub fn read_dualsense_calibration(&mut self, stop: &std::sync::atomic::AtomicBool) -> bool {
        let Some(len) = self.calibration_len.take() else {
            return false;
        };
        // Windows expects the collection's maximum Feature length, not just the 41-byte report.
        let mut buf = vec![0; len];
        let result = read_overlapped(
            self.handle.0,
            self.read_event.0,
            ReadRequest::DualSenseCalibration(&mut buf),
            Duration::from_millis(250),
            Some(stop),
        );
        matches!(result, Ok(n) if (41..=len).contains(&n) && buf[0] == 0x05)
    }

    pub fn read_input(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, HidCoreError> {
        read_overlapped(
            self.handle.0,
            self.read_event.0,
            ReadRequest::Input(buf),
            timeout,
            self.stop.as_deref(),
        )
    }
}

/// Deterministic offline transport for replaying scripted HID packets in unit tests.
pub struct MockHidTransport {
    expected_output_len: usize,
    validator: WriteValidator,
    max_writes: usize,
    writes_used: usize,
    replies: VecDeque<Option<Vec<u8>>>,
    pub written: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl MockHidTransport {
    pub fn new(
        expected_output_len: usize,
        max_writes: usize,
        validator: WriteValidator,
        replies: impl IntoIterator<Item = Option<Vec<u8>>>,
    ) -> Self {
        Self {
            expected_output_len,
            validator,
            max_writes,
            writes_used: 0,
            replies: replies.into_iter().collect(),
            written: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn shared_log(&self) -> Arc<Mutex<Vec<Vec<u8>>>> {
        Arc::clone(&self.written)
    }
}

impl HidTransport for MockHidTransport {
    fn write_output(&mut self, report: &[u8]) -> Result<usize, HidCoreError> {
        if self.writes_used >= self.max_writes {
            return Err(HidCoreError::WriteBudgetExhausted {
                limit: self.max_writes,
            });
        }
        if report.len() != self.expected_output_len {
            return Err(HidCoreError::ReportLengthMismatch {
                expected: self.expected_output_len,
                actual: report.len(),
            });
        }
        (self.validator)(report).map_err(HidCoreError::PolicyRejected)?;
        self.writes_used += 1;
        if let Ok(mut log) = self.written.lock() {
            log.push(report.to_vec());
        }
        Ok(report.len())
    }

    fn read_input(&mut self, buf: &mut [u8], _timeout: Duration) -> Result<usize, HidCoreError> {
        let Some(Some(frame)) = self.replies.pop_front() else {
            return Ok(0);
        };
        let n = frame.len().min(buf.len());
        buf[..n].copy_from_slice(&frame[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_requires_a_proven_bluetooth_dualsense_collection() {
        let report = |report_id, proven_bytes| crate::topology::ReportIdCap {
            report_id,
            proven_bytes,
            value_caps: 1,
            button_caps: 0,
        };
        let mut info = HidInterfaceInfo {
            path: "hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6".into(),
            vendor_id: 0x054c,
            product_id: 0x0ce6,
            usage_page: 1,
            usage: 5,
            input_report_len: 78,
            input_reports: vec![report(0x31, 78)],
            feature_report_len: 64,
            feature_reports: vec![report(5, 41)],
            output_report_len: 0,
            output_reports: vec![],
            version_number: 0,
            manufacturer: None,
            product: None,
            interface_number: None,
            physical_parent_id: None,
            dev_instance_id: None,
            has_battery_usage: false,
        };
        assert_eq!(dualsense_calibration_len(&info), Some(64));
        info.product_id = 0x0df2;
        info.path = "hid#controller".into();
        info.physical_parent_id = Some("pnp:bthenum\\controller\\1".into());
        info.feature_report_len = 41;
        assert_eq!(dualsense_calibration_len(&info), Some(41));
        for change in [
            |i: &mut HidInterfaceInfo| i.product_id = 0x09cc,
            |i: &mut HidInterfaceInfo| i.vendor_id = 0x1234,
            |i: &mut HidInterfaceInfo| i.usage = 4,
            |i: &mut HidInterfaceInfo| i.usage_page = 2,
            |i: &mut HidInterfaceInfo| i.physical_parent_id = None,
            |i: &mut HidInterfaceInfo| {
                i.physical_parent_id = Some("pnp:usb\\vid_054c&pid_0df2\\1".into())
            },
            |i: &mut HidInterfaceInfo| i.feature_reports.clear(),
            |i: &mut HidInterfaceInfo| i.feature_reports[0].report_id = 6,
            |i: &mut HidInterfaceInfo| i.feature_reports[0].proven_bytes = 40,
            |i: &mut HidInterfaceInfo| i.feature_report_len = 40,
            |i: &mut HidInterfaceInfo| i.feature_report_len = 4097,
            |i: &mut HidInterfaceInfo| i.input_reports[0].report_id = 1,
            |i: &mut HidInterfaceInfo| i.input_reports[0].proven_bytes = 77,
        ] {
            let mut invalid = info.clone();
            change(&mut invalid);
            assert_eq!(dualsense_calibration_len(&invalid), None);
        }
    }

    #[test]
    fn mock_guard_enforces_length_policy_and_budget() {
        let validator: WriteValidator = Box::new(|frame| {
            if frame[0] == 0x13 && frame[1] == 0x4A {
                Ok(())
            } else {
                Err("only 0x13 0x4A allowed".into())
            }
        });
        let mut mock = MockHidTransport::new(
            20,
            1,
            validator,
            [Some(vec![0x13, 0x4A, 0x01, 0x00, 0x02, 77, 0])],
        );

        // Wrong length rejected
        assert!(matches!(
            mock.write_output(&[0x13, 0x4A]),
            Err(HidCoreError::ReportLengthMismatch { .. })
        ));

        // Disallowed command rejected without consuming write budget
        let mut bad = vec![0u8; 20];
        bad[0] = 0x13;
        bad[1] = 0xFF;
        assert!(matches!(
            mock.write_output(&bad),
            Err(HidCoreError::PolicyRejected(_))
        ));

        // Allowed frame succeeds once
        let mut ok = vec![0u8; 20];
        ok[0] = 0x13;
        ok[1] = 0x4A;
        assert_eq!(mock.write_output(&ok).unwrap(), 20);

        // Second write hits hard budget
        assert!(matches!(
            mock.write_output(&ok),
            Err(HidCoreError::WriteBudgetExhausted { limit: 1 })
        ));

        let mut buf = [0u8; 20];
        let n = mock
            .read_input(&mut buf, Duration::from_millis(50))
            .unwrap();
        assert_eq!(n, 7);
        assert_eq!(buf[5], 77);
        // Empty queue returns clean 0 timeout
        assert_eq!(
            mock.read_input(&mut buf, Duration::from_millis(50))
                .unwrap(),
            0
        );
    }
}
