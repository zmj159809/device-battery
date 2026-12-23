use crate::HidCoreError;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW, CM_Get_Device_ID_ListW,
    CM_Get_Device_ID_List_SizeW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_BUFFER_SMALL,
    CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
    DEVPROP_TYPE_STRING_LIST, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows_core::{GUID, PCWSTR};

const KEY_DEVICE_DESC: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(0xa45c254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]),
    pid: 2,
};
const KEY_HARDWARE_IDS: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(0xa45c254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]),
    pid: 3,
};
const KEY_FRIENDLY_NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(0xa45c254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]),
    pid: 14,
};
const KEY_CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(0x8c7ed206, 0x3f8a, 0x4827, [0xb3, 0xab, 0xae, 0x9e, 0x1f, 0xae, 0xfc, 0x6c]),
    pid: 2,
};
const KEY_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(0x83da6326, 0x97a6, 0x4088, [0x94, 0x53, 0xa1, 0x92, 0x3f, 0x57, 0x3b, 0x29]),
    pid: 15,
};
/// Windows PnP Bluetooth Hands-Free / BLE Battery Service property (0..=100).
const KEY_BATTERY_LEVEL: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(0x104ea319, 0x6ee2, 0x4701, [0xbd, 0x47, 0x8d, 0xdb, 0xf4, 0x25, 0xbb, 0xe5]),
    pid: 2,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BluetoothPnpDevice {
    pub instance_id: String,
    pub name: String,
    pub connected: Option<bool>,
    pub battery_percent: Option<u8>,
    pub container_id: Option<String>,
    pub hardware_ids: Vec<String>,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn read_raw_devnode_prop(dev_inst: u32, key: &DEVPROPKEY) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut prop_type = DEVPROPTYPE(0);
    let mut size: u32 = 0;
    let cr = unsafe { CM_Get_DevNode_PropertyW(dev_inst, key, &mut prop_type, None, &mut size, 0) };
    if cr != CR_BUFFER_SMALL && cr != CR_SUCCESS {
        return None;
    }
    if size == 0 || size > 65536 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(dev_inst, key, &mut prop_type, Some(buf.as_mut_ptr()), &mut size, 0)
    };
    if cr != CR_SUCCESS {
        return None;
    }
    buf.truncate(size as usize);
    Some((prop_type, buf))
}

fn read_string_prop(dev_inst: u32, key: &DEVPROPKEY) -> Option<String> {
    let (pt, bytes) = read_raw_devnode_prop(dev_inst, key)?;
    if pt != DEVPROP_TYPE_STRING {
        return None;
    }
    let u16s: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
    let s = String::from_utf16_lossy(&u16s[..end]).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn read_string_list_prop(dev_inst: u32, key: &DEVPROPKEY) -> Vec<String> {
    let Some((pt, bytes)) = read_raw_devnode_prop(dev_inst, key) else {
        return Vec::new();
    };
    if pt != DEVPROP_TYPE_STRING_LIST {
        return Vec::new();
    }
    let u16s: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut out = Vec::new();
    let mut start = 0;
    while start < u16s.len() {
        let len = u16s[start..].iter().position(|&c| c == 0).unwrap_or(u16s.len() - start);
        if len == 0 {
            break;
        }
        let s = String::from_utf16_lossy(&u16s[start..start + len]).trim().to_string();
        if !s.is_empty() {
            out.push(s);
        }
        start += len + 1;
    }
    out
}

fn read_bool_prop(dev_inst: u32, key: &DEVPROPKEY) -> Option<bool> {
    let (pt, bytes) = read_raw_devnode_prop(dev_inst, key)?;
    if pt != DEVPROP_TYPE_BOOLEAN || bytes.is_empty() {
        return None;
    }
    Some(bytes[0] != 0)
}

fn read_byte_prop(dev_inst: u32, key: &DEVPROPKEY) -> Option<u8> {
    let (pt, bytes) = read_raw_devnode_prop(dev_inst, key)?;
    if pt != DEVPROP_TYPE_BYTE || bytes.is_empty() {
        return None;
    }
    Some(bytes[0])
}

fn read_guid_prop(dev_inst: u32, key: &DEVPROPKEY) -> Option<String> {
    let (pt, bytes) = read_raw_devnode_prop(dev_inst, key)?;
    if pt != DEVPROP_TYPE_GUID || bytes.len() < 16 {
        return None;
    }
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    Some(format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        d1, d2, d3, bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    ))
}

fn locate_devnode(id: &str) -> Option<u32> {
    let wide_id = to_wide_null(id);
    let mut dev_inst = 0;
    let cr = unsafe {
        CM_Locate_DevNodeW(&mut dev_inst, PCWSTR(wide_id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
    };
    (cr == CR_SUCCESS && dev_inst != 0).then_some(dev_inst)
}

pub fn device_container_id(instance_id: &str) -> Option<String> {
    read_guid_prop(locate_devnode(instance_id)?, &KEY_CONTAINER_ID)
        .filter(|id| id != "00000000-0000-0000-0000-000000000000" && id != "00000000-0000-0000-ffff-ffffffffffff")
}

/// Enumerate present Bluetooth PnP devnodes (`BTHENUM`, `BTHLE`, `BTHLEDEVICE`) and read their
/// native Windows battery property (`DEVPKEY_Device_BatteryLevel`) without PowerShell.
pub fn discover_bluetooth_pnp() -> Result<Vec<BluetoothPnpDevice>, HidCoreError> {
    let mut len: u32 = 0;
    let cr = unsafe {
        CM_Get_Device_ID_List_SizeW(&mut len, PCWSTR::null(), CM_GETIDLIST_FILTER_PRESENT)
    };
    if cr != CR_SUCCESS {
        return Err(HidCoreError::ConfigRet {
            func: "CM_Get_Device_ID_List_SizeW",
            code: cr.0,
        });
    }
    if len <= 1 {
        return Ok(Vec::new());
    }

    let mut buf = vec![0u16; len as usize];
    let cr = unsafe {
        CM_Get_Device_ID_ListW(PCWSTR::null(), &mut buf, CM_GETIDLIST_FILTER_PRESENT)
    };
    if cr != CR_SUCCESS {
        return Err(HidCoreError::ConfigRet {
            func: "CM_Get_Device_ID_ListW",
            code: cr.0,
        });
    }

    let mut devices = Vec::new();
    let mut start = 0;
    while start < buf.len() {
        let rel_end = buf[start..].iter().position(|&c| c == 0).unwrap_or(buf.len() - start);
        if rel_end == 0 {
            break;
        }
        let id = String::from_utf16_lossy(&buf[start..start + rel_end]);
        start += rel_end + 1;

        let upper = id.to_ascii_uppercase();
        if !(upper.starts_with("BTHENUM\\")
            || upper.starts_with("BTHLE\\")
            || upper.starts_with("BTHLEDEVICE\\"))
        {
            continue;
        }

        let Some(dev_inst) = locate_devnode(&id) else {
            continue;
        };

        let friendly = read_string_prop(dev_inst, &KEY_FRIENDLY_NAME);
        let desc = read_string_prop(dev_inst, &KEY_DEVICE_DESC);
        let name = friendly.or(desc).unwrap_or_else(|| id.clone());
        let connected = read_bool_prop(dev_inst, &KEY_IS_CONNECTED);
        let battery_percent = read_byte_prop(dev_inst, &KEY_BATTERY_LEVEL).filter(|&v| v <= 100);
        let container_id = read_guid_prop(dev_inst, &KEY_CONTAINER_ID);
        let hardware_ids = read_string_list_prop(dev_inst, &KEY_HARDWARE_IDS);

        // Keep Bluetooth nodes that report battery, are connected, or carry VID/PID metadata.
        let has_vid_pid = hardware_ids
            .iter()
            .any(|h| h.to_ascii_uppercase().contains("VID"))
            || upper.contains("VID&")
            || upper.contains("VID_");
        if battery_percent.is_some() || connected == Some(true) || has_vid_pid {
            devices.push(BluetoothPnpDevice {
                instance_id: id,
                name,
                connected,
                battery_percent,
                container_id,
                hardware_ids,
            });
        }
    }

    devices.sort_by(|a, b| a.name.cmp(&b.name).then(a.instance_id.cmp(&b.instance_id)));
    Ok(devices)
}
