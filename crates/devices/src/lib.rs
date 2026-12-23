pub mod aula_keyboard;
pub mod aula_sonix;
pub mod logitech_hidpp;
mod peripheral_hid;
pub mod scheduler;
pub mod std_hid_battery;
pub mod win_bluetooth;

use core_model::BatteryReading;

/// Contract implemented by each hardware protocol adapter.
pub trait BatteryProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn poll(&mut self) -> Vec<BatteryReading>;

    fn poll_with_control(&mut self, _control: &scheduler::SchedulerControl) -> Vec<BatteryReading> {
        self.poll()
    }
}

pub fn redact_identifier(raw: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in raw.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("id:{hash:016x}")
}

pub fn default_providers() -> Vec<Box<dyn BatteryProvider>> {
    vec![
        Box::new(logitech_hidpp::LogitechHidppProvider::new()),
        Box::new(aula_keyboard::AulaKeyboardProvider::new()),
        Box::new(aula_sonix::AulaSonixProvider::new()),
        Box::new(peripheral_hid::PeripheralHid),
    ]
}
