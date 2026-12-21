//! Polling scheduler with sleep preservation, dedup, and wakeup handle.

use crate::BatteryProvider;
use core_model::BatteryReading;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Aggregates readings from multiple providers while preserving the last confirmed battery
/// percentage whenever a wireless peripheral enters sleep mode.
pub struct BatteryScheduler {
    providers: Vec<Box<dyn BatteryProvider>>,
    last_known: HashMap<String, BatteryReading>,
}

impl BatteryScheduler {
    pub fn new(providers: Vec<Box<dyn BatteryProvider>>) -> Self {
        Self {
            providers,
            last_known: HashMap::new(),
        }
    }

    /// Execute one full poll across all providers and merge with sleep-preservation cache.
    pub fn poll_once(&mut self) -> Vec<BatteryReading> {
        let mut fresh = Vec::new();
        for provider in &mut self.providers {
            fresh.extend(provider.poll());
        }

        let mut merged = Vec::with_capacity(fresh.len());
        for reading in fresh {
            let resolved = if reading.percent.is_some() && !reading.asleep {
                self.last_known.insert(reading.device_id.clone(), reading.clone());
                reading
            } else if let Some(prev) = self.last_known.get(&reading.device_id) {
                BatteryReading {
                    display_name: if reading.display_name.is_empty() {
                        prev.display_name.clone()
                    } else {
                        reading.display_name
                    },
                    percent: prev.percent,
                    charge_state: prev.charge_state,
                    voltage_mv: prev.voltage_mv,
                    asleep: true,
                    confirmed_at_unix: prev.confirmed_at_unix,
                    ..reading
                }
            } else {
                reading
            };
            merged.push(resolved);
        }

        merged.sort_by(|a, b| a.display_name.cmp(&b.display_name).then(a.device_id.cmp(&b.device_id)));
        merged
    }

    pub fn last_known(&self) -> &HashMap<String, BatteryReading> {
        &self.last_known
    }
}

/// Control handle for waking or stopping a background polling thread.
#[derive(Clone)]
pub struct SchedulerControl {
    shared: Arc<(Mutex<ControlState>, Condvar)>,
}

#[derive(Default)]
struct ControlState {
    stop: bool,
    wake: bool,
}

impl SchedulerControl {
    pub fn new() -> Self {
        Self {
            shared: Arc::new((Mutex::new(ControlState::default()), Condvar::new())),
        }
    }

    pub fn trigger_refresh(&self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.wake = true;
            cvar.notify_all();
        }
    }

    pub fn stop(&self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.stop = true;
            cvar.notify_all();
        }
    }

    fn wait_timeout(&self, dur: Duration) -> bool {
        let (lock, cvar) = &*self.shared;
        let Ok(mut st) = lock.lock() else {
            return true;
        };
        if !st.stop && !st.wake {
            if let Ok((next, _)) = cvar.wait_timeout(st, dur) {
                st = next;
            } else {
                return true;
            }
        }
        st.wake = false;
        st.stop
    }
}

impl Default for SchedulerControl {
    fn default() -> Self {
        Self::new()
    }
}

/// Spawn a background polling loop that invokes `on_update` after each poll cycle.
pub fn spawn_polling_loop<F>(
    mut scheduler: BatteryScheduler,
    interval: Duration,
    control: SchedulerControl,
    mut on_update: F,
) -> JoinHandle<()>
where
    F: FnMut(Vec<BatteryReading>) + Send + 'static,
{
    thread::Builder::new()
        .name("device-battery-poller".into())
        .spawn(move || loop {
            let readings = scheduler.poll_once();
            on_update(readings);
            if control.wait_timeout(interval) {
                break;
            }
        })
        .expect("spawn battery polling thread")
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::{ChargeState, ConnectionKind, DeviceKind};

    struct ScriptedProvider {
        steps: Vec<Vec<BatteryReading>>,
        idx: usize,
    }

    impl BatteryProvider for ScriptedProvider {
        fn id(&self) -> &'static str {
            "scripted"
        }

        fn poll(&mut self) -> Vec<BatteryReading> {
            let out = self.steps.get(self.idx).cloned().unwrap_or_default();
            self.idx += 1;
            out
        }
    }

    #[test]
    fn preserves_last_confirmed_percent_when_device_sleeps() {
        let awake = BatteryReading {
            device_id: "kb-1".into(),
            display_name: "狼蛛键盘".into(),
            kind: DeviceKind::Keyboard,
            connection: ConnectionKind::Receiver24G,
            percent: Some(74),
            charge_state: ChargeState::Discharging,
            voltage_mv: None,
            asleep: false,
            vendor_id: Some(0x3554),
            product_id: Some(0xFA09),
            provider: "aula_by_fa09".into(),
            confirmed_at_unix: 1000,
        };
        let asleep = BatteryReading {
            percent: None,
            charge_state: ChargeState::Unknown,
            asleep: true,
            confirmed_at_unix: 0,
            ..awake.clone()
        };

        let mut sched = BatteryScheduler::new(vec![Box::new(ScriptedProvider {
            steps: vec![vec![awake], vec![asleep]],
            idx: 0,
        })]);

        let r1 = sched.poll_once();
        assert_eq!(r1[0].percent, Some(74));
        assert!(!r1[0].asleep);

        let r2 = sched.poll_once();
        assert_eq!(r2[0].percent, Some(74));
        assert!(r2[0].asleep);
        assert_eq!(r2[0].confirmed_at_unix, 1000);
    }
}
