#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use core_model::{
    AlertTracker, AppConfig, BatteryAlertKind, BatteryReading, ChargeState, ConnectionKind,
    DeviceKind, HISTORY_RETENTION_SECS, HistorySample, HistoryStore, REPO_URL,
    append_history_samples, apply_device_links, apply_device_overrides, default_config_path,
    default_history_path,
    load_config_or_default, load_history_from, plan_tray_icons, save_config_to, save_history_to,
};
use devices::{default_providers, redact_identifier};
use devices::scheduler::{BatteryScheduler, SchedulerControl};
use hid_core::bluetooth::discover_bluetooth_pnp;
use hid_core::hotplug::HotplugWatcher;
use hid_core::topology::{HidInterfaceInfo, ReportIdCap, discover_hid_topology};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ui_cpui::{UiAction, UiEvent, Waker};
use win_shell::{
    SingleInstanceGuard, TrayHost, is_launch_at_startup_enabled, set_launch_at_startup,
    wake_existing_instance,
};

const INTERESTING_VIDS: &[u16] = &[
    0x046D, // Logitech
    0x373B, // ATK
    0x03F0, // HP / HyperX
    0x054C, // Sony
    0x0C45, // Sonix / AULA HFD
    0x05AC, // Shared Apple/Sonix 2.4G keyboards (AULA F99/F108/F98...)
    0x3554, // CompX / BY shared 2.4G (AULA / MCHOSE / VGN)
    0x258A, // SinoWealth / Beiying (AULA / RK / ...)
    0x38A6, // AULA native VID
    0x248A, // Telink / Maxxter OEM
    0x248D, // XC TECH / AULA SC580
    0x320F, // Evision / AULA / VGN
    0x372E, // Beiyin
    0x41E4, // Shared keyboard OEM
    0x342D, // Shared Sonix 2.4G
];

#[cfg(all(windows, not(debug_assertions)))]
fn maybe_attach_console() {
    win_shell::attach_parent_console_if_missing();
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn maybe_attach_console() {}

fn is_highlighted(info: &HidInterfaceInfo) -> bool {
    if INTERESTING_VIDS.contains(&info.vendor_id) || info.has_battery_usage {
        return true;
    }
    let hay = format!(
        "{} {}",
        info.manufacturer.as_deref().unwrap_or(""),
        info.product.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();
    ["logi", "aula", "狼蛛", "dongle", "receiver", "2.4g", "wireless"]
        .iter()
        .any(|kw| hay.contains(kw))
}

fn fmt_report_caps(caps: &[ReportIdCap]) -> String {
    if caps.is_empty() {
        return "-".to_string();
    }
    caps.iter()
        .map(|c| {
            format!(
                "id=0x{:02X}({}B,v{}b{})",
                c.report_id, c.proven_bytes, c.value_caps, c.button_caps
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn run_probe(json_mode: bool, show_all: bool) {
    let hid = discover_hid_topology();
    let bt = discover_bluetooth_pnp();

    if json_mode {
        let payload = serde_json::json!({
            "hid": hid.as_ref().ok(),
            "hid_error": hid.as_ref().err().map(|e| e.to_string()),
            "bluetooth": bt.as_ref().ok(),
            "bluetooth_error": bt.as_ref().err().map(|e| e.to_string()),
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap_or_default());
        return;
    }

    println!("=== Device Battery Zero-Write Hardware Probe ===");
    match hid {
        Ok(scan) => {
            println!(
                "\n[HID] total_paths={} inspected={} skipped={}",
                scan.total_paths,
                scan.interfaces.len(),
                scan.skipped_paths
            );

            let mut groups: BTreeMap<(u16, u16, String), Vec<&HidInterfaceInfo>> = BTreeMap::new();
            for info in &scan.interfaces {
                let keep = show_all || is_highlighted(info) || info.usage_page >= 0xFF00;
                if !keep {
                    continue;
                }
                let parent = info
                    .physical_parent_id
                    .clone()
                    .unwrap_or_else(|| "<no-parent>".to_string());
                groups
                    .entry((info.vendor_id, info.product_id, parent))
                    .or_default()
                    .push(info);
            }

            if groups.is_empty() {
                println!(
                    "  (no matching HID devices found; pass --all to list every HID interface)"
                );
            }

            for ((vid, pid, parent), items) in groups {
                let first = items[0];
                let prod = first.product.as_deref().unwrap_or("<unknown>");
                let mfr = first.manufacturer.as_deref().unwrap_or("<unknown>");
                let tag = if is_highlighted(first) { " ★" } else { "" };
                println!(
                    "\n  Device {:04X}:{:04X} | mfr={:?} | product={:?} | rev=0x{:04X}{}",
                    vid, pid, mfr, prod, first.version_number, tag
                );
                println!("    parent: {}", parent);
                for it in items {
                    let mi = it
                        .interface_number
                        .map(|n| format!("MI_{:02X}", n))
                        .unwrap_or_else(|| "MI_--".to_string());
                    let batt_flag = if it.has_battery_usage {
                        " [STD_BATT]"
                    } else {
                        ""
                    };
                    println!(
                        "    - {} | {:04X}:{:04X} | max(in={}, out={}, feat={}){}",
                        mi,
                        it.usage_page,
                        it.usage,
                        it.input_report_len,
                        it.output_report_len,
                        it.feature_report_len,
                        batt_flag
                    );
                    if it.usage_page >= 0xFF00 || it.has_battery_usage || show_all {
                        println!(
                            "        in=[{}] out=[{}] feat=[{}]",
                            fmt_report_caps(&it.input_reports),
                            fmt_report_caps(&it.output_reports),
                            fmt_report_caps(&it.feature_reports),
                        );
                    }
                }
            }
        }
        Err(err) => println!("\n[HID] ERROR: {}", err),
    }

    match bt {
        Ok(list) => {
            println!("\n[Bluetooth PnP] matched_nodes={}", list.len());
            if list.is_empty() {
                println!("  (no active/battery Bluetooth PnP nodes found)");
            }
            for dev in list {
                let batt = dev
                    .battery_percent
                    .map(|p| format!("{}%", p))
                    .unwrap_or_else(|| "--".to_string());
                let conn = match dev.connected {
                    Some(true) => "connected",
                    Some(false) => "disconnected",
                    None => "unknown",
                };
                println!(
                    "  - {:?} | state={} | battery={} | id={}",
                    dev.name, conn, batt, dev.instance_id
                );
                if !dev.hardware_ids.is_empty() {
                    println!("      hwids={:?}", dev.hardware_ids);
                }
            }
        }
        Err(err) => println!("\n[Bluetooth PnP] ERROR: {}", err),
    }
}

fn print_readings(readings: &[BatteryReading], json_mode: bool) {
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(readings).unwrap_or_else(|_| "[]".into())
        );
        return;
    }

    println!(
        "=== Device Battery Live Readings ({} devices) ===",
        readings.len()
    );
    if readings.is_empty() {
        println!("  (no battery-reporting wireless peripherals responded)");
        return;
    }
    for r in readings {
        let pct = r
            .percent
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "--".into());
        let state = match (r.asleep, r.charge_state) {
            (true, _) => "休眠/离线（保留上次电量）",
            (false, ChargeState::Charging) => "充电中",
            (false, ChargeState::Full) => "已充满",
            (false, ChargeState::Discharging) => "放电中",
            (false, ChargeState::Unknown) => "充电状态未知",
        };
        let conn = match r.connection {
            ConnectionKind::Receiver24G => "2.4G",
            ConnectionKind::WiredUsb => "USB有线",
            ConnectionKind::Bluetooth => "蓝牙",
            ConnectionKind::Unknown => "未知",
        };
        let kind = match r.kind {
            DeviceKind::Mouse => "鼠标",
            DeviceKind::Keyboard => "键盘",
            DeviceKind::Headset => "耳机",
            DeviceKind::Gamepad => "手柄",
            DeviceKind::Other => "外设",
        };
        let mv = r
            .voltage_mv
            .map(|v| format!(" | {v}mV"))
            .unwrap_or_default();
        println!(
            "  - [{} / {}] {} : {} ({}){mv}  [id={}, provider={}]",
            kind, conn, r.display_name, pct, state, r.device_id, r.provider
        );
    }
}

fn run_poll(json_mode: bool) {
    let mut scheduler = BatteryScheduler::new(default_providers());
    let readings = scheduler.poll_once();
    print_readings(&readings, json_mode);
}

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

fn redact_diagnose_bt_node(dev: &hid_core::bluetooth::BluetoothPnpDevice) -> serde_json::Value {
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

fn run_diagnose(out_path: Option<&str>) {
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

fn run_watch(interval_secs: u64, max_polls: Option<usize>) {
    let scheduler = BatteryScheduler::new(default_providers());
    let interval = Duration::from_secs(interval_secs.max(2));
    let control = SchedulerControl::new();
    let wake_ctl = control.clone();
    let watcher = HotplugWatcher::start(move || {
        wake_ctl.trigger_refresh();
    });

    println!(
        "=== Device Battery Watch (interval={}s, hotplug={}, Ctrl+C to stop) ===",
        interval.as_secs(),
        if watcher.is_some() { "on" } else { "off" }
    );
    let _ = std::io::stdout().flush();

    let (tx, rx) = std::sync::mpsc::channel::<Vec<BatteryReading>>();
    let handle = devices::scheduler::spawn_polling_loop(
        scheduler,
        interval,
        control.clone(),
        move |readings| {
            let _ = tx.send(readings);
        },
    );

    let mut last_snapshot: Vec<(String, Option<u8>, ChargeState, bool)> = Vec::new();
    let mut count = 0usize;
    while let Ok(readings) = rx.recv() {
        count += 1;
        let snap: Vec<_> = readings
            .iter()
            .map(|r| (r.device_id.clone(), r.percent, r.charge_state, r.asleep))
            .collect();
        if snap != last_snapshot || max_polls.is_some() {
            println!("-- poll #{count} --");
            print_readings(&readings, false);
            let _ = std::io::stdout().flush();
            last_snapshot = snap;
        }
        if let Some(limit) = max_polls
            && count >= limit
        {
            control.stop();
            break;
        }
    }
    let _ = handle.join();
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn demo_history(now: u64) -> Vec<HistorySample> {
    let mut samples = Vec::with_capacity(122);
    for step in 0..=60u64 {
        let ts = now.saturating_sub((60 - step) * 120);
        let mouse_pct = 96u8.saturating_sub((step / 5) as u8).clamp(84, 96);
        samples.push(HistorySample {
            timestamp_unix: ts,
            device_id: "logi-046d-c547-slot1".into(),
            display_name: "罗技无线鼠标".into(),
            kind: DeviceKind::Mouse,
            percent: mouse_pct,
            charge_state: ChargeState::Discharging,
            voltage_mv: Some(3980 + u16::from(mouse_pct.saturating_sub(84)) * 6),
        });
        let (kb_pct, kb_charge) = if step < 36 {
            (
                58u8.saturating_sub((step / 2) as u8).max(40),
                ChargeState::Discharging,
            )
        } else {
            (
                40u8.saturating_add((step - 36) as u8).min(62),
                ChargeState::Charging,
            )
        };
        samples.push(HistorySample {
            timestamp_unix: ts,
            device_id: "aula-3554-fa09".into(),
            display_name: "狼蛛无线键盘".into(),
            kind: DeviceKind::Keyboard,
            percent: kb_pct,
            charge_state: kb_charge,
            voltage_mv: None,
        });
    }
    samples
}

fn run_demo(opaque: bool) {
    println!(
        "[device-battery] 正在打开 CPUI 演示窗口（居中显示，{}模式；按 Esc / 右上角 × / Ctrl+C 退出；可加 --opaque 切换标准边框）...",
        if opaque { "标准边框" } else { "透明圆角置顶" }
    );
    let _ = std::io::stdout().flush();
    let now = now_unix();
    let preview = vec![
        BatteryReading {
            device_id: "logi-046d-c547-slot1".into(),
            display_name: "罗技无线鼠标".into(),
            kind: DeviceKind::Mouse,
            connection: ConnectionKind::Receiver24G,
            percent: Some(84),
            charge_state: ChargeState::Discharging,
            voltage_mv: Some(3980),
            asleep: false,
            vendor_id: Some(0x046D),
            product_id: Some(0xC547),
            provider: "logitech_hidpp".into(),
            confirmed_at_unix: now,
        },
        BatteryReading {
            device_id: "aula-3554-fa09".into(),
            display_name: "狼蛛无线键盘".into(),
            kind: DeviceKind::Keyboard,
            connection: ConnectionKind::Receiver24G,
            percent: Some(62),
            charge_state: ChargeState::Charging,
            voltage_mv: None,
            asleep: false,
            vendor_id: Some(0x3554),
            product_id: Some(0xFA09),
            provider: "aula_by_fa09".into(),
            confirmed_at_unix: now,
        },
    ];
    if let Err(err) = ui_cpui::run_demo(preview, demo_history(now), AppConfig::default(), opaque) {
        eprintln!("[device-battery] cpui 演示启动失败: {err}");
        std::process::exit(1);
    }
    println!("[device-battery] CPUI 演示窗口已关闭。");
}

struct RuntimeState {
    config: AppConfig,
    raw_readings: Vec<BatteryReading>,
    alerts: AlertTracker,
    history: HistoryStore,
    history_epoch: u64,
}

fn send_ui_event(tx: &Sender<UiEvent>, waker_slot: &Arc<Mutex<Option<Waker>>>, event: UiEvent) {
    let _ = tx.send(event);
    if let Ok(slot) = waker_slot.lock()
        && let Some(waker) = slot.as_ref()
    {
        waker.wake();
    }
}

fn run_tray(opaque: bool, start_visible: bool) {
    let _guard = match SingleInstanceGuard::acquire_default() {
        Ok(Some(g)) => g,
        Ok(None) => {
            if wake_existing_instance() {
                eprintln!("[device-battery] 实例已在运行中，已唤醒面板。");
            } else {
                eprintln!("[device-battery] 实例已在运行中。");
            }
            return;
        }
        Err(err) => {
            eprintln!("[device-battery] 无法创建单实例互斥体: {err}");
            std::process::exit(1);
        }
    };

    let config_path = default_config_path();
    let mut config = match &config_path {
        Some(path) => {
            let (cfg, warning) = load_config_or_default(path);
            if let Some(msg) = warning {
                eprintln!("[device-battery] 配置加载警告: {msg}");
            }
            cfg
        }
        None => AppConfig::default(),
    };
    // Reflect actual Windows startup registry entry in settings.
    config.launch_at_startup = is_launch_at_startup_enabled();

    let history_path = default_history_path();
    let history_store = match &history_path {
        Some(path) => {
            let (store, warning) = load_history_from(path, now_unix());
            if let Some(msg) = warning {
                eprintln!("[device-battery] 历史记录加载警告: {msg}");
            }
            store
        }
        None => HistoryStore::new(),
    };
    let initial_history = history_store.samples().to_vec();

    let (ui_tx, ui_rx) = std::sync::mpsc::channel::<UiEvent>();
    let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));

    let tray_tx = ui_tx.clone();
    let tray_waker = Arc::clone(&waker_slot);
    let tray_host = match TrayHost::start(move |cmd| {
        send_ui_event(&tray_tx, &tray_waker, UiEvent::Tray(cmd));
    }) {
        Ok(host) => host,
        Err(err) => {
            eprintln!("[device-battery] 系统托盘初始化失败: {err}");
            std::process::exit(1);
        }
    };
    let tray_handle = tray_host.handle();
    tray_handle.update_icons(plan_tray_icons(&[], &config), config.tray_style);

    let state = Arc::new(Mutex::new(RuntimeState {
        config: config.clone(),
        raw_readings: Vec::new(),
        alerts: AlertTracker::new(),
        history: history_store,
        history_epoch: 0,
    }));
    let history_io_lock = Arc::new(Mutex::new(()));

    let control = SchedulerControl::new();
    let wake_ctl = control.clone();
    let hotplug_watcher = HotplugWatcher::start(move || {
        wake_ctl.trigger_refresh();
    });

    let poll_state = Arc::clone(&state);
    let poll_tray = tray_handle.clone();
    let poll_tx = ui_tx.clone();
    let poll_waker = Arc::clone(&waker_slot);
    let poll_history_path = history_path.clone();
    let poll_history_io = Arc::clone(&history_io_lock);
    let scheduler = BatteryScheduler::new(default_providers());
    let poll_interval = Duration::from_secs(config.poll_interval_secs);
    let poller_handle = devices::scheduler::spawn_polling_loop(
        scheduler,
        poll_interval,
        control.clone(),
        move |readings| {
            let now = now_unix();
            let (icons, tray_style, alerts, recorded, compacted_snapshot, epoch) = {
                let Ok(mut st) = poll_state.lock() else {
                    return;
                };
                let st = &mut *st;
                st.raw_readings = readings.clone();
                let linked = apply_device_links(&readings, &st.config.devices);
                let visible = apply_device_overrides(&linked, &st.config.devices);
                let icons = plan_tray_icons(&visible, &st.config);
                let alerts = st.alerts.evaluate(&visible, &st.config);
                let recorded =
                    st.history
                        .record_readings(&linked, now, st.config.history_interval_secs);
                let compacted = if !recorded.is_empty() && st.history.needs_compaction() {
                    let _ = st.history.prune(now, HISTORY_RETENTION_SECS);
                    Some(st.history.samples().to_vec())
                } else {
                    None
                };
                (
                    icons,
                    st.config.tray_style,
                    alerts,
                    recorded,
                    compacted,
                    st.history_epoch,
                )
            };

            let mut history_committed = false;
            if (!recorded.is_empty() || compacted_snapshot.is_some())
                && let Ok(_io_guard) = poll_history_io.lock()
            {
                let still_current = poll_state
                    .lock()
                    .map(|st| st.history_epoch == epoch)
                    .unwrap_or(false);
                if still_current {
                    if let Some(path) = &poll_history_path {
                        if let Some(snapshot) = compacted_snapshot {
                            if let Err(err) = save_history_to(path, &snapshot) {
                                eprintln!("[device-battery] 压缩历史记录失败: {err}");
                            }
                        } else if !recorded.is_empty()
                            && let Err(err) = append_history_samples(path, &recorded)
                        {
                            eprintln!("[device-battery] 写入历史记录失败: {err}");
                        }
                    }
                    history_committed = !recorded.is_empty();
                }
            }

            poll_tray.update_icons(icons, tray_style);
            for alert in alerts {
                let is_warning = matches!(alert.kind, BatteryAlertKind::LowBattery { .. });
                poll_tray.show_notification(&alert.title(), &alert.body(), is_warning);
            }
            send_ui_event(&poll_tx, &poll_waker, UiEvent::Readings(readings));
            if history_committed {
                send_ui_event(&poll_tx, &poll_waker, UiEvent::HistoryAppended(recorded));
            }
        },
    );

    let action_state = Arc::clone(&state);
    let action_tray = tray_handle.clone();
    let action_control = control.clone();
    let action_cfg_path = config_path.clone();
    let action_history_path = history_path.clone();
    let action_history_io = Arc::clone(&history_io_lock);
    let action_tx = ui_tx.clone();
    let action_waker = Arc::clone(&waker_slot);
    let on_action = move |action: UiAction| match action {
        UiAction::RefreshNow => {
            action_control.trigger_refresh();
        }
        UiAction::SaveConfig(new_cfg) => {
            let sanitized = new_cfg.sanitized();
            if let Some(path) = &action_cfg_path
                && let Err(err) = save_config_to(path, &sanitized)
            {
                eprintln!("[device-battery] 保存配置失败: {err}");
            }
            let (startup_changed, icons, tray_style) = {
                let Ok(mut st) = action_state.lock() else {
                    return;
                };
                let changed = st.config.launch_at_startup != sanitized.launch_at_startup;
                st.config = sanitized.clone();
                let visible = apply_device_overrides(&st.raw_readings, &st.config.devices);
                let icons = plan_tray_icons(&visible, &st.config);
                (changed, icons, st.config.tray_style)
            };
            if startup_changed
                && let Err(err) = set_launch_at_startup(sanitized.launch_at_startup)
            {
                eprintln!("[device-battery] 更新开机自启失败: {err}");
            }
            action_control.set_interval(Duration::from_secs(sanitized.poll_interval_secs));
            action_tray.update_icons(icons, tray_style);
        }
        UiAction::ClearHistory => {
            if let Ok(mut st) = action_state.lock() {
                st.history.clear();
                st.history_epoch = st.history_epoch.wrapping_add(1);
            }
            if let Ok(_io_guard) = action_history_io.lock()
                && let Some(path) = &action_history_path
                && let Err(err) = save_history_to(path, &[])
            {
                eprintln!("[device-battery] 清空历史记录失败: {err}");
            }
            send_ui_event(&action_tx, &action_waker, UiEvent::HistoryCleared);
        }
        UiAction::Quit => {
            action_control.stop();
            action_tray.shutdown();
        }
    };

    let ready_slot = Arc::clone(&waker_slot);
    let on_waker_ready = move |waker: Waker| {
        if let Ok(mut slot) = ready_slot.lock() {
            *slot = Some(waker);
        }
    };

    if let Err(err) = ui_cpui::run_tray_app(
        Vec::new(),
        initial_history,
        config,
        ui_rx,
        on_action,
        on_waker_ready,
        opaque,
        start_visible,
    ) {
        eprintln!("[device-battery] 托盘界面运行失败: {err}");
    }

    control.stop();
    drop(hotplug_watcher);
    tray_handle.shutdown();
    drop(tray_host);
    let _ = poller_handle.join();
}

fn print_help() {
    println!(
        "device-battery v{} — 无线外设电量托盘监控\n\
         用法：\n\
         \tdevice-battery [--tray] [--opaque] [--start-visible]   启动系统托盘常驻模式（默认）\n\
         \tdevice-battery --probe [--all|--json]                  零写入硬件拓扑探测\n\
         \tdevice-battery --poll [--json]                         单次实时电量轮询\n\
         \tdevice-battery --watch [--interval 秒] [--max-polls 次] 持续监听电量变化\n\
         \tdevice-battery --diagnose [--out 路径]                 导出脱敏诊断报告（JSON）\n\
         \tdevice-battery --ui-demo [--opaque]                    打开 UI 演示弹窗\n\
         \tdevice-battery --version, -V                           显示版本号\n\
         \tdevice-battery --help, -h                              显示帮助信息\n\n\
         常用选项：\n\
         \t--opaque          使用标准不透明窗口边框\n\
         \t--start-visible   启动托盘模式时立即显示面板\n\
         \t--all             探测时显示全部 HID 接口\n\
         \t--json            以 JSON 格式输出结果\n\n\
         项目仓库：{REPO_URL}",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_cli = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--probe" | "--poll" | "--watch" | "--diagnose" | "--ui-demo" | "--help" | "-h" | "--version" | "-V"
        )
    });
    if is_cli {
        maybe_attach_console();
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("device-battery {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }

    if args.iter().any(|a| a == "--diagnose") {
        let out_path = args
            .windows(2)
            .find(|w| w[0] == "--out")
            .map(|w| w[1].as_str());
        run_diagnose(out_path);
        return;
    }

    if args.iter().any(|a| a == "--probe") {
        let json_mode = args.iter().any(|a| a == "--json");
        let show_all = args.iter().any(|a| a == "--all");
        run_probe(json_mode, show_all);
        return;
    }

    if args.iter().any(|a| a == "--poll") {
        let json_mode = args.iter().any(|a| a == "--json");
        run_poll(json_mode);
        return;
    }

    if args.iter().any(|a| a == "--watch") {
        let interval = args
            .windows(2)
            .find(|w| w[0] == "--interval")
            .and_then(|w| w[1].parse::<u64>().ok())
            .unwrap_or(15);
        let max_polls = args
            .windows(2)
            .find(|w| w[0] == "--max-polls")
            .and_then(|w| w[1].parse::<usize>().ok());
        run_watch(interval, max_polls);
        return;
    }

    if args.iter().any(|a| a == "--ui-demo") {
        let opaque = args.iter().any(|a| a == "--opaque");
        run_demo(opaque);
        return;
    }

    let opaque = args.iter().any(|a| a == "--opaque");
    let start_visible = args.iter().any(|a| a == "--start-visible");
    run_tray(opaque, start_visible);
}

#[cfg(test)]
mod tests {
    use super::*;
    use hid_core::bluetooth::BluetoothPnpDevice;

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
        assert_eq!(redacted.device_id, redact_identifier(&raw_reading.device_id));
        assert!(!redacted.device_id.contains("11111111"));

        let cfg_path = std::path::Path::new("C:\\Users\\alice\\AppData\\Roaming\\device-battery\\config.toml");
        let warning = format!("failed to parse {}: syntax error", cfg_path.display());
        let cleaned = redact_config_warning(Some(&warning), Some(cfg_path)).unwrap();
        assert!(!cleaned.contains("alice"));
        assert!(cleaned.contains("<config_path>"));
        assert!(cleaned.contains("syntax error"));
    }
}
