use core_model::{AppConfig, BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use devices::default_providers;
use devices::scheduler::{BatteryScheduler, SchedulerControl};
use hid_core::bluetooth::discover_bluetooth_pnp;
use hid_core::hotplug::HotplugWatcher;
use hid_core::topology::{HidInterfaceInfo, ReportIdCap, discover_hid_topology};
use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

const INTERESTING_VIDS: &[u16] = &[
    0x046D, // Logitech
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
        .map(|c| format!("id=0x{:02X}({}B,v{}b{})", c.report_id, c.proven_bytes, c.value_caps, c.button_caps))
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
                println!("  (no matching HID devices found; pass --all to list every HID interface)");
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
                    let batt_flag = if it.has_battery_usage { " [STD_BATT]" } else { "" };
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

    println!("=== Device Battery Live Readings ({} devices) ===", readings.len());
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

fn run_watch(interval_secs: u64, max_polls: Option<usize>) {
    let scheduler = BatteryScheduler::new(default_providers());
    let interval = Duration::from_secs(interval_secs.max(2));
    let control = SchedulerControl::new();
    let wake_ctl = control.clone();
    let _watcher = HotplugWatcher::start(move || {
        wake_ctl.trigger_refresh();
    });

    println!(
        "=== Device Battery Watch (interval={}s, hotplug={}, Ctrl+C to stop) ===",
        interval.as_secs(),
        if _watcher.is_some() { "on" } else { "off" }
    );
    let _ = std::io::stdout().flush();

    let (tx, rx) = std::sync::mpsc::channel::<Vec<BatteryReading>>();
    let handle = devices::scheduler::spawn_polling_loop(scheduler, interval, control.clone(), move |readings| {
        let _ = tx.send(readings);
    });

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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
        println!(
            "[device-battery] 正在打开 CPUI 演示窗口（居中显示，{}模式；按 Esc / 右上角 × / Ctrl+C 退出；可加 --opaque 切换标准边框）...",
            if opaque { "标准边框" } else { "透明圆角置顶" }
        );
        let _ = std::io::stdout().flush();
        let preview = vec![
            BatteryReading {
                device_id: "logi-046d-c547-slot1".into(),
                display_name: "罗技无线鼠标".into(),
                kind: DeviceKind::Mouse,
                connection: ConnectionKind::Receiver24G,
                percent: Some(84),
                charge_state: ChargeState::Discharging,
                voltage_mv: None,
                asleep: false,
                vendor_id: Some(0x046D),
                product_id: Some(0xC547),
                provider: "logitech_hidpp".into(),
                confirmed_at_unix: 0,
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
                confirmed_at_unix: 0,
            },
        ];
        if let Err(err) = ui_cpui::run_demo(preview, AppConfig::default(), opaque) {
            eprintln!("[device-battery] cpui 演示启动失败: {err}");
            std::process::exit(1);
        }
        println!("[device-battery] CPUI 演示窗口已关闭。");
        return;
    }

    println!(
        "device-battery (P1). Flags: `--probe [--all|--json]`, `--poll [--json]`, `--watch [--interval SECS]`, `--ui-demo [--opaque]`"
    );
}
