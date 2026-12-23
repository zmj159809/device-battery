use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub mod alerts;
pub mod config;
pub mod history;
pub mod projection;

pub use alerts::{AlertTracker, BatteryAlert, BatteryAlertKind};
pub use config::{
    DEFAULT_BAR_MAX_ROWS, DEFAULT_RING_MAX_ROWS, MAX_POPUP_HEIGHT, MAX_POPUP_MAX_ROWS,
    MAX_POPUP_WIDTH, MIN_POPUP_HEIGHT, MIN_POPUP_MAX_ROWS, MIN_POPUP_WIDTH, default_config_path,
    load_config_from, load_config_or_default, save_config_to,
};
pub use history::{
    HISTORY_RETENTION_SECS, HistorySample, HistoryStore, MAX_HISTORY_INTERVAL_SECS,
    MAX_HISTORY_SAMPLES, MIN_HISTORY_INTERVAL_SECS, append_history_samples, default_history_path,
    load_history_from, save_history_to,
};
pub use projection::{
    TrayCommand, TrayIconSpec, TraySlot, apply_device_links, apply_device_overrides,
    format_reading_tooltip, plan_tray_icons,
};

/// Canonical public repository URL for this project.
pub const REPO_URL: &str = "https://github.com/zmj159809/device-battery";

/// Errors produced by `core-model` configuration persistence and validation.
#[derive(Debug, thiserror::Error)]
pub enum CoreModelError {
    #[error("config path has no file name: {path}")]
    InvalidConfigPath { path: PathBuf },
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse config TOML from {path}: {source}")]
    TomlDeserialize {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },
    #[error("failed to serialize config TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
}

/// Category of a tracked peripheral device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Headset,
    Gamepad,
    Other,
}

/// Transport channel through which the battery reading was acquired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    Receiver24G,
    WiredUsb,
    Bluetooth,
    Unknown,
}

/// Current power/charging state of a peripheral.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeState {
    Discharging,
    Charging,
    Full,
    Unknown,
}

/// Normalized battery reading produced by a device provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryReading {
    pub device_id: String,
    pub display_name: String,
    pub kind: DeviceKind,
    pub connection: ConnectionKind,
    /// Battery percentage (0..=100), `None` when device is asleep or unreadable.
    pub percent: Option<u8>,
    pub charge_state: ChargeState,
    pub voltage_mv: Option<u16>,
    pub asleep: bool,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub provider: String,
    /// Unix timestamp in seconds when this reading was confirmed live.
    pub confirmed_at_unix: u64,
}

/// Visual layout for the main tray popup panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PopupLayout {
    #[default]
    Ring,
    Bar,
}

/// Visual skin preset for the device battery popup display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PopupSkin {
    #[default]
    Classic,
    Gauge,
    Matrix,
    Telemetry,
    Soft,
}

impl PopupSkin {
    pub const ALL: [Self; 5] = [
        Self::Classic,
        Self::Gauge,
        Self::Matrix,
        Self::Telemetry,
        Self::Soft,
    ];
}

/// Application theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// Tray icon display style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrayIconStyle {
    #[default]
    Number,
    IconAndNumber,
    IconOnly,
}

/// Per-device user overrides (alias, visibility, ordering, optional cross-connection link).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DeviceOverride {
    pub alias: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    pub sort_order: Option<i32>,
    /// Optional target `device_id` to merge this entry into (e.g., linking BT and USB identities).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_to: Option<String>,
}

/// Lean application configuration persisted locally as TOML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub layout: PopupLayout,
    #[serde(default)]
    pub skin: PopupSkin,
    #[serde(default)]
    pub tray_style: TrayIconStyle,
    /// Show separate tray icons per primary device (e.g., mouse + keyboard).
    #[serde(default = "default_true")]
    pub split_tray_icons: bool,
    #[serde(default = "default_poll_interval_secs")]
    pub poll_interval_secs: u64,
    /// Minimum interval between persisted battery history samples (default 60s = 1 minute).
    #[serde(default = "default_history_interval_secs")]
    pub history_interval_secs: u64,
    #[serde(default = "default_low_battery_threshold")]
    pub low_battery_threshold: u8,
    /// Optional battery-health charge limit reminder: 0 (off), 80, 85, or 90.
    #[serde(default)]
    pub charge_guard_percent: u8,
    /// Optional manually resized popup width in logical pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup_width: Option<u32>,
    /// Optional manually resized popup height in logical pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup_height: Option<u32>,
    /// Maximum auto-expanding card rows in Ring layout before vertical scrolling kicks in.
    #[serde(default = "default_ring_max_rows")]
    pub ring_max_rows: u8,
    /// Maximum auto-expanding card rows in Bar layout before vertical scrolling kicks in.
    #[serde(default = "default_bar_max_rows")]
    pub bar_max_rows: u8,
    #[serde(default)]
    pub launch_at_startup: bool,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub devices: std::collections::BTreeMap<String, DeviceOverride>,
}

fn default_true() -> bool {
    true
}

fn default_poll_interval_secs() -> u64 {
    60
}

fn default_history_interval_secs() -> u64 {
    60
}

fn default_low_battery_threshold() -> u8 {
    20
}

fn default_ring_max_rows() -> u8 {
    DEFAULT_RING_MAX_ROWS
}

fn default_bar_max_rows() -> u8 {
    DEFAULT_BAR_MAX_ROWS
}

fn default_language() -> String {
    "zh-CN".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            layout: PopupLayout::Ring,
            skin: PopupSkin::Classic,
            tray_style: TrayIconStyle::Number,
            split_tray_icons: true,
            poll_interval_secs: default_poll_interval_secs(),
            history_interval_secs: default_history_interval_secs(),
            low_battery_threshold: default_low_battery_threshold(),
            charge_guard_percent: 0,
            popup_width: None,
            popup_height: None,
            ring_max_rows: DEFAULT_RING_MAX_ROWS,
            bar_max_rows: DEFAULT_BAR_MAX_ROWS,
            launch_at_startup: false,
            language: default_language(),
            devices: std::collections::BTreeMap::new(),
        }
    }
}
