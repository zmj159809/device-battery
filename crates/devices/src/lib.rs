pub mod aula_keyboard;
pub mod logitech_hidpp;
pub mod scheduler;
pub mod win_bluetooth;

use core_model::BatteryReading;

/// Contract implemented by each hardware protocol adapter.
pub trait BatteryProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn poll(&mut self) -> Vec<BatteryReading>;
}

/// Build the default lean provider stack prioritizing Logitech HID++, AULA `3554:FA09`,
/// and native Windows Bluetooth PnP battery reporting.
pub fn default_providers() -> Vec<Box<dyn BatteryProvider>> {
    vec![
        Box::new(logitech_hidpp::LogitechHidppProvider::new()),
        Box::new(aula_keyboard::AulaKeyboardProvider::new()),
        Box::new(win_bluetooth::WinBluetoothProvider::new()),
    ]
}
