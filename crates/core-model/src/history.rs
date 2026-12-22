//! Lightweight append-only battery history persistence (`history.jsonl`).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{BatteryReading, ChargeState, CoreModelError, DeviceKind};

/// Minimum allowed history recording interval in seconds.
pub const MIN_HISTORY_INTERVAL_SECS: u64 = 10;
/// Maximum allowed history recording interval in seconds.
pub const MAX_HISTORY_INTERVAL_SECS: u64 = 3600;
/// Retention window (7 days) kept when loading or compacting history.
pub const HISTORY_RETENTION_SECS: u64 = 7 * 24 * 60 * 60;
/// Upper bound on in-memory and on-disk history samples (7 days at 1-min cadence).
pub const MAX_HISTORY_SAMPLES: usize = 10_080;

const CLOCK_BACKWARD_RESET_SECS: u64 = 300;

/// Single persisted battery percentage data point for one peripheral.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySample {
    pub timestamp_unix: u64,
    pub device_id: String,
    pub display_name: String,
    pub kind: DeviceKind,
    pub percent: u8,
    pub charge_state: ChargeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voltage_mv: Option<u16>,
}

/// In-memory battery history ring with per-device interval gating.
#[derive(Debug, Clone, Default)]
pub struct HistoryStore {
    samples: Vec<HistorySample>,
    last_by_device: BTreeMap<String, u64>,
}

impl HistoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_samples(mut samples: Vec<HistorySample>) -> Self {
        samples.sort_by_key(|s| s.timestamp_unix);
        let mut store = Self {
            samples,
            last_by_device: BTreeMap::new(),
        };
        store.enforce_sample_cap();
        store.rebuild_last_index();
        store
    }

    pub fn samples(&self) -> &[HistorySample] {
        &self.samples
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.last_by_device.clear();
    }

    /// Appends samples for awake devices with a valid percentage whose per-device
    /// interval has elapsed. Returns the newly recorded samples for incremental disk append.
    pub fn record_readings(
        &mut self,
        readings: &[BatteryReading],
        now_unix: u64,
        interval_secs: u64,
    ) -> Vec<HistorySample> {
        let interval = interval_secs.clamp(MIN_HISTORY_INTERVAL_SECS, MAX_HISTORY_INTERVAL_SECS);
        let mut recorded = Vec::new();

        for reading in readings {
            if reading.asleep {
                continue;
            }
            let Some(percent) = reading.percent else {
                continue;
            };
            let should_record = match self.last_by_device.get(&reading.device_id).copied() {
                None => true,
                Some(last_ts) if now_unix >= last_ts => {
                    now_unix.saturating_sub(last_ts) >= interval
                }
                Some(last_ts) => last_ts.saturating_sub(now_unix) > CLOCK_BACKWARD_RESET_SECS,
            };
            if !should_record {
                continue;
            }

            let sample = HistorySample {
                timestamp_unix: now_unix,
                device_id: reading.device_id.clone(),
                display_name: reading.display_name.clone(),
                kind: reading.kind,
                percent: percent.min(100),
                charge_state: reading.charge_state,
                voltage_mv: reading.voltage_mv,
            };
            self.last_by_device
                .insert(sample.device_id.clone(), now_unix);
            self.samples.push(sample.clone());
            recorded.push(sample);
        }

        if !recorded.is_empty() {
            self.enforce_sample_cap();
        }
        recorded
    }

    /// Drops samples older than `now_unix - retention_secs` and enforces `MAX_HISTORY_SAMPLES`.
    /// Returns `true` if any sample was removed.
    pub fn prune(&mut self, now_unix: u64, retention_secs: u64) -> bool {
        let cutoff = now_unix.saturating_sub(retention_secs);
        let before = self.samples.len();
        self.samples.retain(|s| s.timestamp_unix >= cutoff);
        self.enforce_sample_cap();
        let changed = self.samples.len() != before;
        if changed {
            self.rebuild_last_index();
        }
        changed
    }

    pub fn needs_compaction(&self) -> bool {
        self.samples.len() >= MAX_HISTORY_SAMPLES
    }

    fn enforce_sample_cap(&mut self) {
        if self.samples.len() > MAX_HISTORY_SAMPLES {
            let overflow = self.samples.len() - MAX_HISTORY_SAMPLES;
            self.samples.drain(..overflow);
        }
    }

    fn rebuild_last_index(&mut self) {
        self.last_by_device.clear();
        for sample in &self.samples {
            self.last_by_device
                .entry(sample.device_id.clone())
                .and_modify(|ts| *ts = (*ts).max(sample.timestamp_unix))
                .or_insert(sample.timestamp_unix);
        }
    }
}

/// Returns `%APPDATA%\device-battery\history.jsonl` when `APPDATA` is set and non-empty.
pub fn default_history_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    if appdata.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(appdata)
            .join("device-battery")
            .join("history.jsonl"),
    )
}

/// Loads history from a JSONL file, ignoring malformed lines so a partial trailing write
/// after power loss does not discard prior history.
pub fn load_history_from(path: &Path, now_unix: u64) -> (HistoryStore, Option<String>) {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return (HistoryStore::new(), None),
        Err(err) => return (HistoryStore::new(), Some(format!("打开历史记录失败: {err}"))),
    };

    let reader = BufReader::new(file);
    let mut samples = Vec::new();
    let mut skipped = 0usize;
    for line in reader.lines() {
        let Ok(line) = line else {
            skipped += 1;
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<HistorySample>(trimmed) {
            Ok(mut sample) => {
                sample.percent = sample.percent.min(100);
                samples.push(sample);
            }
            Err(_) => {
                skipped += 1;
            }
        }
    }

    let mut store = HistoryStore::from_samples(samples);
    let _ = store.prune(now_unix, HISTORY_RETENTION_SECS);
    let warning = (skipped > 0).then(|| format!("已跳过 {skipped} 条损坏的历史记录行"));
    (store, warning)
}

/// Appends newly recorded samples as JSON lines to `path`.
pub fn append_history_samples(path: &Path, samples: &[HistorySample]) -> Result<(), CoreModelError> {
    if samples.is_empty() {
        return Ok(());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CoreModelError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|source| CoreModelError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    let mut buf = String::new();
    for sample in samples {
        let line = serde_json::to_string(sample).map_err(|source| CoreModelError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidData, source),
        })?;
        buf.push_str(&line);
        buf.push('\n');
    }

    file.write_all(buf.as_bytes())
        .and_then(|()| file.flush())
        .map_err(|source| CoreModelError::Io {
            path: path.to_path_buf(),
            source,
        })
}

/// Atomically rewrites the full history JSONL snapshot to `path` (used on clear or compaction).
pub fn save_history_to(path: &Path, samples: &[HistorySample]) -> Result<(), CoreModelError> {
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

    let mut tmp_name = file_name.to_os_string();
    tmp_name.push(".tmp");
    let tmp_path = path.with_file_name(tmp_name);

    let write_result = (|| -> io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        for sample in samples {
            let line = serde_json::to_string(sample)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            file.write_all(line.as_bytes())?;
            file.write_all(b"\n")?;
        }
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
    use crate::ConnectionKind;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_path(name: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "device-battery-history-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir.join("history.jsonl")
    }

    fn reading(id: &str, pct: Option<u8>, asleep: bool) -> BatteryReading {
        BatteryReading {
            device_id: id.into(),
            display_name: "Test Mouse".into(),
            kind: DeviceKind::Mouse,
            connection: ConnectionKind::Receiver24G,
            percent: pct,
            charge_state: ChargeState::Discharging,
            voltage_mv: Some(3920),
            asleep,
            vendor_id: Some(0x3554),
            product_id: Some(0xFA09),
            provider: "test".into(),
            confirmed_at_unix: 1_000,
        }
    }

    #[test]
    fn interval_gating_records_first_and_respects_cadence_and_skips_asleep() {
        let mut store = HistoryStore::new();

        let first = store.record_readings(
            &[reading("m1", Some(84), false), reading("k1", None, true)],
            1_000,
            60,
        );
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].device_id, "m1");
        assert_eq!(first[0].percent, 84);

        let too_soon = store.record_readings(&[reading("m1", Some(83), false)], 1_030, 60);
        assert!(too_soon.is_empty());

        let due = store.record_readings(&[reading("m1", Some(82), false)], 1_060, 60);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].percent, 82);
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn append_load_skips_corrupt_lines_and_prunes_retention() {
        let path = temp_path("jsonl");
        let dir = path.parent().unwrap().to_path_buf();

        let samples = vec![
            HistorySample {
                timestamp_unix: 100,
                device_id: "m1".into(),
                display_name: "Mouse".into(),
                kind: DeviceKind::Mouse,
                percent: 90,
                charge_state: ChargeState::Discharging,
                voltage_mv: Some(4000),
            },
            HistorySample {
                timestamp_unix: 1_000_000,
                device_id: "m1".into(),
                display_name: "Mouse".into(),
                kind: DeviceKind::Mouse,
                percent: 75,
                charge_state: ChargeState::Charging,
                voltage_mv: None,
            },
        ];
        append_history_samples(&path, &samples).expect("append samples");

        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "{{not valid json").unwrap();
        drop(f);

        let (loaded, warn) = load_history_from(&path, 1_000_060);
        assert!(warn.is_some());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.samples()[0].percent, 75);

        save_history_to(&path, &[]).expect("clear history");
        let (cleared, warn2) = load_history_from(&path, 1_000_060);
        assert!(warn2.is_none());
        assert!(cleared.is_empty());

        let _ = fs::remove_dir_all(dir);
    }
}
