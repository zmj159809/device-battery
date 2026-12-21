use crate::HidCoreError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_IDW, CM_Get_Device_Interface_ListW,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Parent, CONFIGRET, CR_SUCCESS, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList, SetupDiGetDeviceInterfaceDetailW,
    SetupDiOpenDeviceInterfaceW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_REPORT_TYPE, HIDP_STATUS_SUCCESS,
    HIDP_VALUE_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid,
    HidD_GetManufacturerString, HidD_GetPreparsedData, HidD_GetProductString, HidP_GetButtonCaps,
    HidP_GetCaps, HidP_GetValueCaps, HidP_Feature, HidP_Input, HidP_Output, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_core::PCWSTR;

/// Report-ID metadata proven solely from Windows `HidP` preparsed caps (zero HID I/O).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportIdCap {
    pub report_id: u8,
    /// Minimum proven byte length including the leading report ID byte (1 + ceil(total_bits / 8)).
    pub proven_bytes: u16,
    pub value_caps: u16,
    pub button_caps: u16,
}

/// Complete passive metadata for a single Windows HID top-level collection interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidInterfaceInfo {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub version_number: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub interface_number: Option<u8>,
    pub physical_parent_id: Option<String>,
    pub dev_instance_id: Option<String>,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_len: u16,
    pub output_report_len: u16,
    pub feature_report_len: u16,
    pub input_reports: Vec<ReportIdCap>,
    pub output_reports: Vec<ReportIdCap>,
    pub feature_reports: Vec<ReportIdCap>,
    pub has_battery_usage: bool,
}

/// Result of a zero-access HID topology scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HidScanResult {
    pub total_paths: usize,
    pub interfaces: Vec<HidInterfaceInfo>,
    pub skipped_paths: usize,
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

struct OwnedDevInfo(HDEVINFO);
impl Drop for OwnedDevInfo {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_buf_to_string(buf: &[u16]) -> Option<String> {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if end == 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// Parse `MI_xx` interface number from a Windows HID device path or PnP instance ID.
pub fn parse_mi_number(s: &str) -> Option<u8> {
    let upper = s.to_ascii_uppercase();
    let idx = upper.find("&MI_")?;
    let hex = upper.get(idx + 4..idx + 6)?;
    u8::from_str_radix(hex, 16).ok()
}

/// Enumerate all present Windows HID interface paths without opening any device handle.
pub fn enumerate_hid_paths() -> Result<Vec<String>, HidCoreError> {
    let guid = unsafe { HidD_GetHidGuid() };
    let mut len: u32 = 0;
    let cr = unsafe {
        CM_Get_Device_Interface_List_SizeW(
            &mut len,
            &guid,
            PCWSTR::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if cr != CR_SUCCESS {
        return Err(HidCoreError::ConfigRet {
            func: "CM_Get_Device_Interface_List_SizeW",
            code: cr.0,
        });
    }
    if len <= 1 {
        return Ok(Vec::new());
    }

    let mut buf = vec![0u16; len as usize];
    let cr = unsafe {
        CM_Get_Device_Interface_ListW(
            &guid,
            PCWSTR::null(),
            &mut buf,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if cr != CR_SUCCESS {
        return Err(HidCoreError::ConfigRet {
            func: "CM_Get_Device_Interface_ListW",
            code: cr.0,
        });
    }

    let mut paths = Vec::new();
    let mut start = 0;
    while start < buf.len() {
        let rel_end = buf[start..].iter().position(|&c| c == 0).unwrap_or(buf.len() - start);
        if rel_end == 0 {
            break;
        }
        let s = String::from_utf16_lossy(&buf[start..start + rel_end]);
        paths.push(s);
        start += rel_end + 1;
    }
    Ok(paths)
}

/// Resolve the PnP device instance ID and composite USB/BT physical parent for a HID path.
fn resolve_physical_parent(path: &str) -> (Option<String>, Option<String>) {
    let hdev = match unsafe { SetupDiCreateDeviceInfoList(None, None) } {
        Ok(h) => OwnedDevInfo(h),
        Err(_) => return (None, None),
    };

    let wide_path = to_wide_null(path);
    let mut if_data = SP_DEVICE_INTERFACE_DATA {
        cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
        ..Default::default()
    };
    if unsafe { SetupDiOpenDeviceInterfaceW(hdev.0, PCWSTR(wide_path.as_ptr()), 0, Some(&mut if_data)) }.is_err() {
        return (None, None);
    }

    let mut required_size: u32 = 0;
    let mut dev_info = SP_DEVINFO_DATA {
        cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    let _ = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            hdev.0,
            &if_data,
            None,
            0,
            Some(&mut required_size),
            Some(&mut dev_info),
        )
    };
    if required_size == 0 {
        return (None, None);
    }

    let mut detail_buf = vec![0u8; required_size as usize];
    let detail_ptr = detail_buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
    unsafe {
        (*detail_ptr).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
    }
    if unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            hdev.0,
            &if_data,
            Some(detail_ptr),
            required_size,
            None,
            Some(&mut dev_info),
        )
    }
    .is_err()
    {
        return (None, None);
    }

    let leaf_id = get_devnode_id(dev_info.DevInst);
    let mut current = dev_info.DevInst;
    let mut best_parent: Option<String> = None;

    for _ in 0..12 {
        let mut parent: u32 = 0;
        let cr: CONFIGRET = unsafe { CM_Get_Parent(&mut parent, current, 0) };
        if cr != CR_SUCCESS || parent == 0 {
            break;
        }
        current = parent;
        if let Some(id) = get_devnode_id(current) {
            let upper = id.to_ascii_uppercase();
            if upper.starts_with("USB\\VID_") && !upper.contains("&MI_") {
                best_parent = Some(format!("pnp:{}", id.to_ascii_lowercase()));
                break;
            }
            if best_parent.is_none()
                && (upper.starts_with("USB\\VID_")
                    || upper.starts_with("BTHLEDEVICE\\")
                    || upper.starts_with("BTHENUM\\"))
            {
                best_parent = Some(format!("pnp:{}", id.to_ascii_lowercase()));
            }
        }
    }

    (leaf_id, best_parent)
}

fn get_devnode_id(dev_inst: u32) -> Option<String> {
    let mut buf = vec![0u16; 512];
    let cr = unsafe { CM_Get_Device_IDW(dev_inst, &mut buf, 0) };
    if cr != CR_SUCCESS {
        return None;
    }
    wide_buf_to_string(&buf)
}

fn collect_report_caps(
    preparsed: PHIDP_PREPARSED_DATA,
    report_type: HIDP_REPORT_TYPE,
    value_count: u16,
    button_count: u16,
) -> (Vec<ReportIdCap>, bool) {
    let mut by_id: BTreeMap<u8, (u32, u16, u16)> = BTreeMap::new();
    let mut has_battery_usage = false;

    if value_count > 0 {
        let mut vals = vec![HIDP_VALUE_CAPS::default(); value_count as usize];
        let mut len = value_count;
        let st = unsafe { HidP_GetValueCaps(report_type, vals.as_mut_ptr(), &mut len, preparsed) };
        if st == HIDP_STATUS_SUCCESS {
            for v in &vals[..len as usize] {
                if v.UsagePage == 0x06 || v.UsagePage == 0x85 {
                    has_battery_usage = true;
                }
                let entry = by_id.entry(v.ReportID).or_insert((0, 0, 0));
                let item_bits = u32::from(v.BitSize).saturating_mul(u32::from(v.ReportCount.max(1)));
                entry.0 = entry.0.saturating_add(item_bits);
                entry.1 = entry.1.saturating_add(1);
            }
        }
    }

    if button_count > 0 {
        let mut btns = vec![HIDP_BUTTON_CAPS::default(); button_count as usize];
        let mut len = button_count;
        let st = unsafe { HidP_GetButtonCaps(report_type, btns.as_mut_ptr(), &mut len, preparsed) };
        if st == HIDP_STATUS_SUCCESS {
            for b in &btns[..len as usize] {
                if b.UsagePage == 0x06 || b.UsagePage == 0x85 {
                    has_battery_usage = true;
                }
                let entry = by_id.entry(b.ReportID).or_insert((0, 0, 0));
                let count = if b.IsRange {
                    let r = unsafe { b.Anonymous.Range };
                    u32::from(r.UsageMax.saturating_sub(r.UsageMin)).saturating_add(1)
                } else {
                    u32::from(b.ReportCount.max(1))
                };
                entry.0 = entry.0.saturating_add(count);
                entry.2 = entry.2.saturating_add(1);
            }
        }
    }

    let caps = by_id
        .into_iter()
        .map(|(report_id, (bits, value_caps, button_caps))| {
            let proven_bytes = 1u16.saturating_add(bits.div_ceil(8).min(u32::from(u16::MAX)) as u16);
            ReportIdCap {
                report_id,
                proven_bytes,
                value_caps,
                button_caps,
            }
        })
        .collect();

    (caps, has_battery_usage)
}

/// Inspect a single HID interface path using zero-access `CreateFileW(desiredAccess = 0)`.
/// Never reads or writes HID reports and never takes input ownership.
pub fn inspect_hid_path(path: &str) -> Result<HidInterfaceInfo, HidCoreError> {
    let wide = to_wide_null(path);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0, // Zero-access metadata query only
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )?
    };
    let handle = OwnedHandle(handle);

    let mut attrs = HIDD_ATTRIBUTES {
        Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    if !unsafe { HidD_GetAttributes(handle.0, &mut attrs) } {
        return Err(HidCoreError::Win32(windows_core::Error::from_thread()));
    }

    let mut str_buf = [0u16; 128];
    let manufacturer = if unsafe {
        HidD_GetManufacturerString(
            handle.0,
            str_buf.as_mut_ptr() as *mut core::ffi::c_void,
            (str_buf.len() * 2) as u32,
        )
    } {
        wide_buf_to_string(&str_buf)
    } else {
        None
    };

    str_buf.fill(0);
    let product = if unsafe {
        HidD_GetProductString(
            handle.0,
            str_buf.as_mut_ptr() as *mut core::ffi::c_void,
            (str_buf.len() * 2) as u32,
        )
    } {
        wide_buf_to_string(&str_buf)
    } else {
        None
    };

    let mut raw_preparsed = PHIDP_PREPARSED_DATA::default();
    if !unsafe { HidD_GetPreparsedData(handle.0, &mut raw_preparsed) } {
        return Err(HidCoreError::NoPreparsedData);
    }
    let preparsed = OwnedPreparsed(raw_preparsed);

    let mut caps = HIDP_CAPS::default();
    let st = unsafe { HidP_GetCaps(preparsed.0, &mut caps) };
    if st != HIDP_STATUS_SUCCESS {
        return Err(HidCoreError::HidpStatus {
            func: "HidP_GetCaps",
            status: st.0 as u32,
        });
    }

    let (input_reports, in_batt) = collect_report_caps(
        preparsed.0,
        HidP_Input,
        caps.NumberInputValueCaps,
        caps.NumberInputButtonCaps,
    );
    let (output_reports, out_batt) = collect_report_caps(
        preparsed.0,
        HidP_Output,
        caps.NumberOutputValueCaps,
        caps.NumberOutputButtonCaps,
    );
    let (feature_reports, feat_batt) = collect_report_caps(
        preparsed.0,
        HidP_Feature,
        caps.NumberFeatureValueCaps,
        caps.NumberFeatureButtonCaps,
    );

    let (dev_instance_id, physical_parent_id) = resolve_physical_parent(path);
    let interface_number = parse_mi_number(path)
        .or_else(|| dev_instance_id.as_deref().and_then(parse_mi_number));

    Ok(HidInterfaceInfo {
        path: path.to_string(),
        vendor_id: attrs.VendorID,
        product_id: attrs.ProductID,
        version_number: attrs.VersionNumber,
        manufacturer,
        product,
        interface_number,
        physical_parent_id,
        dev_instance_id,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_report_len: caps.InputReportByteLength,
        output_report_len: caps.OutputReportByteLength,
        feature_report_len: caps.FeatureReportByteLength,
        input_reports,
        output_reports,
        feature_reports,
        has_battery_usage: in_batt || out_batt || feat_batt || caps.UsagePage == 0x06 || caps.UsagePage == 0x85,
    })
}

/// Perform a complete zero-access scan of all present Windows HID collections.
pub fn discover_hid_topology() -> Result<HidScanResult, HidCoreError> {
    let paths = enumerate_hid_paths()?;
    let total_paths = paths.len();
    let mut interfaces = Vec::with_capacity(total_paths);
    let mut skipped_paths = 0usize;

    for path in paths {
        match inspect_hid_path(&path) {
            Ok(info) => interfaces.push(info),
            Err(_) => skipped_paths += 1,
        }
    }

    interfaces.sort_by(|a, b| {
        (
            a.vendor_id,
            a.product_id,
            a.physical_parent_id.as_deref().unwrap_or(""),
            a.interface_number.unwrap_or(255),
            a.usage_page,
            a.usage,
        )
            .cmp(&(
                b.vendor_id,
                b.product_id,
                b.physical_parent_id.as_deref().unwrap_or(""),
                b.interface_number.unwrap_or(255),
                b.usage_page,
                b.usage,
            ))
    });

    Ok(HidScanResult {
        total_paths,
        interfaces,
        skipped_paths,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_mi_number;

    #[test]
    fn parses_mi_interface_numbers() {
        assert_eq!(
            parse_mi_number(r"\\?\hid#vid_046d&pid_c547&mi_02&col01#9&1234"),
            Some(2)
        );
        assert_eq!(
            parse_mi_number(r"\\?\hid#vid_3554&pid_fa09&MI_01&Col06#8&5678"),
            Some(1)
        );
        assert_eq!(parse_mi_number(r"\\?\hid#vid_0db0&pid_0076#7&abcd"), None);
    }
}
