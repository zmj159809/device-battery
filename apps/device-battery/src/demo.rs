use crate::now_unix;
use core_model::{
    AppConfig, BatteryReading, ChargeState, ConnectionKind, DeviceKind, HistorySample,
};
use std::io::Write;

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

pub(crate) fn run_demo(opaque: bool) {
    println!(
        "[device-battery] 正在打开 CPUI 演示窗口（居中显示，{}模式；按 Esc / 右上角 × / Ctrl+C 退出；可加 --opaque 切换标准边框）...",
        if opaque {
            "标准边框"
        } else {
            "透明圆角置顶"
        }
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
