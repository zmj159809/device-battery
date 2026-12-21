//! Standard HID Battery provider (Usage Pages `0x06` / `0x85`, Feature read-only).

use crate::BatteryProvider;
use core_model::{BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use hid_core::std_battery::discover_standard_hid_batteries;
use std::time::{SystemTime, UNIX_EPOCH};

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn infer_kind(name: &str) -> DeviceKind {
    let low = name.to_ascii_lowercase();
    if low.contains("mouse") || name.contains("鼠标") {
        DeviceKind::Mouse
    } else if low.contains("keyboard") || name.contains("键盘") {
        DeviceKind::Keyboard
    } else if low.contains("headset") || low.contains("headphone") || name.contains("耳机") {
        DeviceKind::Headset
    } else if low.contains("controller") || low.contains("gamepad") || name.contains("手柄") {
        DeviceKind::Gamepad
    } else {
        DeviceKind::Other
    }
}

pub struct StdHidBatteryProvider;

impl Default for StdHidBatteryProvider {
    fn default() -> Self {
        Self
    }
}

impl StdHidBatteryProvider {
    pub fn new() -> Self {
        Self
    }
}

impl BatteryProvider for StdHidBatteryProvider {
    fn id(&self) -> &'static str {
        "std_hid_battery"
    }

    fn poll(&mut self) -> Vec<BatteryReading> {
        let now = unix_now();
        discover_standard_hid_batteries()
            .into_iter()
            .map(|r| {
                let id_suffix = r
                    .physical_parent_id
                    .as_deref()
                    .unwrap_or(r.path.as_str());
                BatteryReading {
                    device_id: format!("stdhid-{:04x}-{:04x}-{}", r.vendor_id, r.product_id, id_suffix),
                    display_name: r.name.clone(),
                    kind: infer_kind(&r.name),
                    connection: ConnectionKind::Unknown,
                    percent: Some(r.percent),
                    charge_state: ChargeState::Unknown,
                    voltage_mv: None,
                    asleep: false,
                    vendor_id: Some(r.vendor_id),
                    product_id: Some(r.product_id),
                    provider: "std_hid_battery".into(),
                    confirmed_at_unix: now,
                }
            })
            .collect()
    }
}
