use core_model::BatteryReading;

/// Contract implemented by each hardware protocol adapter.
pub trait BatteryProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn poll(&mut self) -> Vec<BatteryReading>;
}
