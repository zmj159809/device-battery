use std::collections::BTreeSet;

use crate::projection::is_low_battery;
use crate::{AppConfig, BatteryReading, ChargeState};

const ALERT_HYSTERESIS_PERCENT: u8 = 5;

/// Notification category emitted when a battery crosses a configured threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryAlertKind {
    LowBattery { threshold: u8 },
    ChargeGuard { limit: u8 },
}

/// Ready-to-display battery alert emitted by [`AlertTracker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryAlert {
    pub device_id: String,
    pub display_name: String,
    pub percent: u8,
    pub kind: BatteryAlertKind,
}

impl BatteryAlert {
    /// Returns a concise Chinese notification title.
    pub fn title(&self) -> String {
        match self.kind {
            BatteryAlertKind::LowBattery { .. } => format!("{} 电量偏低", self.display_name),
            BatteryAlertKind::ChargeGuard { .. } => {
                format!("{} 已达充电保护阈值", self.display_name)
            }
        }
    }

    /// Returns a concise Chinese notification body.
    pub fn body(&self) -> String {
        match self.kind {
            BatteryAlertKind::LowBattery { threshold } => {
                format!(
                    "当前电量 {}%（提醒阈值 {}%），请及时充电。",
                    self.percent, threshold
                )
            }
            BatteryAlertKind::ChargeGuard { limit } => {
                format!(
                    "当前电量 {}%（保护上限 {}%），可拔掉充电线以保护电池。",
                    self.percent, limit
                )
            }
        }
    }
}

/// Deduplicates threshold notifications with a 5% hysteresis band.
#[derive(Debug, Default)]
pub struct AlertTracker {
    low_battery_fired: BTreeSet<String>,
    charge_guard_fired: BTreeSet<String>,
}

impl AlertTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates live readings against `config` and returns newly triggered alerts.
    pub fn evaluate(&mut self, readings: &[BatteryReading], config: &AppConfig) -> Vec<BatteryAlert> {
        let mut alerts = Vec::new();
        let low_threshold = config.low_battery_threshold;
        let charge_limit = config.charge_guard_percent;

        for reading in readings {
            if reading.asleep {
                continue;
            }
            let Some(percent) = reading.percent else {
                continue;
            };

            let low_reset = matches!(reading.charge_state, ChargeState::Charging | ChargeState::Full)
                || percent >= low_threshold.saturating_add(ALERT_HYSTERESIS_PERCENT);
            if low_reset {
                self.low_battery_fired.remove(&reading.device_id);
            } else if is_low_battery(reading, low_threshold)
                && self.low_battery_fired.insert(reading.device_id.clone())
            {
                alerts.push(BatteryAlert {
                    device_id: reading.device_id.clone(),
                    display_name: reading.display_name.clone(),
                    percent,
                    kind: BatteryAlertKind::LowBattery {
                        threshold: low_threshold,
                    },
                });
            }

            let guard_reset = charge_limit == 0
                || matches!(reading.charge_state, ChargeState::Discharging | ChargeState::Full)
                || percent <= charge_limit.saturating_sub(ALERT_HYSTERESIS_PERCENT);
            if guard_reset {
                self.charge_guard_fired.remove(&reading.device_id);
            } else if reading.charge_state == ChargeState::Charging
                && percent >= charge_limit
                && self.charge_guard_fired.insert(reading.device_id.clone())
            {
                alerts.push(BatteryAlert {
                    device_id: reading.device_id.clone(),
                    display_name: reading.display_name.clone(),
                    percent,
                    kind: BatteryAlertKind::ChargeGuard {
                        limit: charge_limit,
                    },
                });
            }
        }

        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConnectionKind, DeviceKind};

    fn reading(id: &str, percent: Option<u8>, charge_state: ChargeState, asleep: bool) -> BatteryReading {
        BatteryReading {
            device_id: id.into(),
            display_name: "测试鼠标".into(),
            kind: DeviceKind::Mouse,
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
    fn low_battery_fires_once_dedups_and_resets_with_hysteresis_or_charging() {
        let cfg = AppConfig {
            low_battery_threshold: 20,
            ..AppConfig::default()
        };
        let mut tracker = AlertTracker::new();

        // Fires at threshold.
        let first = tracker.evaluate(&[reading("m1", Some(20), ChargeState::Discharging, false)], &cfg);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, BatteryAlertKind::LowBattery { threshold: 20 });
        assert!(first[0].title().contains("测试鼠标"));
        assert!(first[0].body().contains("20%"));

        // Dedup while staying below reset band (20 + 5 = 25).
        assert!(tracker.evaluate(&[reading("m1", Some(18), ChargeState::Discharging, false)], &cfg).is_empty());
        assert!(tracker.evaluate(&[reading("m1", Some(24), ChargeState::Discharging, false)], &cfg).is_empty());

        // Resets at 25% and fires again on drop.
        assert!(tracker.evaluate(&[reading("m1", Some(25), ChargeState::Discharging, false)], &cfg).is_empty());
        let second = tracker.evaluate(&[reading("m1", Some(19), ChargeState::Discharging, false)], &cfg);
        assert_eq!(second.len(), 1);

        // Resets when charging starts.
        assert!(tracker.evaluate(&[reading("m1", Some(19), ChargeState::Charging, false)], &cfg).is_empty());
        let third = tracker.evaluate(&[reading("m1", Some(19), ChargeState::Discharging, false)], &cfg);
        assert_eq!(third.len(), 1);
    }

    #[test]
    fn charge_guard_fires_once_dedups_and_resets_with_hysteresis_disable_or_unplug() {
        let cfg = AppConfig {
            charge_guard_percent: 80,
            ..AppConfig::default()
        };
        let mut tracker = AlertTracker::new();

        assert!(tracker.evaluate(&[reading("k1", Some(79), ChargeState::Charging, false)], &cfg).is_empty());

        let first = tracker.evaluate(&[reading("k1", Some(80), ChargeState::Charging, false)], &cfg);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, BatteryAlertKind::ChargeGuard { limit: 80 });
        assert!(first[0].title().contains("充电保护"));
        assert!(first[0].body().contains("80%"));

        // Dedup inside hysteresis band (80 - 5 = 75).
        assert!(tracker.evaluate(&[reading("k1", Some(82), ChargeState::Charging, false)], &cfg).is_empty());
        assert!(tracker.evaluate(&[reading("k1", Some(76), ChargeState::Charging, false)], &cfg).is_empty());

        // Resets at 75%.
        assert!(tracker.evaluate(&[reading("k1", Some(75), ChargeState::Charging, false)], &cfg).is_empty());
        assert_eq!(
            tracker.evaluate(&[reading("k1", Some(81), ChargeState::Charging, false)], &cfg).len(),
            1
        );

        // Resets when unplugged.
        assert!(tracker.evaluate(&[reading("k1", Some(81), ChargeState::Discharging, false)], &cfg).is_empty());
        assert_eq!(
            tracker.evaluate(&[reading("k1", Some(81), ChargeState::Charging, false)], &cfg).len(),
            1
        );

        // Resets when disabled.
        let disabled = AppConfig {
            charge_guard_percent: 0,
            ..AppConfig::default()
        };
        assert!(tracker.evaluate(&[reading("k1", Some(90), ChargeState::Charging, false)], &disabled).is_empty());
        assert_eq!(
            tracker.evaluate(&[reading("k1", Some(90), ChargeState::Charging, false)], &cfg).len(),
            1
        );
    }

    #[test]
    fn skips_asleep_and_unknown_percent_readings() {
        let cfg = AppConfig {
            low_battery_threshold: 20,
            charge_guard_percent: 80,
            ..AppConfig::default()
        };
        let mut tracker = AlertTracker::new();

        assert!(tracker.evaluate(&[reading("m1", Some(5), ChargeState::Discharging, true)], &cfg).is_empty());
        assert!(tracker.evaluate(&[reading("m1", None, ChargeState::Discharging, false)], &cfg).is_empty());
        assert!(tracker.evaluate(&[reading("k1", Some(95), ChargeState::Charging, true)], &cfg).is_empty());
        assert!(tracker.evaluate(&[reading("k1", None, ChargeState::Charging, false)], &cfg).is_empty());
    }

    #[test]
    fn unknown_charge_state_does_not_reset_charge_guard_or_low_battery() {
        let cfg = AppConfig {
            low_battery_threshold: 20,
            charge_guard_percent: 80,
            ..AppConfig::default()
        };
        let mut tracker = AlertTracker::new();

        // High battery with Unknown charge state must never trigger ChargeGuard initially.
        assert!(
            tracker
                .evaluate(&[reading("vgn-hi", Some(95), ChargeState::Unknown, false)], &cfg)
                .is_empty()
        );
        // Once it actually starts Charging at high battery, ChargeGuard must still fire.
        assert_eq!(
            tracker
                .evaluate(&[reading("vgn-hi", Some(95), ChargeState::Charging, false)], &cfg)
                .len(),
            1
        );

        // ChargeGuard fires once, stays suppressed through Unknown, and resets only on Discharging/Full/hysteresis.
        assert_eq!(
            tracker
                .evaluate(&[reading("hx-1", Some(82), ChargeState::Charging, false)], &cfg)
                .len(),
            1
        );
        assert!(
            tracker
                .evaluate(&[reading("hx-1", Some(82), ChargeState::Unknown, false)], &cfg)
                .is_empty()
        );
        assert!(
            tracker
                .evaluate(&[reading("hx-1", Some(83), ChargeState::Charging, false)], &cfg)
                .is_empty()
        );
        // Hysteresis drop still resets even when charge state is Unknown.
        assert!(
            tracker
                .evaluate(&[reading("hx-1", Some(75), ChargeState::Unknown, false)], &cfg)
                .is_empty()
        );
        assert_eq!(
            tracker
                .evaluate(&[reading("hx-1", Some(80), ChargeState::Charging, false)], &cfg)
                .len(),
            1
        );
        // Full also resets as before.
        assert!(
            tracker
                .evaluate(&[reading("hx-1", Some(100), ChargeState::Full, false)], &cfg)
                .is_empty()
        );
        assert_eq!(
            tracker
                .evaluate(&[reading("hx-1", Some(85), ChargeState::Charging, false)], &cfg)
                .len(),
            1
        );

        // LowBattery fires once and stays suppressed through Unknown.
        assert_eq!(
            tracker
                .evaluate(&[reading("vgn-1", Some(18), ChargeState::Unknown, false)], &cfg)
                .len(),
            1
        );
        assert!(
            tracker
                .evaluate(&[reading("vgn-1", Some(15), ChargeState::Unknown, false)], &cfg)
                .is_empty()
        );
    }
}
