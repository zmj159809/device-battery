pub mod aula_keyboard;
pub mod aula_sonix;
pub mod logitech_hidpp;
pub mod scheduler;
pub mod std_hid_battery;
pub mod win_bluetooth;

use core_model::BatteryReading;

/// Contract implemented by each hardware protocol adapter.
pub trait BatteryProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn poll(&mut self) -> Vec<BatteryReading>;
}

/// Build the default lean provider stack prioritizing Logitech HID++, AULA `3554:FA09`,
/// extended AULA Sonix/HFD families, standard HID battery, and native Windows Bluetooth PnP.
pub fn default_providers() -> Vec<Box<dyn BatteryProvider>> {
    vec![
        Box::new(logitech_hidpp::LogitechHidppProvider::new()),
        Box::new(aula_keyboard::AulaKeyboardProvider::new()),
        Box::new(aula_sonix::AulaSonixProvider::new()),
        Box::new(std_hid_battery::StdHidBatteryProvider::new()),
        Box::new(win_bluetooth::WinBluetoothProvider::new()),
    ]
}
