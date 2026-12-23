use std::collections::BTreeMap;

use crate::{AppConfig, BatteryReading, ChargeState, ConnectionKind, DeviceKind, DeviceOverride};

const MAX_TOOLTIP_UTF16: usize = 126;
const EMPTY_TOOLTIP: &str = "设备电量：未检测到无线外设";

/// Logical tray notification icon slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TraySlot {
    Primary = 1,
    Mouse = 2,
    Keyboard = 3,
}

/// Pure view model describing one system tray icon and its tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayIconSpec {
    pub slot: TraySlot,
    pub kind: Option<DeviceKind>,
    pub percent: Option<u8>,
    pub charge_state: ChargeState,
    pub asleep: bool,
    pub low_battery: bool,
    pub tooltip: String,
}

/// User actions emitted by the tray shell back to the application controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    TogglePopup { anchor_x: i32, anchor_y: i32 },
    RefreshNow,
    ToggleLayout,
    OpenSettings,
    Quit,
}

pub(crate) fn is_low_battery(reading: &BatteryReading, threshold: u8) -> bool {
    !reading.asleep
        && !matches!(reading.charge_state, ChargeState::Charging | ChargeState::Full)
        && matches!(reading.percent, Some(p) if p <= threshold)
}

fn kind_rank(kind: DeviceKind) -> u8 {
    match kind {
        DeviceKind::Mouse => 0,
        DeviceKind::Keyboard => 1,
        DeviceKind::Headset => 2,
        DeviceKind::Gamepad => 3,
        DeviceKind::Other => 4,
    }
}

fn connection_label(connection: ConnectionKind) -> &'static str {
    match connection {
        ConnectionKind::Receiver24G => "2.4G",
        ConnectionKind::WiredUsb => "USB",
        ConnectionKind::Bluetooth => "蓝牙",
        ConnectionKind::Unknown => "未知",
    }
}

fn canonical_device_id<'a>(
    id: &'a str,
    overrides: &'a BTreeMap<String, DeviceOverride>,
) -> &'a str {
    let mut current = id;
    let mut visited = vec![id];
    while let Some(target) = overrides
        .get(current)
        .and_then(|ov| ov.link_to.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(pos) = visited.iter().position(|&v| v == target) {
            // Break cycles deterministically by picking the smallest ID in the cycle.
            return visited[pos..].iter().copied().min().unwrap_or(current);
        }
        visited.push(target);
        current = target;
    }
    current
}

fn link_priority(reading: &BatteryReading) -> (u8, u8, u8, u64) {
    let live_rank = match (!reading.asleep, reading.percent.is_some()) {
        (true, true) => 0,
        (false, true) => 1,
        (true, false) => 2,
        (false, false) => 3,
    };
    let conn_rank = match reading.connection {
        ConnectionKind::WiredUsb => 0,
        ConnectionKind::Receiver24G => 1,
        ConnectionKind::Bluetooth => 2,
        ConnectionKind::Unknown => 3,
    };
    let charge_rank = match reading.charge_state {
        ChargeState::Charging | ChargeState::Full | ChargeState::Discharging => 0,
        ChargeState::Unknown => 1,
    };
    (
        live_rank,
        conn_rank,
        charge_rank,
        u64::MAX.saturating_sub(reading.confirmed_at_unix),
    )
}

/// Resolves manual `DeviceOverride::link_to` mappings (e.g., linking Sony USB and Bluetooth
/// entries), breaking cycles deterministically and merging duplicate entries by priority.
pub fn apply_device_links(
    readings: &[BatteryReading],
    overrides: &BTreeMap<String, DeviceOverride>,
) -> Vec<BatteryReading> {
    if !overrides
        .values()
        .any(|ov| ov.link_to.as_deref().is_some_and(|s| !s.trim().is_empty()))
    {
        return readings.to_vec();
    }

    let mut winners: BTreeMap<String, BatteryReading> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for reading in readings {
        let canonical = canonical_device_id(&reading.device_id, overrides).to_string();
        let mut candidate = reading.clone();
        candidate.device_id = canonical.clone();
        match winners.get_mut(&canonical) {
            None => {
                order.push(canonical.clone());
                winners.insert(canonical, candidate);
            }
            Some(existing) => {
                if link_priority(&candidate) < link_priority(existing) {
                    *existing = candidate;
                }
            }
        }
    }

    order
        .into_iter()
        .filter_map(|id| winners.remove(&id))
        .collect()
}

/// Resolves manual links, filters hidden devices, applies non-empty trimmed aliases, and sorts deterministically.
pub fn apply_device_overrides(
    readings: &[BatteryReading],
    overrides: &BTreeMap<String, DeviceOverride>,
) -> Vec<BatteryReading> {
    let linked = apply_device_links(readings, overrides);
    let mut projected: Vec<(i32, BatteryReading)> = linked
        .into_iter()
        .filter_map(|reading| {
            let ov = overrides.get(&reading.device_id);
            if ov.is_some_and(|o| o.hidden) {
                return None;
            }
            let mut item = reading;
            if let Some(alias) = ov
                .and_then(|o| o.alias.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                item.display_name = alias.to_string();
            }
            let sort_order = ov.and_then(|o| o.sort_order).unwrap_or(0);
            Some((sort_order, item))
        })
        .collect();

    projected.sort_by(|(order_a, a), (order_b, b)| {
        (order_a, kind_rank(a.kind), &a.display_name, &a.device_id).cmp(&(
            order_b,
            kind_rank(b.kind),
            &b.display_name,
            &b.device_id,
        ))
    });

    projected.into_iter().map(|(_, reading)| reading).collect()
}

/// Formats one concise Chinese tooltip line for a battery reading.
pub fn format_reading_tooltip(r: &BatteryReading) -> String {
    let percent = match r.percent {
        Some(p) => format!("{p}%"),
        None => "--".to_string(),
    };

    let status = if r.asleep {
        " 休眠"
    } else {
        match r.charge_state {
            ChargeState::Charging => " 充电中",
            ChargeState::Full => " 已充满",
            ChargeState::Discharging | ChargeState::Unknown => "",
        }
    };

    format!(
        "{}: {}{} ({})",
        r.display_name,
        percent,
        status,
        connection_label(r.connection)
    )
}

fn select_key(reading: &BatteryReading) -> (u8, u8) {
    match (reading.asleep, reading.percent) {
        (false, Some(p)) => (0, p),
        (true, Some(p)) => (1, p),
        (false, None) => (2, 0),
        (true, None) => (3, 0),
    }
}

fn pick_best<'a>(readings: impl Iterator<Item = &'a BatteryReading>) -> Option<&'a BatteryReading> {
    readings.min_by_key(|r| select_key(r))
}

fn truncate_utf16(text: &str, max_units: usize) -> String {
    let total_units: usize = text.chars().map(char::len_utf16).sum();
    if total_units <= max_units {
        return text.to_string();
    }
    if max_units == 0 {
        return String::new();
    }

    let budget = max_units - 1;
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if used + len > budget {
            break;
        }
        out.push(ch);
        used += len;
    }
    out.push('…');
    out
}

fn build_icon_spec(
    slot: TraySlot,
    reading: &BatteryReading,
    tooltip_lines: Vec<String>,
    low_battery_threshold: u8,
) -> TrayIconSpec {
    TrayIconSpec {
        slot,
        kind: Some(reading.kind),
        percent: reading.percent,
        charge_state: reading.charge_state,
        asleep: reading.asleep,
        low_battery: is_low_battery(reading, low_battery_threshold),
        tooltip: truncate_utf16(&tooltip_lines.join("\n"), MAX_TOOLTIP_UTF16),
    }
}

fn build_primary_icon(visible_readings: &[BatteryReading], config: &AppConfig) -> TrayIconSpec {
    let Some(best) = pick_best(visible_readings.iter()) else {
        return TrayIconSpec {
            slot: TraySlot::Primary,
            kind: None,
            percent: None,
            charge_state: ChargeState::Unknown,
            asleep: false,
            low_battery: false,
            tooltip: EMPTY_TOOLTIP.to_string(),
        };
    };

    let lines = visible_readings.iter().map(format_reading_tooltip).collect();
    build_icon_spec(
        TraySlot::Primary,
        best,
        lines,
        config.low_battery_threshold,
    )
}

/// Plans tray icons for visible (already override-projected) battery readings.
pub fn plan_tray_icons(visible_readings: &[BatteryReading], config: &AppConfig) -> Vec<TrayIconSpec> {
    if !config.split_tray_icons || visible_readings.is_empty() {
        return vec![build_primary_icon(visible_readings, config)];
    }

    let mouse = pick_best(visible_readings.iter().filter(|r| r.kind == DeviceKind::Mouse));
    let keyboard = pick_best(
        visible_readings
            .iter()
            .filter(|r| r.kind == DeviceKind::Keyboard),
    );

    if mouse.is_none() && keyboard.is_none() {
        return vec![build_primary_icon(visible_readings, config)];
    }

    let extras: Vec<String> = visible_readings
        .iter()
        .filter(|r| !matches!(r.kind, DeviceKind::Mouse | DeviceKind::Keyboard))
        .map(format_reading_tooltip)
        .collect();

    let mut icons = Vec::with_capacity(2);
    if let Some(m) = mouse {
        let mut lines = vec![format_reading_tooltip(m)];
        lines.extend(extras.iter().cloned());
        icons.push(build_icon_spec(
            TraySlot::Mouse,
            m,
            lines,
            config.low_battery_threshold,
        ));
    }
    if let Some(k) = keyboard {
        let mut lines = vec![format_reading_tooltip(k)];
        if icons.is_empty() {
            lines.extend(extras);
        }
        icons.push(build_icon_spec(
            TraySlot::Keyboard,
            k,
            lines,
            config.low_battery_threshold,
        ));
    }
    icons
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(
        id: &str,
        name: &str,
        kind: DeviceKind,
        percent: Option<u8>,
        charge_state: ChargeState,
        asleep: bool,
    ) -> BatteryReading {
        BatteryReading {
            device_id: id.into(),
            display_name: name.into(),
            kind,
            connection: ConnectionKind::Receiver24G,
            percent,
            charge_state,
            voltage_mv: None,
            asleep,
            vendor_id: None,
            product_id: None,
            provider: "test".into(),
            confirmed_at_unix: 100,
        }
    }

    #[test]
    fn apply_overrides_filters_aliases_and_sorts_deterministically() {
        let readings = vec![
            sample("other-1", "接收器", DeviceKind::Other, Some(50), ChargeState::Discharging, false),
            sample("kb-1", "键盘", DeviceKind::Keyboard, Some(60), ChargeState::Discharging, false),
            sample("mouse-b", "B鼠", DeviceKind::Mouse, Some(70), ChargeState::Discharging, false),
            sample("mouse-a", "A鼠", DeviceKind::Mouse, Some(80), ChargeState::Discharging, false),
            sample("hidden-1", "隐藏耳机", DeviceKind::Headset, Some(30), ChargeState::Discharging, false),
            sample("headset-1", "耳机", DeviceKind::Headset, Some(90), ChargeState::Discharging, false),
        ];

        let mut overrides = BTreeMap::new();
        overrides.insert(
            "hidden-1".into(),
            DeviceOverride {
                alias: None,
                hidden: true,
                sort_order: Some(-10),
                link_to: None,
            },
        );
        overrides.insert(
            "other-1".into(),
            DeviceOverride {
                alias: Some("  置顶设备  ".into()),
                hidden: false,
                sort_order: Some(-1),
                link_to: None,
            },
        );
        overrides.insert(
            "mouse-a".into(),
            DeviceOverride {
                alias: Some("   ".into()),
                hidden: false,
                sort_order: None,
                link_to: None,
            },
        );
        overrides.insert(
            "kb-1".into(),
            DeviceOverride {
                alias: Some("主力键盘".into()),
                hidden: false,
                sort_order: Some(5),
                link_to: None,
            },
        );

        let result = apply_device_overrides(&readings, &overrides);
        let ids: Vec<&str> = result.iter().map(|r| r.device_id.as_str()).collect();
        assert_eq!(ids, vec!["other-1", "mouse-a", "mouse-b", "headset-1", "kb-1"]);
        assert_eq!(result[0].display_name, "置顶设备");
        assert_eq!(result[1].display_name, "A鼠");
        assert_eq!(result[4].display_name, "主力键盘");
    }

    #[test]
    fn format_tooltip_matches_expected_status_lines() {
        let normal = sample("m1", "罗技无线鼠标", DeviceKind::Mouse, Some(84), ChargeState::Discharging, false);
        assert_eq!(format_reading_tooltip(&normal), "罗技无线鼠标: 84% (2.4G)");

        let charging = sample("k1", "狼蛛无线键盘", DeviceKind::Keyboard, Some(62), ChargeState::Charging, false);
        assert_eq!(format_reading_tooltip(&charging), "狼蛛无线键盘: 62% 充电中 (2.4G)");

        let asleep = sample("m2", "副鼠标", DeviceKind::Mouse, Some(74), ChargeState::Discharging, true);
        assert_eq!(format_reading_tooltip(&asleep), "副鼠标: 74% 休眠 (2.4G)");
    }

    #[test]
    fn plan_tray_icons_handles_empty_single_and_split_modes() {
        let split_cfg = AppConfig {
            split_tray_icons: true,
            low_battery_threshold: 20,
            ..AppConfig::default()
        };
        let empty = plan_tray_icons(&[], &split_cfg);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].slot, TraySlot::Primary);
        assert_eq!(empty[0].tooltip, EMPTY_TOOLTIP);
        assert!(!empty[0].low_battery);

        let readings = vec![
            sample("m-sleep", "睡鼠", DeviceKind::Mouse, Some(5), ChargeState::Discharging, true),
            sample("m-awake", "醒鼠", DeviceKind::Mouse, Some(18), ChargeState::Discharging, false),
            sample("k1", "键盘", DeviceKind::Keyboard, Some(80), ChargeState::Charging, false),
            sample("h1", "耳机", DeviceKind::Headset, Some(15), ChargeState::Discharging, false),
        ];

        let split = plan_tray_icons(&readings, &split_cfg);
        assert_eq!(split.len(), 2);
        assert_eq!(split[0].slot, TraySlot::Mouse);
        assert_eq!(split[0].percent, Some(18));
        assert!(split[0].low_battery);
        assert!(split[0].tooltip.contains("醒鼠: 18%"));
        assert!(split[0].tooltip.contains("耳机: 15%"));
        assert_eq!(split[1].slot, TraySlot::Keyboard);
        assert_eq!(split[1].percent, Some(80));
        assert!(!split[1].low_battery);
        assert!(!split[1].tooltip.contains("耳机"));

        let single_cfg = AppConfig {
            split_tray_icons: false,
            ..split_cfg.clone()
        };
        let single = plan_tray_icons(&readings, &single_cfg);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].slot, TraySlot::Primary);
        assert_eq!(single[0].percent, Some(15));
        assert!(single[0].low_battery);
        assert!(single[0].tooltip.contains("耳机: 15%"));
        assert!(single[0].tooltip.contains("键盘: 80% 充电中"));

        let only_headset = vec![sample(
            "h1",
            "耳机",
            DeviceKind::Headset,
            Some(55),
            ChargeState::Discharging,
            false,
        )];
        let fallback = plan_tray_icons(&only_headset, &split_cfg);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].slot, TraySlot::Primary);
        assert_eq!(fallback[0].kind, Some(DeviceKind::Headset));
    }

    #[test]
    fn tooltip_truncation_respects_utf16_limit_without_splitting_surrogates() {
        let long_name = "超长无线外设名称🔋".repeat(20);
        let readings = vec![sample(
            "m1",
            &long_name,
            DeviceKind::Mouse,
            Some(99),
            ChargeState::Discharging,
            false,
        )];
        let icons = plan_tray_icons(&readings, &AppConfig::default());
        let units = icons[0].tooltip.encode_utf16().count();
        assert!(units < 127, "utf16 units={units}");
        assert!(icons[0].tooltip.ends_with('…'));
    }

    #[test]
    fn low_battery_flag_clears_when_asleep_charging_or_full() {
        let cfg = AppConfig {
            low_battery_threshold: 20,
            ..AppConfig::default()
        };
        for (charge, asleep, expected) in [
            (ChargeState::Discharging, false, true),
            (ChargeState::Unknown, false, true),
            (ChargeState::Charging, false, false),
            (ChargeState::Full, false, false),
            (ChargeState::Discharging, true, false),
        ] {
            let readings = vec![sample("m1", "鼠", DeviceKind::Mouse, Some(20), charge, asleep)];
            let icons = plan_tray_icons(&readings, &cfg);
            assert_eq!(icons[0].low_battery, expected, "charge={charge:?} asleep={asleep}");
        }
    }

    #[test]
    fn device_links_merge_usb_and_bt_and_break_cycles_deterministically() {
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "pad-bt".into(),
            DeviceOverride {
                link_to: Some("pad-usb".into()),
                ..Default::default()
            },
        );
        overrides.insert(
            "pad-usb".into(),
            DeviceOverride {
                alias: Some("主力 DualSense".into()),
                ..Default::default()
            },
        );

        let mut bt = sample("pad-bt", "Sony BT", DeviceKind::Gamepad, Some(70), ChargeState::Discharging, false);
        bt.connection = ConnectionKind::Bluetooth;
        let mut usb = sample("pad-usb", "Sony USB", DeviceKind::Gamepad, Some(75), ChargeState::Charging, false);
        usb.connection = ConnectionKind::WiredUsb;

        // Both connected: WiredUsb wins under canonical ID.
        let both = apply_device_overrides(&[bt.clone(), usb.clone()], &overrides);
        assert_eq!(both.len(), 1);
        assert_eq!(both[0].device_id, "pad-usb");
        assert_eq!(both[0].display_name, "主力 DualSense");
        assert_eq!(both[0].connection, ConnectionKind::WiredUsb);
        assert_eq!(both[0].percent, Some(75));

        // Only BT connected: still mapped to canonical USB ID and alias.
        let bt_only = apply_device_overrides(std::slice::from_ref(&bt), &overrides);
        assert_eq!(bt_only.len(), 1);
        assert_eq!(bt_only[0].device_id, "pad-usb");
        assert_eq!(bt_only[0].display_name, "主力 DualSense");
        assert_eq!(bt_only[0].connection, ConnectionKind::Bluetooth);

        // USB asleep, BT live: live BT reading wins under canonical USB ID.
        let mut usb_asleep = usb;
        usb_asleep.asleep = true;
        let fallback = apply_device_links(&[usb_asleep, bt.clone()], &overrides);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].device_id, "pad-usb");
        assert_eq!(fallback[0].percent, Some(70));
        assert!(!fallback[0].asleep);

        // Cycle A <-> B breaks deterministically to the smallest ID ("a").
        let mut cycle = BTreeMap::new();
        cycle.insert("a".into(), DeviceOverride { link_to: Some("b".into()), ..Default::default() });
        cycle.insert("b".into(), DeviceOverride { link_to: Some("a".into()), ..Default::default() });
        let a = sample("a", "A", DeviceKind::Gamepad, Some(50), ChargeState::Unknown, false);
        let b = sample("b", "B", DeviceKind::Gamepad, Some(60), ChargeState::Discharging, false);
        let merged = apply_device_links(&[b, a], &cycle);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].device_id, "a");
        assert_eq!(merged[0].percent, Some(60));
        // Idempotent when applied again.
        assert_eq!(apply_device_links(&merged, &cycle), merged);
    }
}
