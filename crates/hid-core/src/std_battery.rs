//! Read-only standard HID battery reader (Usage Pages `0x06` Generic Device Controls
//! and `0x85` Battery System). Opens `GENERIC_READ` only and sends zero output reports.

use crate::topology::{HidInterfaceInfo, discover_hid_topology};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidD_FreePreparsedData, HidD_GetFeature,
    HidD_GetPreparsedData, HidP_Feature, HidP_GetCaps, HidP_GetUsageValue, HidP_GetValueCaps,
    HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_core::PCWSTR;

const USAGE_PAGE_GENERIC_DEVICE: u16 = 0x06;
const USAGE_BATTERY_STRENGTH: u16 = 0x20;
const USAGE_PAGE_BATTERY_SYSTEM: u16 = 0x85;
const USAGE_REL_STATE_OF_CHARGE: u16 = 0x65;
const USAGE_ABS_STATE_OF_CHARGE: u16 = 0x66;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdHidBatteryReading {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub name: String,
    pub percent: u8,
    pub physical_parent_id: Option<String>,
}

struct OwnedHandle(HANDLE);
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

fn is_battery_value_cap(cap: &HIDP_VALUE_CAPS) -> Option<u16> {
    if cap.IsRange {
        return None;
    }
    let usage = unsafe { cap.Anonymous.NotRange.Usage };
    let matched = (cap.UsagePage == USAGE_PAGE_GENERIC_DEVICE && usage == USAGE_BATTERY_STRENGTH)
        || (cap.UsagePage == USAGE_PAGE_BATTERY_SYSTEM
            && matches!(usage, USAGE_REL_STATE_OF_CHARGE | USAGE_ABS_STATE_OF_CHARGE));
    matched.then_some(usage)
}

/// Convert a raw HID usage value into a clamped 0..=100 percentage using logical bounds.
pub fn scale_battery_value(raw: u32, logical_min: i32, logical_max: i32) -> Option<u8> {
    let val = raw as i64;
    let lo = i64::from(logical_min);
    let hi = i64::from(logical_max);
    if hi > lo && hi <= 1000 && val >= lo && val <= hi {
        let pct = ((val - lo) * 100 + (hi - lo) / 2) / (hi - lo);
        return u8::try_from(pct.clamp(0, 100)).ok();
    }
    if (0..=100).contains(&val) {
        return Some(val as u8);
    }
    None
}

/// Read standard HID battery percentage from a single interface via `HidD_GetFeature` only.
pub fn read_standard_hid_battery(info: &HidInterfaceInfo) -> Option<StdHidBatteryReading> {
    if !info.has_battery_usage || info.path.is_empty() {
        return None;
    }
    // Never touch known vendor-private AULA Feature 0x06 or Logitech HID++ collections here.
    if (info.vendor_id == 0x3554 && info.product_id == 0xFA09 && info.usage_page >= 0xFF00)
        || (info.vendor_id == 0x046D && info.usage_page >= 0xFF00)
    {
        return None;
    }

    let wide = to_wide_null(&info.path);
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?
    };
    let handle = OwnedHandle(raw);

    let mut raw_preparsed = PHIDP_PREPARSED_DATA::default();
    if !unsafe { HidD_GetPreparsedData(handle.0, &mut raw_preparsed) } {
        return None;
    }
    let preparsed = OwnedPreparsed(raw_preparsed);

    let mut caps = HIDP_CAPS::default();
    if unsafe { HidP_GetCaps(preparsed.0, &mut caps) } != HIDP_STATUS_SUCCESS {
        return None;
    }

    // Prefer Feature reports (instantaneous, non-blocking, zero side effects).
    if caps.NumberFeatureValueCaps > 0 && caps.FeatureReportByteLength > 0 {
        let mut vals = vec![HIDP_VALUE_CAPS::default(); caps.NumberFeatureValueCaps as usize];
        let mut len = caps.NumberFeatureValueCaps;
        if unsafe { HidP_GetValueCaps(HidP_Feature, vals.as_mut_ptr(), &mut len, preparsed.0) }
            == HIDP_STATUS_SUCCESS
        {
            for cap in &vals[..len as usize] {
                let Some(usage) = is_battery_value_cap(cap) else {
                    continue;
                };
                let mut report = vec![0u8; caps.FeatureReportByteLength as usize];
                report[0] = cap.ReportID;
                if unsafe {
                    HidD_GetFeature(
                        handle.0,
                        report.as_mut_ptr() as *mut core::ffi::c_void,
                        report.len() as u32,
                    )
                } {
                    let mut raw_val: u32 = 0;
                    if unsafe {
                        HidP_GetUsageValue(
                            HidP_Feature,
                            cap.UsagePage,
                            Some(cap.LinkCollection),
                            usage,
                            &mut raw_val,
                            preparsed.0,
                            &report,
                        )
                    } == HIDP_STATUS_SUCCESS
                        && let Some(pct) =
                            scale_battery_value(raw_val, cap.LogicalMin, cap.LogicalMax)
                    {
                        let name = info.product.clone().unwrap_or_else(|| {
                            format!("HID 外设 ({:04X}:{:04X})", info.vendor_id, info.product_id)
                        });
                        return Some(StdHidBatteryReading {
                            path: info.path.clone(),
                            vendor_id: info.vendor_id,
                            product_id: info.product_id,
                            name,
                            percent: pct,
                            physical_parent_id: info.physical_parent_id.clone(),
                        });
                    }
                }
            }
        }
    }

    // Note: Input-only battery collections are intentionally skipped here to avoid blocking
    // `GENERIC_READ` polls on devices that only push reports on change; keep `HidP_Input`
    // usage check only if we need passive streaming later.
    let _ = HidP_Input;
    None
}

/// Enumerate and read all standard HID battery Feature reports present on the host.
pub fn discover_standard_hid_batteries() -> Vec<StdHidBatteryReading> {
    let Ok(scan) = discover_hid_topology() else {
        return Vec::new();
    };
    scan.interfaces
        .iter()
        .filter_map(read_standard_hid_battery)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::scale_battery_value;

    #[test]
    fn scales_logical_bounds_safely() {
        assert_eq!(scale_battery_value(84, 0, 100), Some(84));
        assert_eq!(scale_battery_value(3, 0, 4), Some(75));
        assert_eq!(scale_battery_value(255, 0, 100), None);
        assert_eq!(scale_battery_value(50, 0, 0), Some(50));
    }
}
