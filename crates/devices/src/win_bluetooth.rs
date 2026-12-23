//! Native Windows Bluetooth PnP battery provider (`DEVPKEY_Device_BatteryLevel`).

use crate::BatteryProvider;
use core_model::{BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use hid_core::bluetooth::{BluetoothPnpDevice, discover_bluetooth_pnp};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_valid_container_id(id: &str) -> bool {
    !id.is_empty()
        && id != "00000000-0000-0000-0000-000000000000"
        && id != "00000000-0000-0000-ffff-ffffffffffff"
}

fn is_root_bt_node(instance_id: &str) -> bool {
    instance_id.to_ascii_uppercase().starts_with("BTHENUM\\DEV_")
}

fn infer_device_kind(name: &str, instance_id: &str) -> DeviceKind {
    let low = name.to_ascii_lowercase();
    let id_low = instance_id.to_ascii_lowercase();
    if low.contains("mouse") || name.contains("鼠标") {
        DeviceKind::Mouse
    } else if low.contains("keyboard") || name.contains("键盘") {
        DeviceKind::Keyboard
    } else if low.contains("controller") || low.contains("gamepad") || name.contains("手柄") {
        DeviceKind::Gamepad
    } else if low.contains("headset")
        || low.contains("headphone")
        || low.contains("hands-free")
        || low.contains("buds")
        || low.contains("pods")
        || name.contains("耳机")
        || id_low.contains("{0000111e-")
    {
        DeviceKind::Headset
    } else {
        DeviceKind::Other
    }
}

fn parse_vid_value(upper: &str, pos: usize) -> Option<u16> {
    let tail = upper.get(pos..)?;
    let hex_len = tail.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
    let hex = if hex_len >= 8 && (tail.starts_with("0001") || tail.starts_with("0002")) {
        tail.get(4..8)?
    } else if hex_len == 6 && (tail.starts_with("01") || tail.starts_with("02")) {
        tail.get(2..6)?
    } else {
        tail.get(..4)?
    };
    u16::from_str_radix(hex, 16).ok()
}

fn parse_vid_pid(hwids: &[String], instance_id: &str) -> (Option<u16>, Option<u16>) {
    let mut hay = vec![instance_id];
    hay.extend(hwids.iter().map(String::as_str));
    for s in hay {
        let upper = s.to_ascii_uppercase();
        let vid = upper
            .find("VID_")
            .or_else(|| upper.find("VID&"))
            .and_then(|i| parse_vid_value(&upper, i + 4));
        let pid = upper
            .find("PID_")
            .or_else(|| upper.find("PID&"))
            .and_then(|i| {
                let slice = upper.get(i + 4..)?;
                u16::from_str_radix(slice.get(..4)?, 16).ok()
            });
        if vid.is_some() || pid.is_some() {
            return (vid, pid);
        }
    }
    (None, None)
}

fn build_readings(nodes: Vec<BluetoothPnpDevice>, now: u64) -> Vec<BatteryReading> {
    // Classic Bluetooth headsets often expose battery on the Hands-Free AG child node while
    // Windows marks only the sibling `BTHENUM\Dev_...` root node as connected.
    let mut connected_containers: HashSet<String> = HashSet::new();
    let mut root_names: HashMap<String, String> = HashMap::new();
    for node in &nodes {
        let Some(cid) = node.container_id.as_deref().filter(|id| is_valid_container_id(id)) else {
            continue;
        };
        if node.connected == Some(true) {
            connected_containers.insert(cid.to_string());
        }
        if is_root_bt_node(&node.instance_id) && !node.name.trim().is_empty() {
            root_names
                .entry(cid.to_string())
                .or_insert_with(|| node.name.trim().to_string());
        }
    }

    nodes
        .into_iter()
        .filter_map(|node| {
            let percent = node.battery_percent?;
            let (vendor_id, product_id) = parse_vid_pid(&node.hardware_ids, &node.instance_id);
            let valid_cid = node
                .container_id
                .as_deref()
                .filter(|id| is_valid_container_id(id));
            let id_key = valid_cid.unwrap_or(node.instance_id.as_str());
            let container_is_connected =
                valid_cid.is_some_and(|cid| connected_containers.contains(cid));
            // Hide disconnected Bluetooth devices instead of keeping stale PnP battery levels.
            if !container_is_connected && node.connected == Some(false) {
                return None;
            }
            let display_name = valid_cid
                .and_then(|cid| root_names.get(cid))
                .cloned()
                .unwrap_or_else(|| node.name.clone());
            let kind = infer_device_kind(&node.name, &node.instance_id);
            Some(BatteryReading {
                device_id: format!("bt-{id_key}"),
                display_name,
                kind,
                connection: ConnectionKind::Bluetooth,
                percent: Some(percent),
                charge_state: ChargeState::Unknown,
                voltage_mv: None,
                asleep: false,
                vendor_id,
                product_id,
                provider: "win_bluetooth_pnp".into(),
                confirmed_at_unix: now,
            })
        })
        .collect()
}

pub struct WinBluetoothProvider;

impl Default for WinBluetoothProvider {
    fn default() -> Self {
        Self
    }
}

impl WinBluetoothProvider {
    pub fn new() -> Self {
        Self
    }
}

impl BatteryProvider for WinBluetoothProvider {
    fn id(&self) -> &'static str {
        "win_bluetooth_pnp"
    }

    fn poll(&mut self) -> Vec<BatteryReading> {
        let Ok(nodes) = discover_bluetooth_pnp() else {
            return Vec::new();
        };
        build_readings(nodes, unix_now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_connected_state_prevents_false_sleep_on_hands_free_child() {
        let cid = "f5370fc7-c215-5ffb-9db4-79b61b9521e6";
        let nodes = vec![
            BluetoothPnpDevice {
                instance_id: "BTHENUM\\Dev_1C5216879F90\\b&ad0de7e&0&BluetoothDevice_1C5216879F90".into(),
                name: "QCY-T11".into(),
                connected: Some(true),
                battery_percent: None,
                container_id: Some(cid.into()),
                hardware_ids: vec!["BTHENUM\\Dev_1C5216879F90".into()],
            },
            BluetoothPnpDevice {
                instance_id: "BTHENUM\\{0000111e-0000-1000-8000-00805f9b34fb}_VID&0001005d_PID&223b\\b&ad0de7e&0&1C5216879F90_C00000000".into(),
                name: "QCY-T11 Hands-Free AG".into(),
                connected: Some(false),
                battery_percent: Some(100),
                container_id: Some(cid.into()),
                hardware_ids: vec!["BTHENUM\\{0000111e-0000-1000-8000-00805f9b34fb}_VID&0001005d_PID&223b".into()],
            },
        ];

        let readings = build_readings(nodes, 123);
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].device_id, format!("bt-{cid}"));
        assert_eq!(readings[0].display_name, "QCY-T11");
        assert_eq!(readings[0].kind, DeviceKind::Headset);
        assert_eq!(readings[0].percent, Some(100));
        assert!(!readings[0].asleep);
        assert_eq!(readings[0].vendor_id, Some(0x005D));
        assert_eq!(readings[0].product_id, Some(0x223B));
    }

    #[test]
    fn disconnected_container_is_hidden_and_vid_parsing_handles_prefixes() {
        let nodes = vec![BluetoothPnpDevice {
            instance_id: "BTHENUM\\{0000111e-0000-1000-8000-00805f9b34fb}_VID&000105d6_PID&000a\\1".into(),
            name: "Hd Soaiy Hands-Free AG".into(),
            connected: Some(false),
            battery_percent: Some(40),
            container_id: Some("8a374cb6-029d-55c1-bc31-814b0e160150".into()),
            hardware_ids: vec!["BTHENUM\\{0000111e-0000-1000-8000-00805f9b34fb}_VID&000105d6_PID&000a".into()],
        }];
        let readings = build_readings(nodes, 123);
        assert!(readings.is_empty());

        // Unknown connection state is kept instead of hiding devices missing IsConnected.
        let unknown_conn = vec![BluetoothPnpDevice {
            instance_id: "BTHLE\\Dev_VID&000105d6_PID&000a\\1".into(),
            name: "Mystery Headset".into(),
            connected: None,
            battery_percent: Some(55),
            container_id: None,
            hardware_ids: vec![],
        }];
        let kept = build_readings(unknown_conn, 123);
        assert_eq!(kept.len(), 1);
        assert!(!kept[0].asleep);
        assert_eq!(kept[0].vendor_id, Some(0x05D6));
        assert_eq!(kept[0].product_id, Some(0x000A));

        assert_eq!(
            parse_vid_pid(&["BTHLE\\Dev_VID&02046d_PID&b023".into()], ""),
            (Some(0x046D), Some(0xB023))
        );
        assert_eq!(
            parse_vid_pid(&["HID\\VID&0002054c_PID&0ce6".into()], ""),
            (Some(0x054C), Some(0x0CE6))
        );
        assert_eq!(
            parse_vid_pid(&["USB\\VID_046D&PID_C547".into()], ""),
            (Some(0x046D), Some(0xC547))
        );
    }
}
