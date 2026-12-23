use crate::now_unix;
use crate::probe::{fmt_report_caps, is_highlighted};
use core_model::{
    AppConfig, BatteryReading, default_config_path, default_history_path, load_config_or_default,
    load_history_from,
};
use devices::scheduler::BatteryScheduler;
use devices::{default_providers, redact_identifier};
use hid_core::bluetooth::{BluetoothPnpDevice, discover_bluetooth_pnp};
use hid_core::topology::{HidInterfaceInfo, discover_hid_topology};
use win_shell::is_launch_at_startup_enabled;

fn redact_config_warning(
    warning: Option<&str>,
    config_path: Option<&std::path::Path>,
) -> Option<String> {
    let mut text = warning?.to_string();
    if let Some(path) = config_path {
        let full = path.display().to_string();
        if !full.is_empty() {
            text = text.replace(&full, "<config_path>");
        }
        if let Some(parent) = path.parent() {
            let dir = parent.display().to_string();
            if !dir.is_empty() {
                text = text.replace(&dir, "<config_dir>");
            }
        }
    }
    Some(text)
}

fn extract_bt_id_tokens(hwids: &[String]) -> Vec<String> {
    let mut tokens = Vec::new();
    for hwid in hwids {
        let upper = hwid.to_ascii_uppercase();
        for prefix in ["VID_", "VID&", "PID_", "PID&", "REV_", "REV&"] {
            let mut search_from = 0;
            while let Some(rel) = upper[search_from..].find(prefix) {
                let start = search_from + rel;
                let value_start = start + prefix.len();
                let hex_len = upper[value_start..]
                    .bytes()
                    .take_while(|b| b.is_ascii_hexdigit())
                    .count();
                if hex_len >= 4 {
                    let token = upper[start..value_start + hex_len.min(8)].to_string();
                    if !tokens.contains(&token) {
                        tokens.push(token);
                    }
                }
                search_from = value_start;
            }
        }
    }
    tokens
}

fn redact_diagnose_hid_interface(info: &HidInterfaceInfo) -> serde_json::Value {
    serde_json::json!({
        "vid": format!("{:04X}", info.vendor_id),
        "pid": format!("{:04X}", info.product_id),
        "rev": format!("{:04X}", info.version_number),
        "interface": info.interface_number,
        "usage_page": format!("{:04X}", info.usage_page),
        "usage": format!("{:04X}", info.usage),
        "has_battery_usage": info.has_battery_usage,
        "manufacturer": info.manufacturer,
        "product": info.product,
        "parent_ref": info.physical_parent_id.as_deref().map(redact_identifier),
        "input_report_len": info.input_report_len,
        "output_report_len": info.output_report_len,
        "feature_report_len": info.feature_report_len,
        "input_reports": fmt_report_caps(&info.input_reports),
        "output_reports": fmt_report_caps(&info.output_reports),
        "feature_reports": fmt_report_caps(&info.feature_reports),
    })
}

fn redact_diagnose_bt_node(dev: &BluetoothPnpDevice) -> serde_json::Value {
    serde_json::json!({
        "name": dev.name,
        "connected": dev.connected,
        "battery_percent": dev.battery_percent,
        "instance_ref": redact_identifier(&dev.instance_id),
        "container_ref": dev.container_id.as_deref().map(redact_identifier),
        "hardware_id_count": dev.hardware_ids.len(),
        "hardware_id_refs": dev
            .hardware_ids
            .iter()
            .map(|h| redact_identifier(h))
            .collect::<Vec<_>>(),
        "hardware_ids_summary": extract_bt_id_tokens(&dev.hardware_ids),
    })
}

fn redact_diagnose_reading(reading: &BatteryReading) -> BatteryReading {
    let mut redacted = reading.clone();
    redacted.device_id = redact_identifier(&reading.device_id);
    redacted
}

pub(crate) fn run_diagnose(out_path: Option<&str>) {
    let hid = discover_hid_topology();
    let bt = discover_bluetooth_pnp();
    let mut scheduler = BatteryScheduler::new(default_providers());
    let readings: Vec<BatteryReading> = scheduler
        .poll_once()
        .iter()
        .map(redact_diagnose_reading)
        .collect();
    let config_path = default_config_path();
    let config_exists = config_path.as_ref().is_some_and(|p| p.exists());
    let (config, config_warning) = match &config_path {
        Some(path) => load_config_or_default(path),
        None => (AppConfig::default(), None),
    };
    let config_warning = redact_config_warning(config_warning.as_deref(), config_path.as_deref());
    let history_path = default_history_path();
    let history_samples = history_path
        .as_deref()
        .map(|p| load_history_from(p, now_unix()).0.len())
        .unwrap_or(0);

    let hid_interfaces: Vec<serde_json::Value> = match &hid {
        Ok(scan) => scan
            .interfaces
            .iter()
            .filter(|info| is_highlighted(info) || info.usage_page >= 0xFF00)
            .map(redact_diagnose_hid_interface)
            .collect(),
        Err(_) => Vec::new(),
    };

    let bt_nodes: Vec<serde_json::Value> = match &bt {
        Ok(nodes) => nodes.iter().map(redact_diagnose_bt_node).collect(),
        Err(_) => Vec::new(),
    };

    let payload = serde_json::json!({
        "app": {
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        },
        "runtime": {
            "config_exists": config_exists,
            "config_warning": config_warning,
            "launch_at_startup": is_launch_at_startup_enabled(),
            "layout": config.layout,
            "skin": config.skin,
            "theme": config.theme,
            "tray_style": config.tray_style,
            "split_tray_icons": config.split_tray_icons,
            "poll_interval_secs": config.poll_interval_secs,
            "history_interval_secs": config.history_interval_secs,
            "history_samples": history_samples,
            "low_battery_threshold": config.low_battery_threshold,
            "charge_guard_percent": config.charge_guard_percent,
            "override_count": config.devices.len(),
        },
        "hid": {
            "total_paths": hid.as_ref().ok().map(|s| s.total_paths),
            "inspected_paths": hid.as_ref().ok().map(|s| s.interfaces.len()),
            "skipped_paths": hid.as_ref().ok().map(|s| s.skipped_paths),
            "error": hid.as_ref().err().map(|e| e.to_string()),
            "matched_interfaces": hid_interfaces,
        },
        "bluetooth": {
            "error": bt.as_ref().err().map(|e| e.to_string()),
            "nodes": bt_nodes,
        },
        "readings": readings,
    });

    let encoded = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    if let Some(path) = out_path {
        if let Some(parent) = std::path::Path::new(path).parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            eprintln!("[device-battery] 无法创建诊断目录: {err}");
            std::process::exit(1);
        }
        if let Err(err) = std::fs::write(path, encoded.as_bytes()) {
            eprintln!("[device-battery] 写入诊断报告失败: {err}");
            std::process::exit(1);
        }
        println!("[device-battery] 已导出脱敏诊断报告: {path}");
    } else {
        println!("{encoded}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::{ChargeState, ConnectionKind, DeviceKind};

    #[test]
    fn diagnose_helpers_redact_sensitive_identifiers_and_keep_safe_metadata() {
        let bt = BluetoothPnpDevice {
            instance_id: "BTHENUM\\Dev_AABBCCDDEEFF\\7&deadbeef&0&00".into(),
            name: "DualSense Wireless Controller".into(),
            connected: Some(true),
            battery_percent: Some(75),
            container_id: Some("11111111-2222-3333-4444-555555555555".into()),
            hardware_ids: vec![
                "BTHENUM\\Dev_AABBCCDDEEFF".into(),
                "BTHLEDevice\\{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b023_REV&0012_aabbccddeeff".into(),
            ],
        };
        let bt_json = serde_json::to_string(&redact_diagnose_bt_node(&bt)).unwrap();
        assert!(!bt_json.contains("AABBCCDDEEFF"));
        assert!(!bt_json.contains("aabbccddeeff"));
        assert!(!bt_json.contains("11111111-2222-3333-4444-555555555555"));
        assert!(!bt_json.contains("deadbeef"));
        assert!(bt_json.contains("VID&02046D"));
        assert!(bt_json.contains("PID&B023"));
        assert!(bt_json.contains("REV&0012"));
        assert!(bt_json.contains("container_ref"));
        assert!(bt_json.contains("instance_ref"));

        let hid = HidInterfaceInfo {
            path: "\\\\?\\hid#vid_054c&pid_0ce6#SN987654321".into(),
            vendor_id: 0x054c,
            product_id: 0x0ce6,
            version_number: 0x0100,
            manufacturer: Some("Sony".into()),
            product: Some("DualSense".into()),
            interface_number: Some(3),
            physical_parent_id: Some("pnp:usb\\vid_054c&pid_0ce6\\SN987654321".into()),
            dev_instance_id: Some("HID\\VID_054C&PID_0CE6\\SN987654321".into()),
            usage_page: 1,
            usage: 5,
            input_report_len: 78,
            output_report_len: 0,
            feature_report_len: 64,
            input_reports: vec![],
            output_reports: vec![],
            feature_reports: vec![],
            has_battery_usage: false,
        };
        let hid_json = serde_json::to_string(&redact_diagnose_hid_interface(&hid)).unwrap();
        assert!(!hid_json.contains("SN987654321"));
        assert!(hid_json.contains("parent_ref"));
        assert!(hid_json.contains("054C"));

        let raw_reading = BatteryReading {
            device_id: "bt-11111111-2222-3333-4444-555555555555".into(),
            display_name: "DualSense".into(),
            kind: DeviceKind::Gamepad,
            connection: ConnectionKind::Bluetooth,
            percent: Some(75),
            charge_state: ChargeState::Discharging,
            voltage_mv: None,
            asleep: false,
            vendor_id: Some(0x054c),
            product_id: Some(0x0ce6),
            provider: "win_bluetooth_pnp".into(),
            confirmed_at_unix: 100,
        };
        let redacted = redact_diagnose_reading(&raw_reading);
        assert!(redacted.device_id.starts_with("id:"));
        assert_eq!(
            redacted.device_id,
            redact_identifier(&raw_reading.device_id)
        );
        assert!(!redacted.device_id.contains("11111111"));

        let cfg_path =
            std::path::Path::new("C:\\Users\\alice\\AppData\\Roaming\\device-battery\\config.toml");
        let warning = format!("failed to parse {}: syntax error", cfg_path.display());
        let cleaned = redact_config_warning(Some(&warning), Some(cfg_path)).unwrap();
        assert!(!cleaned.contains("alice"));
        assert!(cleaned.contains("<config_path>"));
        assert!(cleaned.contains("syntax error"));
    }
}
