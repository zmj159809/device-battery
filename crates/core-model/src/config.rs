use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::{
    AppConfig, CoreModelError, DeviceOverride, MAX_HISTORY_INTERVAL_SECS,
    MIN_HISTORY_INTERVAL_SECS,
};

const MIN_POLL_INTERVAL_SECS: u64 = 10;
const MAX_POLL_INTERVAL_SECS: u64 = 3600;
const MIN_LOW_BATTERY_THRESHOLD: u8 = 5;
const MAX_LOW_BATTERY_THRESHOLD: u8 = 40;
/// Minimum allowed popup width in logical pixels.
pub const MIN_POPUP_WIDTH: u32 = 240;
/// Maximum allowed popup width in logical pixels.
pub const MAX_POPUP_WIDTH: u32 = 1280;
/// Minimum allowed popup height in logical pixels.
pub const MIN_POPUP_HEIGHT: u32 = 160;
/// Maximum allowed popup height in logical pixels.
pub const MAX_POPUP_HEIGHT: u32 = 960;
/// Minimum configurable auto-expand row cap for popup layouts.
pub const MIN_POPUP_MAX_ROWS: u8 = 1;
/// Maximum configurable auto-expand row cap for popup layouts.
pub const MAX_POPUP_MAX_ROWS: u8 = 6;
/// Default maximum auto-expanding rows for Ring layout.
pub const DEFAULT_RING_MAX_ROWS: u8 = 2;
/// Default maximum auto-expanding rows for Bar layout.
pub const DEFAULT_BAR_MAX_ROWS: u8 = 4;

impl AppConfig {
    /// Returns a copy with numeric bounds clamped, `charge_guard_percent` snapped
    /// to `{0, 80, 85, 90}`, and empty device aliases normalized to `None`.
    pub fn sanitized(&self) -> AppConfig {
        let devices = self
            .devices
            .iter()
            .map(|(id, ov)| {
                let alias = ov
                    .alias
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let link_to = ov
                    .link_to
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != id.as_str())
                    .map(ToOwned::to_owned);
                (
                    id.clone(),
                    DeviceOverride {
                        alias,
                        hidden: ov.hidden,
                        sort_order: ov.sort_order,
                        link_to,
                    },
                )
            })
            .collect();

        AppConfig {
            theme: self.theme,
            layout: self.layout,
            skin: self.skin,
            tray_style: self.tray_style,
            split_tray_icons: self.split_tray_icons,
            poll_interval_secs: self
                .poll_interval_secs
                .clamp(MIN_POLL_INTERVAL_SECS, MAX_POLL_INTERVAL_SECS),
            history_interval_secs: self
                .history_interval_secs
                .clamp(MIN_HISTORY_INTERVAL_SECS, MAX_HISTORY_INTERVAL_SECS),
            low_battery_threshold: self
                .low_battery_threshold
                .clamp(MIN_LOW_BATTERY_THRESHOLD, MAX_LOW_BATTERY_THRESHOLD),
            charge_guard_percent: sanitize_charge_guard(self.charge_guard_percent),
            popup_width: self
                .popup_width
                .map(|w| w.clamp(MIN_POPUP_WIDTH, MAX_POPUP_WIDTH)),
            popup_height: self
                .popup_height
                .map(|h| h.clamp(MIN_POPUP_HEIGHT, MAX_POPUP_HEIGHT)),
            ring_max_rows: self
                .ring_max_rows
                .clamp(MIN_POPUP_MAX_ROWS, MAX_POPUP_MAX_ROWS),
            bar_max_rows: self
                .bar_max_rows
                .clamp(MIN_POPUP_MAX_ROWS, MAX_POPUP_MAX_ROWS),
            launch_at_startup: self.launch_at_startup,
            language: self.language.clone(),
            devices,
        }
    }
}

fn sanitize_charge_guard(value: u8) -> u8 {
    if value < 80 {
        0
    } else if value <= 82 {
        80
    } else if value <= 87 {
        85
    } else {
        90
    }
}

/// Returns `%APPDATA%\device-battery\config.toml` when `APPDATA` is set and non-empty.
pub fn default_config_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    if appdata.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(appdata)
            .join("device-battery")
            .join("config.toml"),
    )
}

/// Loads and sanitizes TOML config from `path`, returning `AppConfig::default()` when missing.
pub fn load_config_from(path: &Path) -> Result<AppConfig, CoreModelError> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(AppConfig::default()),
        Err(source) => {
            return Err(CoreModelError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let parsed: AppConfig =
        toml::from_str(&raw).map_err(|source| CoreModelError::TomlDeserialize {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
    Ok(parsed.sanitized())
}

/// Loads config from `path`, falling back to defaults plus a warning message on failure.
pub fn load_config_or_default(path: &Path) -> (AppConfig, Option<String>) {
    match load_config_from(path) {
        Ok(cfg) => (cfg, None),
        Err(err) => (AppConfig::default(), Some(err.to_string())),
    }
}

/// Atomically persists a sanitized config TOML to `path` via a sibling `.tmp` file.
pub fn save_config_to(path: &Path, config: &AppConfig) -> Result<(), CoreModelError> {
    let file_name = path
        .file_name()
        .ok_or_else(|| CoreModelError::InvalidConfigPath {
            path: path.to_path_buf(),
        })?;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CoreModelError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let sanitized = config.sanitized();
    let encoded = toml::to_string_pretty(&sanitized)?;

    let mut tmp_name = file_name.to_os_string();
    tmp_name.push(".tmp");
    let tmp_path = path.with_file_name(tmp_name);

    let write_result = (|| -> io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(encoded.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)
    })();

    if let Err(source) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreModelError::Io {
            path: path.to_path_buf(),
            source,
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PopupLayout, PopupSkin, ThemeMode, TrayIconStyle};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "device-battery-core-model-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sanitize_clamps_bounds_snaps_charge_guard_and_trims_aliases() {
        let mut cfg = AppConfig {
            poll_interval_secs: 1,
            low_battery_threshold: 99,
            charge_guard_percent: 79,
            ring_max_rows: 0,
            bar_max_rows: 99,
            ..AppConfig::default()
        };
        cfg.devices.insert(
            "dev-1".into(),
            DeviceOverride {
                alias: Some("  主力鼠标  ".into()),
                hidden: false,
                sort_order: Some(1),
                link_to: Some("  dev-main  ".into()),
            },
        );
        cfg.devices.insert(
            "dev-2".into(),
            DeviceOverride {
                alias: Some("   ".into()),
                hidden: true,
                sort_order: None,
                link_to: Some("dev-2".into()),
            },
        );

        let sanitized = cfg.sanitized();
        assert_eq!(sanitized.poll_interval_secs, 10);
        assert_eq!(sanitized.low_battery_threshold, 40);
        assert_eq!(sanitized.charge_guard_percent, 0);
        assert_eq!(sanitized.ring_max_rows, MIN_POPUP_MAX_ROWS);
        assert_eq!(sanitized.bar_max_rows, MAX_POPUP_MAX_ROWS);
        assert_eq!(
            sanitized.devices["dev-1"].link_to.as_deref(),
            Some("dev-main")
        );
        assert_eq!(sanitized.devices["dev-2"].link_to, None);
        assert_eq!(
            sanitized.devices["dev-1"].alias.as_deref(),
            Some("主力鼠标")
        );
        assert_eq!(sanitized.devices["dev-2"].alias, None);
        assert!(sanitized.devices["dev-2"].hidden);

        let cases = [
            (0, 0),
            (50, 0),
            (79, 0),
            (80, 80),
            (82, 80),
            (83, 85),
            (85, 85),
            (87, 85),
            (88, 90),
            (90, 90),
            (100, 90),
        ];
        for (input, expected) in cases {
            let c = AppConfig {
                poll_interval_secs: 9999,
                low_battery_threshold: 1,
                charge_guard_percent: input,
                ..AppConfig::default()
            }
            .sanitized();
            assert_eq!(c.poll_interval_secs, 3600);
            assert_eq!(c.low_battery_threshold, 5);
            assert_eq!(c.charge_guard_percent, expected, "input={input}");
        }
    }

    #[test]
    fn load_missing_config_returns_default() {
        let dir = TempDir::new("missing");
        let path = dir.path().join("does-not-exist.toml");

        let cfg = load_config_from(&path).expect("missing file should succeed");
        assert_eq!(cfg, AppConfig::default());

        let (fallback, warning) = load_config_or_default(&path);
        assert_eq!(fallback, AppConfig::default());
        assert!(warning.is_none());
    }

    #[test]
    fn save_roundtrip_and_atomic_overwrite() {
        let dir = TempDir::new("roundtrip");
        let path = dir.path().join("nested").join("config.toml");

        let mut cfg = AppConfig {
            theme: ThemeMode::Dark,
            layout: PopupLayout::Bar,
            skin: PopupSkin::Matrix,
            tray_style: TrayIconStyle::IconAndNumber,
            split_tray_icons: false,
            poll_interval_secs: 5,
            history_interval_secs: 120,
            low_battery_threshold: 15,
            charge_guard_percent: 84,
            popup_width: Some(520),
            popup_height: Some(340),
            ring_max_rows: 3,
            bar_max_rows: 5,
            launch_at_startup: true,
            language: "zh-CN".into(),
            devices: Default::default(),
        };
        cfg.devices.insert(
            "mouse-1".into(),
            DeviceOverride {
                alias: Some("  罗技 GPW  ".into()),
                hidden: false,
                sort_order: Some(-1),
                link_to: Some("mouse-wired".into()),
            },
        );

        save_config_to(&path, &cfg).expect("save initial config");
        assert!(!path.with_file_name("config.toml.tmp").exists());

        let loaded = load_config_from(&path).expect("load saved config");
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert_eq!(loaded.layout, PopupLayout::Bar);
        assert_eq!(loaded.skin, PopupSkin::Matrix);
        assert_eq!(loaded.tray_style, TrayIconStyle::IconAndNumber);
        assert!(!loaded.split_tray_icons);
        assert_eq!(loaded.poll_interval_secs, 10);
        assert_eq!(loaded.history_interval_secs, 120);
        assert_eq!(loaded.charge_guard_percent, 85);
        assert_eq!(loaded.popup_width, Some(520));
        assert_eq!(loaded.popup_height, Some(340));
        assert_eq!(loaded.ring_max_rows, 3);
        assert_eq!(loaded.bar_max_rows, 5);
        assert!(loaded.launch_at_startup);
        assert_eq!(loaded.devices["mouse-1"].alias.as_deref(), Some("罗技 GPW"));

        let updated = AppConfig {
            poll_interval_secs: 120,
            charge_guard_percent: 90,
            ..loaded
        };
        save_config_to(&path, &updated).expect("overwrite config");
        assert!(!path.with_file_name("config.toml.tmp").exists());

        let reloaded = load_config_from(&path).expect("reload overwritten config");
        assert_eq!(reloaded.poll_interval_secs, 120);
        assert_eq!(reloaded.charge_guard_percent, 90);
    }

    #[test]
    fn load_invalid_toml_errors_and_or_default_warns() {
        let dir = TempDir::new("invalid");
        let path = dir.path().join("config.toml");
        fs::write(&path, "poll_interval_secs = [not a number").expect("write invalid toml");

        let err = load_config_from(&path).expect_err("invalid toml must fail");
        assert!(matches!(err, CoreModelError::TomlDeserialize { .. }));

        let (cfg, warning) = load_config_or_default(&path);
        assert_eq!(cfg, AppConfig::default());
        assert!(warning.is_some());
    }

    #[test]
    fn save_rejects_path_without_file_name() {
        let err = save_config_to(Path::new(""), &AppConfig::default())
            .expect_err("empty path must fail");
        assert!(matches!(err, CoreModelError::InvalidConfigPath { .. }));
    }

    #[test]
    fn load_legacy_config_without_skin_defaults_to_classic() {
        let dir = TempDir::new("legacy-no-skin");
        let path = dir.path().join("config.toml");
        let legacy = r#"
theme = "dark"
layout = "bar"
tray_style = "number"
split_tray_icons = true
poll_interval_secs = 60
low_battery_threshold = 20
"#;
        fs::write(&path, legacy).expect("write legacy config");

        let loaded = load_config_from(&path).expect("legacy config should load");
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert_eq!(loaded.layout, PopupLayout::Bar);
        assert_eq!(loaded.skin, PopupSkin::Classic);
        assert_eq!(loaded.popup_width, None);
        assert_eq!(loaded.popup_height, None);
        assert_eq!(loaded.ring_max_rows, DEFAULT_RING_MAX_ROWS);
        assert_eq!(loaded.bar_max_rows, DEFAULT_BAR_MAX_ROWS);
    }
}
