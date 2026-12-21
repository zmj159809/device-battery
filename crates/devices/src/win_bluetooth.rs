//! Native Windows Bluetooth PnP battery provider (`DEVPKEY_Device_BatteryLevel`).

use crate::BatteryProvider;
use core_model::{BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use hid_core::bluetooth::discover_bluetooth_pnp;
use std::time::{SystemTime, UNIX_EPOCH};

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn infer_device_kind(name: &str) -> DeviceKind {
    let low = name.to_ascii_lowercase();
    if low.contains("mouse") || name.contains("鼠标") {
        DeviceKind::Mouse
    } else if low.contains("keyboard") || name.contains("键盘") {
        DeviceKind::Keyboard
    } else if low.contains("headset")
        || low.contains("headphone")
        || low.contains("buds")
        || low.contains("pods")
        || name.contains("耳机")
    {
        DeviceKind::Headset
    } else if low.contains("controller") || low.contains("gamepad") || name.contains("手柄") {
        DeviceKind::Gamepad
    } else {
        DeviceKind::Other
    }
}

fn parse_vid_pid(hwids: &[String], instance_id: &str) -> (Option<u16>, Option<u16>) {
    let mut hay = vec![instance_id];
    hay.extend(hwids.iter().map(String::as_str));
    for s in hay {
        let upper = s.to_ascii_uppercase();
        let vid = upper
            .find("VID_")
            .or_else(|| upper.find("VID&"))
            .and_then(|i| {
                let slice = upper.get(i + 4..)?;
                let hex = slice.trim_start_matches("0002").get(..4)?;
                u16::from_str_radix(hex, 16).ok()
            });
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
        let now = unix_now();
        nodes
            .into_iter()
            .filter_map(|node| {
                let percent = node.battery_percent?;
                let (vendor_id, product_id) = parse_vid_pid(&node.hardware_ids, &node.instance_id);
                let id_key = node
                    .container_id
                    .as_deref()
                    .unwrap_or(node.instance_id.as_str());
                Some(BatteryReading {
                    device_id: format!("bt-{id_key}"),
                    display_name: node.name.clone(),
                    kind: infer_device_kind(&node.name),
                    connection: ConnectionKind::Bluetooth,
                    percent: Some(percent),
                    charge_state: ChargeState::Unknown,
                    voltage_mv: None,
                    asleep: node.connected == Some(false),
                    vendor_id,
                    product_id,
                    provider: "win_bluetooth_pnp".into(),
                    confirmed_at_unix: now,
                })
            })
            .collect()
    }
}
