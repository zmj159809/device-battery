//! Logitech HID++ 2.0 (+ read-only HID++ 1.0 register fallback) battery adapter.
//!
//! Coexists safely with Logitech G HUB:
//! - Rotates SWID in `0x0A..=0x0F` so stale replies or G HUB traffic are ignored.
//! - Zero writes to pairing, DPI, RGB, macros, firmware, or onboard profiles.
//! - Supports standard receivers (`FF00:0002` 20B + `FF00:0001` 7B), passthrough
//!   Lightspeed (`FF43:0302`/`0301`), and Bluetooth HID++ (`FF43:0202`).

use crate::BatteryProvider;
use core_model::{BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use hid_core::HidCoreError;
use hid_core::guard::{GuardedHidDevice, HidTransport, WriteValidator};
use hid_core::topology::{HidInterfaceInfo, discover_hid_topology};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const LOGITECH_VID: u16 = 0x046D;

const SWIDS: [u8; 6] = [0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F];
const REQUEST_TIMEOUT: Duration = Duration::from_millis(600);
const PING_TIMEOUT: Duration = Duration::from_millis(450);

// HID++ 2.0 feature IDs
const F_ROOT: u16 = 0x0000;
const F_DEVICE_INFO: u16 = 0x0003;
const F_DEVICE_NAME: u16 = 0x0005;
const F_UNIFIED_BATTERY: u16 = 0x1004;
const F_BATTERY_STATUS: u16 = 0x1000;
const F_BATTERY_VOLTAGE: u16 = 0x1001;
const F_ADC_MEASUREMENT: u16 = 0x1F20;

const BATTERY_FEATURES: [u16; 4] = [
    F_UNIFIED_BATTERY,
    F_BATTERY_STATUS,
    F_BATTERY_VOLTAGE,
    F_ADC_MEASUREMENT,
];

// HID++ 1.0 read-only battery registers
const REG_BATTERY_CHARGE: u8 = 0x0D;
const REG_BATTERY_STATUS: u8 = 0x07;

// HID++ error codes
const ERR_OLD_PROTOCOL: u8 = 0x01;
const ERR_CONNECT_FAIL: u8 = 0x04;
const ERR_EMPTY_SLOT: u8 = 0x08;
const ERR_UNREACHABLE: u8 = 0x09;

// Known Logitech receiver PIDs (Bolt, Unifying, Nano, Lightspeed)
const RECEIVER_PIDS: &[u16] = &[
    0xC548, // Bolt
    0xC52B, 0xC532, // Unifying
    0xC52F, 0xC518, 0xC51A, 0xC51B, 0xC521, 0xC525, 0xC526, // Nano
    0xC52E, 0xC531, 0xC534, 0xC535, 0xC537,
    0xC539, 0xC53A, 0xC53D, 0xC53F, 0xC541, 0xC545, 0xC547, // Lightspeed
    0xC54D, 0xC54F,
];

const PASSTHROUGH_RECEIVERS: &[u16] = &[0xC54F];
const PASSTHROUGH_WIRED: &[u16] = &[0xC0A9];

// Solaar Li-ion discharge curve (mV -> %)
const VOLTAGE_CURVE: &[(u16, u8)] = &[
    (4186, 100),
    (4067, 90),
    (3989, 80),
    (3922, 70),
    (3859, 60),
    (3811, 50),
    (3778, 40),
    (3751, 30),
    (3717, 20),
    (3671, 10),
    (3646, 5),
    (3579, 2),
    (3500, 0),
];

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_bt_hidpp_pid(pid: u16) -> bool {
    (0xB000..=0xBFFF).contains(&pid)
}

fn is_receiver(info: &HidInterfaceInfo) -> bool {
    if RECEIVER_PIDS.contains(&info.product_id) {
        return true;
    }
    info.product
        .as_deref()
        .is_some_and(|p| p.to_ascii_lowercase().contains("receiver"))
}

fn is_valid_slot(slot: u8) -> bool {
    (1..=6).contains(&slot) || slot == 0xFF
}

/// Strict write validator allowing only read-only HID++ 2.0 long requests (`0x11`, SWID `0x0A..=0x0F`)
/// and read-only HID++ 1.0 register reads (`0x10 <slot> 0x81 <0x0D|0x07>`).
pub fn hidpp_write_validator(long_only: bool) -> WriteValidator {
    Box::new(move |frame: &[u8]| {
        if frame.len() == 20 && frame[0] == 0x11 {
            if !is_valid_slot(frame[1]) {
                return Err(format!("invalid HID++ slot 0x{:02X}", frame[1]));
            }
            let swid = frame[3] & 0x0F;
            if !SWIDS.contains(&swid) {
                return Err(format!("invalid HID++ SWID 0x{:02X}", swid));
            }
            return Ok(());
        }
        if !long_only && frame.len() == 7 && frame[0] == 0x10 {
            if !is_valid_slot(frame[1]) {
                return Err(format!("invalid HID++ 1.0 slot 0x{:02X}", frame[1]));
            }
            if frame[2] != 0x81 || (frame[3] != REG_BATTERY_CHARGE && frame[3] != REG_BATTERY_STATUS)
            {
                return Err(format!(
                    "disallowed HID++ 1.0 command 0x{:02X} reg 0x{:02X}",
                    frame[2], frame[3]
                ));
            }
            return Ok(());
        }
        Err(format!(
            "disallowed Logitech frame (len={}, id=0x{:02X})",
            frame.len(),
            frame.first().copied().unwrap_or(0)
        ))
    })
}

pub fn voltage_to_percent(mv: u16) -> u8 {
    if mv >= VOLTAGE_CURVE[0].0 {
        return 100;
    }
    for pair in VOLTAGE_CURVE.windows(2) {
        let (hi_mv, hi_p) = pair[0];
        let (lo_mv, lo_p) = pair[1];
        if mv >= lo_mv {
            let num = u32::from(mv - lo_mv) * u32::from(hi_p - lo_p);
            let den = u32::from(hi_mv - lo_mv);
            return lo_p + ((num + den / 2) / den) as u8;
        }
    }
    0
}

/// Decoded battery payload from a HID++ 2.0 feature or HID++ 1.0 register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedBattery {
    pub percent: Option<u8>,
    pub charge_state: ChargeState,
    pub voltage_mv: Option<u16>,
}

pub fn parse_hidpp20_battery(feature: u16, params: &[u8]) -> Option<ParsedBattery> {
    if params.len() < 3 {
        return None;
    }
    match feature {
        F_UNIFIED_BATTERY => {
            let pct_raw = params[0];
            let level_flags = params[1];
            let status = params[2];
            let ext_power = params.get(3).copied().unwrap_or(0);
            let has_ext = matches!(ext_power, 1 | 2);

            let charge_state = match status {
                1 | 2 => ChargeState::Charging,
                3 if has_ext && (pct_raw == 0 || pct_raw == 100) => ChargeState::Full,
                3 if !has_ext => ChargeState::Discharging,
                0 | 4 => ChargeState::Discharging,
                _ => ChargeState::Unknown,
            };

            if (1..=100).contains(&pct_raw) {
                Some(ParsedBattery {
                    percent: Some(pct_raw),
                    charge_state,
                    voltage_mv: None,
                })
            } else if pct_raw == 0 {
                let approx = match level_flags {
                    8 => Some(90),
                    4 => Some(50),
                    2 => Some(20),
                    1 => Some(5),
                    _ => None,
                }?;
                Some(ParsedBattery {
                    percent: Some(approx),
                    charge_state,
                    voltage_mv: None,
                })
            } else {
                None
            }
        }
        F_BATTERY_STATUS => {
            let pct = (1..=100).contains(&params[0]).then_some(params[0])?;
            let charge_state = match params[2] {
                3 => ChargeState::Full,
                1 | 2 | 4 => ChargeState::Charging,
                0 => ChargeState::Discharging,
                _ => ChargeState::Unknown,
            };
            Some(ParsedBattery {
                percent: Some(pct),
                charge_state,
                voltage_mv: None,
            })
        }
        F_BATTERY_VOLTAGE => {
            let mv = u16::from_be_bytes([params[0], params[1]]);
            if mv < 2500 {
                return None;
            }
            let flags = params[2];
            let (percent, charge_state) = if flags & 0x80 != 0 {
                match flags & 0x07 {
                    1 => (100, ChargeState::Full),
                    2 => (voltage_to_percent(mv), ChargeState::Discharging),
                    _ => (voltage_to_percent(mv).min(99), ChargeState::Charging),
                }
            } else {
                (voltage_to_percent(mv), ChargeState::Discharging)
            };
            Some(ParsedBattery {
                percent: Some(percent),
                charge_state,
                voltage_mv: Some(mv),
            })
        }
        F_ADC_MEASUREMENT => {
            if params[2] & 0x01 == 0 {
                return None;
            }
            let mv = u16::from_be_bytes([params[0], params[1]]);
            if mv < 2500 {
                return None;
            }
            let charging = params[2] & 0x02 != 0;
            let raw_pct = voltage_to_percent(mv);
            Some(ParsedBattery {
                percent: Some(if charging { raw_pct.min(99) } else { raw_pct }),
                charge_state: if charging {
                    ChargeState::Charging
                } else {
                    ChargeState::Discharging
                },
                voltage_mv: Some(mv),
            })
        }
        _ => None,
    }
}

pub fn parse_hidpp10_register(reg: u8, params: &[u8]) -> Option<ParsedBattery> {
    match reg {
        REG_BATTERY_CHARGE if params.len() >= 3 => {
            let charge = params[0];
            if !(1..=100).contains(&charge) {
                return None;
            }
            let charge_state = match params[2] & 0xF0 {
                0x50 => ChargeState::Charging,
                0x90 => ChargeState::Full,
                0x30 => ChargeState::Discharging,
                _ => ChargeState::Unknown,
            };
            Some(ParsedBattery {
                percent: Some(charge),
                charge_state,
                voltage_mv: None,
            })
        }
        REG_BATTERY_STATUS if params.len() >= 2 => {
            let pct = match params[0] {
                7 => 90,
                5 => 50,
                3 => 20,
                1 => 5,
                _ => return None,
            };
            let chg_byte = params[1];
            let charge_state = if chg_byte & 0x22 == 0x22 {
                ChargeState::Full
            } else if chg_byte & 0x21 == 0x21 {
                ChargeState::Charging
            } else {
                ChargeState::Discharging
            };
            Some(ParsedBattery {
                percent: Some(pct),
                charge_state,
                voltage_mv: None,
            })
        }
        _ => None,
    }
}

fn device_kind_from_hidpp(code: u8) -> DeviceKind {
    match code {
        0 | 2 => DeviceKind::Keyboard,
        3..=5 => DeviceKind::Mouse,
        8 => DeviceKind::Headset,
        _ => DeviceKind::Other,
    }
}

#[derive(Debug, Clone)]
pub struct HidppChannel {
    pub key: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub connection: ConnectionKind,
    pub slots: Vec<u8>,
    pub allow_hidpp10: bool,
    pub long_iface: HidInterfaceInfo,
    pub short_iface: Option<HidInterfaceInfo>,
}

/// Group discovered Logitech HID collections into queryable HID++ channels.
pub fn discover_logitech_channels(interfaces: &[HidInterfaceInfo]) -> Vec<HidppChannel> {
    let mut groups: BTreeMap<String, Vec<&HidInterfaceInfo>> = BTreeMap::new();
    for info in interfaces {
        if info.vendor_id != LOGITECH_VID {
            continue;
        }
        let key = info
            .physical_parent_id
            .clone()
            .unwrap_or_else(|| format!("pid:{:04x}", info.product_id));
        groups.entry(key).or_default().push(info);
    }

    let mut channels = Vec::new();
    for (key, items) in groups {
        let pid = items[0].product_id;

        // 1. Standard HID++ (FF00:0002 long 20B + optional FF00:0001 short 7B)
        let std_long = items.iter().copied().find(|i| {
            i.usage_page == 0xFF00
                && i.usage == 0x0002
                && i.input_report_len == 20
                && i.output_report_len == 20
        });
        let std_short = items.iter().copied().find(|i| {
            i.usage_page == 0xFF00
                && i.usage == 0x0001
                && i.input_report_len == 7
                && i.output_report_len == 7
        });

        // 2. Passthrough Lightspeed (FF43:0302 long 20B + optional FF43:0301 short 7B)
        let pt_long = items.iter().copied().find(|i| {
            i.usage_page == 0xFF43
                && i.usage == 0x0302
                && i.input_report_len == 20
                && i.output_report_len == 20
        });
        let pt_short = items.iter().copied().find(|i| {
            i.usage_page == 0xFF43
                && i.usage == 0x0301
                && i.input_report_len == 7
                && i.output_report_len == 7
        });

        // 3. Bluetooth HID++ (FF43:0202 long 20B, direct slot 0xFF)
        let bt_long = items.iter().copied().find(|i| {
            is_bt_hidpp_pid(pid)
                && i.usage_page == 0xFF43
                && i.usage == 0x0202
                && i.input_report_len == 20
                && i.output_report_len == 20
        });

        if let Some(long_iface) = std_long {
            let receiver = is_receiver(long_iface);
            channels.push(HidppChannel {
                key,
                vendor_id: LOGITECH_VID,
                product_id: pid,
                connection: if receiver {
                    ConnectionKind::Receiver24G
                } else {
                    ConnectionKind::WiredUsb
                },
                slots: if receiver { (1..=6).collect() } else { vec![0xFF] },
                allow_hidpp10: std_short.is_some(),
                long_iface: long_iface.clone(),
                short_iface: std_short.cloned(),
            });
        } else if let Some(long_iface) = pt_long {
            let is_pt_rx = PASSTHROUGH_RECEIVERS.contains(&pid);
            let is_pt_wired = PASSTHROUGH_WIRED.contains(&pid);
            if is_pt_rx || is_pt_wired {
                channels.push(HidppChannel {
                    key,
                    vendor_id: LOGITECH_VID,
                    product_id: pid,
                    connection: if is_pt_rx {
                        ConnectionKind::Receiver24G
                    } else {
                        ConnectionKind::WiredUsb
                    },
                    slots: if is_pt_rx { vec![1] } else { vec![0xFF] },
                    allow_hidpp10: false,
                    long_iface: long_iface.clone(),
                    short_iface: pt_short.cloned(),
                });
            }
        } else if let Some(long_iface) = bt_long {
            channels.push(HidppChannel {
                key,
                vendor_id: LOGITECH_VID,
                product_id: pid,
                connection: ConnectionKind::Bluetooth,
                slots: vec![0xFF],
                allow_hidpp10: false,
                long_iface: long_iface.clone(),
                short_iface: None,
            });
        }
    }

    channels
}

#[derive(Debug, Clone, Default)]
pub struct SlotCache {
    empty: bool,
    unit_id: Option<String>,
    display_name: Option<String>,
    kind: Option<DeviceKind>,
    battery_feature: Option<(u16, u8)>, // (feature_id, feature_index)
    is_hidpp10: bool,
    features: HashMap<u16, Option<u8>>,
}

struct HidppSession<'a> {
    long: &'a mut dyn HidTransport,
    short: Option<&'a mut dyn HidTransport>,
    swid_idx: usize,
    last_error_code: Option<u8>,
}

impl<'a> HidppSession<'a> {
    fn new(long: &'a mut dyn HidTransport, short: Option<&'a mut dyn HidTransport>) -> Self {
        Self {
            long,
            short,
            swid_idx: 0,
            last_error_code: None,
        }
    }

    fn next_swid(&mut self) -> u8 {
        let swid = SWIDS[self.swid_idx];
        self.swid_idx = (self.swid_idx + 1) % SWIDS.len();
        swid
    }

    fn request(
        &mut self,
        slot: u8,
        feat_idx: u8,
        func: u8,
        params: &[u8],
        timeout: Duration,
    ) -> Result<Option<Vec<u8>>, HidCoreError> {
        self.last_error_code = None;
        let swid = self.next_swid();
        let fn_swid = (func << 4) | swid;
        let mut frame = [0u8; 20];
        frame[0] = 0x11;
        frame[1] = slot;
        frame[2] = feat_idx;
        frame[3] = fn_swid;
        let copy_len = params.len().min(16);
        frame[4..4 + copy_len].copy_from_slice(&params[..copy_len]);

        let written = self.long.write_output(&frame)?;
        if written < frame.len() {
            return Ok(None);
        }

        // Poll both long and short collections so HID++ 1.0/receiver error replies are caught fast.
        let max_iters = 16;
        let per_read = (timeout / 4).max(Duration::from_millis(25)).min(Duration::from_millis(150));
        let mut buf = [0u8; 64];
        for _ in 0..max_iters {
            let n = self.long.read_input(&mut buf, per_read)?;
            if let Some(res) = self.match_reply(&buf[..n], slot, feat_idx, fn_swid) {
                return Ok(res);
            }
            if let Some(short) = self.short.as_deref_mut() {
                let ns = short.read_input(&mut buf, Duration::from_millis(10))?;
                if let Some(res) = self.match_reply(&buf[..ns], slot, feat_idx, fn_swid) {
                    return Ok(res);
                }
            }
            if n == 0 {
                // One clean timeout on the primary long endpoint is enough when waiting for a single reply.
                // Check short one more time for receiver errors like 0x08 (empty slot) or 0x09 (off).
                if let Some(short) = self.short.as_deref_mut() {
                    let ns = short.read_input(&mut buf, Duration::from_millis(20))?;
                    if let Some(res) = self.match_reply(&buf[..ns], slot, feat_idx, fn_swid) {
                        return Ok(res);
                    }
                }
                break;
            }
        }
        Ok(None)
    }

    fn match_reply(
        &mut self,
        r: &[u8],
        slot: u8,
        feat_idx: u8,
        fn_swid: u8,
    ) -> Option<Option<Vec<u8>>> {
        if r.len() < 4 || r[1] != slot {
            return None;
        }
        if (r[2] == 0x8F || r[2] == 0xFF) && r.len() >= 6 && r[3] == feat_idx && r[4] == fn_swid {
            self.last_error_code = Some(r[5]);
            return Some(None);
        }
        if r[2] == feat_idx && r[3] == fn_swid {
            let mut params = r[4..].to_vec();
            if params.len() < 16 {
                params.resize(16, 0);
            }
            return Some(Some(params));
        }
        None
    }

    fn read_register(&mut self, slot: u8, reg: u8) -> Result<Option<Vec<u8>>, HidCoreError> {
        let Some(short) = self.short.as_deref_mut() else {
            return Ok(None);
        };
        let frame = [0x10, slot, 0x81, reg, 0x00, 0x00, 0x00];
        let written = short.write_output(&frame)?;
        if written < frame.len() {
            return Ok(None);
        }
        let mut buf = [0u8; 32];
        for _ in 0..8 {
            let n = short.read_input(&mut buf, Duration::from_millis(150))?;
            if n == 0 {
                break;
            }
            if n >= 4 && buf[1] == slot && buf[2] == 0x81 && buf[3] == reg {
                return Ok(Some(buf[4..n].to_vec()));
            }
            if n >= 6 && buf[1] == slot && buf[2] == 0x8F && buf[3] == 0x81 && buf[4] == reg {
                self.last_error_code = Some(buf[5]);
                return Ok(None);
            }
        }
        Ok(None)
    }

    fn get_feature_index(
        &mut self,
        slot: u8,
        feature_id: u16,
        cache: &mut SlotCache,
    ) -> Result<Option<u8>, HidCoreError> {
        if let Some(&cached) = cache.features.get(&feature_id) {
            return Ok(cached);
        }
        let params = feature_id.to_be_bytes();
        let reply = self.request(slot, F_ROOT as u8, 0, &params, REQUEST_TIMEOUT)?;
        if let Some(p) = reply {
            let idx = (p[0] != 0).then_some(p[0]);
            cache.features.insert(feature_id, idx);
            Ok(idx)
        } else {
            Ok(None)
        }
    }

    fn query_slot(
        &mut self,
        channel: &HidppChannel,
        slot: u8,
        cache: &mut SlotCache,
    ) -> Result<Option<BatteryReading>, HidCoreError> {
        if cache.empty && !cache.is_hidpp10 {
            // Re-check empty slots cheaply via ping only occasionally; skip in fast loop?
            // Actually a quick root ping returns ERR_EMPTY_SLOT immediately on receivers.
        }

        // If previously identified as HID++ 1.0, go straight to read-only registers.
        if cache.is_hidpp10 {
            return self.query_hidpp10(channel, slot, cache);
        }

        // Probe root feature for unified battery or ping.
        let root_check = match cache.battery_feature {
            Some((feat_id, feat_idx)) => Some((feat_id, feat_idx)),
            None => {
                // First ping via root getFeature(0x1004) to simultaneously detect empty/off/HID++1.0.
                let first = self.request(
                    slot,
                    F_ROOT as u8,
                    0,
                    &F_UNIFIED_BATTERY.to_be_bytes(),
                    PING_TIMEOUT,
                )?;
                match (first, self.last_error_code) {
                    (_, Some(ERR_EMPTY_SLOT)) => {
                        cache.empty = true;
                        return Ok(None);
                    }
                    (_, Some(ERR_OLD_PROTOCOL)) if channel.allow_hidpp10 => {
                        cache.is_hidpp10 = true;
                        cache.empty = false;
                        return self.query_hidpp10(channel, slot, cache);
                    }
                    (_, Some(ERR_UNREACHABLE | ERR_CONNECT_FAIL)) => {
                        cache.empty = false;
                        return Ok(Some(self.asleep_reading(channel, slot, cache)));
                    }
                    (None, None) => {
                        // Timed out silently — device may be asleep if previously paired.
                        if cache.battery_feature.is_some() || cache.display_name.is_some() {
                            return Ok(Some(self.asleep_reading(channel, slot, cache)));
                        }
                        return Ok(None);
                    }
                    (Some(p), _) => {
                        cache.empty = false;
                        let idx = (p[0] != 0).then_some(p[0]);
                        cache.features.insert(F_UNIFIED_BATTERY, idx);
                        if let Some(i) = idx {
                            Some((F_UNIFIED_BATTERY, i))
                        } else {
                            self.find_battery_feature(slot, cache)?
                        }
                    }
                    _ => return Ok(None),
                }
            }
        };

        let Some((feat_id, feat_idx)) = root_check else {
            return Ok(None);
        };
        cache.battery_feature = Some((feat_id, feat_idx));

        // Fetch metadata once (name, kind, unit ID for wired/receiver dedup)
        if cache.display_name.is_none() || cache.kind.is_none() {
            self.populate_device_name(slot, cache)?;
        }
        if cache.unit_id.is_none() {
            self.populate_unit_id(slot, cache)?;
        }

        let func = if feat_id == F_UNIFIED_BATTERY { 1 } else { 0 };
        let reply = self.request(slot, feat_idx, func, &[], REQUEST_TIMEOUT)?;
        match (reply, self.last_error_code) {
            (Some(p), _) => {
                let Some(parsed) = parse_hidpp20_battery(feat_id, &p) else {
                    return Ok(Some(self.asleep_reading(channel, slot, cache)));
                };
                Ok(Some(BatteryReading {
                    device_id: self.device_id(channel, slot, cache),
                    display_name: cache
                        .display_name
                        .clone()
                        .unwrap_or_else(|| format!("Logitech 设备 ({:04X}:{:04X})", channel.vendor_id, channel.product_id)),
                    kind: cache.kind.unwrap_or(DeviceKind::Mouse),
                    connection: channel.connection,
                    percent: parsed.percent,
                    charge_state: parsed.charge_state,
                    voltage_mv: parsed.voltage_mv,
                    asleep: false,
                    vendor_id: Some(channel.vendor_id),
                    product_id: Some(channel.product_id),
                    provider: "logitech_hidpp".into(),
                    confirmed_at_unix: unix_now(),
                }))
            }
            (_, Some(ERR_EMPTY_SLOT)) => {
                cache.empty = true;
                cache.battery_feature = None;
                Ok(None)
            }
            (_, Some(ERR_UNREACHABLE | ERR_CONNECT_FAIL)) | (None, None) => {
                Ok(Some(self.asleep_reading(channel, slot, cache)))
            }
            _ => Ok(Some(self.asleep_reading(channel, slot, cache))),
        }
    }

    fn find_battery_feature(
        &mut self,
        slot: u8,
        cache: &mut SlotCache,
    ) -> Result<Option<(u16, u8)>, HidCoreError> {
        for feat_id in BATTERY_FEATURES {
            if let Some(idx) = self.get_feature_index(slot, feat_id, cache)? {
                return Ok(Some((feat_id, idx)));
            }
        }
        Ok(None)
    }

    fn populate_device_name(
        &mut self,
        slot: u8,
        cache: &mut SlotCache,
    ) -> Result<(), HidCoreError> {
        let Some(name_idx) = self.get_feature_index(slot, F_DEVICE_NAME, cache)? else {
            return Ok(());
        };
        if let Some(p) = self.request(slot, name_idx, 0, &[], REQUEST_TIMEOUT)? {
            let total_len = usize::from(p[0]).min(48);
            if total_len > 0 {
                let mut name_bytes = Vec::with_capacity(total_len);
                let mut offset = 0usize;
                while offset < total_len {
                    let Some(chunk) =
                        self.request(slot, name_idx, 1, &[offset as u8], REQUEST_TIMEOUT)?
                    else {
                        break;
                    };
                    let take = (total_len - offset).min(16);
                    name_bytes.extend_from_slice(&chunk[..take]);
                    offset += take;
                }
                let raw = String::from_utf8_lossy(&name_bytes);
                let trimmed = raw.trim_end_matches('\0').trim();
                if !trimmed.is_empty() {
                    cache.display_name = Some(trimmed.to_string());
                }
            }
        }
        if let Some(p) = self.request(slot, name_idx, 2, &[], REQUEST_TIMEOUT)? {
            cache.kind = Some(device_kind_from_hidpp(p[0]));
        }
        Ok(())
    }

    fn populate_unit_id(
        &mut self,
        slot: u8,
        cache: &mut SlotCache,
    ) -> Result<(), HidCoreError> {
        let Some(info_idx) = self.get_feature_index(slot, F_DEVICE_INFO, cache)? else {
            return Ok(());
        };
        if let Some(p) = self.request(slot, info_idx, 0, &[], REQUEST_TIMEOUT)? {
            let unit = &p[1..5];
            if unit.iter().any(|&b| b != 0) {
                cache.unit_id = Some(format!(
                    "{:02x}{:02x}{:02x}{:02x}",
                    unit[0], unit[1], unit[2], unit[3]
                ));
            }
        }
        Ok(())
    }

    fn query_hidpp10(
        &mut self,
        channel: &HidppChannel,
        slot: u8,
        cache: &mut SlotCache,
    ) -> Result<Option<BatteryReading>, HidCoreError> {
        for reg in [REG_BATTERY_CHARGE, REG_BATTERY_STATUS] {
            if let Some(p) = self.read_register(slot, reg)?
                && let Some(parsed) = parse_hidpp10_register(reg, &p)
            {
                return Ok(Some(BatteryReading {
                    device_id: self.device_id(channel, slot, cache),
                    display_name: cache
                        .display_name
                        .clone()
                        .unwrap_or_else(|| format!("Logitech 设备 ({:04X}:{:04X})", channel.vendor_id, channel.product_id)),
                    kind: cache.kind.unwrap_or(DeviceKind::Mouse),
                    connection: channel.connection,
                    percent: parsed.percent,
                    charge_state: parsed.charge_state,
                    voltage_mv: None,
                    asleep: false,
                    vendor_id: Some(channel.vendor_id),
                    product_id: Some(channel.product_id),
                    provider: "logitech_hidpp10".into(),
                    confirmed_at_unix: unix_now(),
                }));
            }
        }
        Ok(None)
    }

    fn device_id(&self, channel: &HidppChannel, slot: u8, cache: &SlotCache) -> String {
        if let Some(unit) = &cache.unit_id {
            format!("logi-unit-{unit}")
        } else {
            format!("logi-{:04x}-slot{slot}", channel.product_id)
        }
    }

    fn asleep_reading(&self, channel: &HidppChannel, slot: u8, cache: &SlotCache) -> BatteryReading {
        BatteryReading {
            device_id: self.device_id(channel, slot, cache),
            display_name: cache
                .display_name
                .clone()
                .unwrap_or_else(|| format!("Logitech 设备 ({:04X}:{:04X})", channel.vendor_id, channel.product_id)),
            kind: cache.kind.unwrap_or(DeviceKind::Mouse),
            connection: channel.connection,
            percent: None,
            charge_state: ChargeState::Unknown,
            voltage_mv: None,
            asleep: true,
            vendor_id: Some(channel.vendor_id),
            product_id: Some(channel.product_id),
            provider: "logitech_hidpp".into(),
            confirmed_at_unix: 0,
        }
    }
}

/// Deduplicate wired + receiver entries sharing the same Unit ID (`logi-unit-*`),
/// preferring the active wired connection when charging or live reading otherwise.
pub fn dedup_logitech_readings(readings: Vec<BatteryReading>) -> Vec<BatteryReading> {
    let mut by_id: HashMap<String, BatteryReading> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for r in readings {
        if let Some(existing) = by_id.get(&r.device_id) {
            let replace = match (r.asleep, existing.asleep) {
                (false, true) => true,
                (true, false) => false,
                _ => {
                    matches!(r.connection, ConnectionKind::WiredUsb)
                        && !matches!(existing.connection, ConnectionKind::WiredUsb)
                }
            };
            if replace {
                by_id.insert(r.device_id.clone(), r);
            }
        } else {
            order.push(r.device_id.clone());
            by_id.insert(r.device_id.clone(), r);
        }
    }
    order.into_iter().filter_map(|id| by_id.remove(&id)).collect()
}

/// Poll one Logitech HID++ channel using caller-supplied transports (real or mock).
pub fn poll_channel_with_transport<'a>(
    channel: &HidppChannel,
    long: &'a mut dyn HidTransport,
    short: Option<&'a mut dyn HidTransport>,
    slot_caches: &mut HashMap<(String, u8), SlotCache>,
) -> Vec<BatteryReading> {
    let mut session = HidppSession::new(long, short);
    let mut results = Vec::new();
    for &slot in &channel.slots {
        let cache_key = (channel.key.clone(), slot);
        let cache = slot_caches.entry(cache_key).or_default();
        if let Ok(Some(reading)) = session.query_slot(channel, slot, cache) {
            results.push(reading);
        }
    }
    results
}

/// Production Logitech HID++ provider reading all attached receivers/wired/BT devices.
pub struct LogitechHidppProvider {
    slot_caches: HashMap<(String, u8), SlotCache>,
    seen_empty_on_scan: HashSet<(String, u8)>,
}

impl Default for LogitechHidppProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LogitechHidppProvider {
    pub fn new() -> Self {
        Self {
            slot_caches: HashMap::new(),
            seen_empty_on_scan: HashSet::new(),
        }
    }
}

impl BatteryProvider for LogitechHidppProvider {
    fn id(&self) -> &'static str {
        "logitech_hidpp"
    }

    fn poll(&mut self) -> Vec<BatteryReading> {
        let Ok(scan) = discover_hid_topology() else {
            return Vec::new();
        };
        let channels = discover_logitech_channels(&scan.interfaces);
        let active_keys: HashSet<String> = channels.iter().map(|c| c.key.clone()).collect();
        self.slot_caches.retain(|(k, _), _| active_keys.contains(k));
        self.seen_empty_on_scan
            .retain(|(k, _)| active_keys.contains(k));

        let mut all_readings = Vec::new();
        for ch in &channels {
            let mut long = match GuardedHidDevice::open(
                &ch.long_iface,
                Some(0x11),
                20,
                48,
                hidpp_write_validator(true),
            ) {
                Ok(dev) => dev,
                Err(_) => continue,
            };

            let mut short_dev = ch.short_iface.as_ref().and_then(|s_info| {
                GuardedHidDevice::open(s_info, Some(0x10), 7, 16, hidpp_write_validator(false)).ok()
            });

            let mut session = HidppSession::new(
                &mut long,
                short_dev
                    .as_mut()
                    .map(|d| d as &mut dyn HidTransport),
            );

            for &slot in &ch.slots {
                let cache_key = (ch.key.clone(), slot);
                // Avoid hammering confirmed-empty slots on every single poll; slot 1 is always polled.
                if slot > 1 && self.seen_empty_on_scan.contains(&cache_key) {
                    continue;
                }
                let cache = self.slot_caches.entry(cache_key.clone()).or_default();
                if let Ok(Some(reading)) = session.query_slot(ch, slot, cache) {
                    all_readings.push(reading);
                } else if cache.empty && slot > 1 {
                    self.seen_empty_on_scan.insert(cache_key);
                }
            }
        }

        dedup_logitech_readings(all_readings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hid_core::guard::MockHidTransport;

    fn fake_iface(usage_page: u16, usage: u16, len: u16) -> HidInterfaceInfo {
        HidInterfaceInfo {
            path: format!(r"\\?\hid#vid_046d&pid_c547&mi_02#{usage_page:04x}"),
            vendor_id: 0x046D,
            product_id: 0xC547,
            version_number: 0x0402,
            manufacturer: Some("Logitech".into()),
            product: Some("USB Receiver".into()),
            interface_number: Some(2),
            physical_parent_id: Some("pnp:usb\\vid_046d&pid_c547\\test".into()),
            dev_instance_id: None,
            usage_page,
            usage,
            input_report_len: len,
            output_report_len: len,
            feature_report_len: 0,
            input_reports: vec![],
            output_reports: vec![],
            feature_reports: vec![],
            has_battery_usage: false,
        }
    }

    #[test]
    fn voltage_curve_and_battery_parsers() {
        assert_eq!(voltage_to_percent(4200), 100);
        assert_eq!(voltage_to_percent(3811), 50);
        assert_eq!(voltage_to_percent(3400), 0);

        // 0x1004 active charging
        let p = parse_hidpp20_battery(F_UNIFIED_BATTERY, &[72, 0, 1, 1]).unwrap();
        assert_eq!((p.percent, p.charge_state), (Some(72), ChargeState::Charging));

        // 0x1004 full on wireless/wired charger
        let p = parse_hidpp20_battery(F_UNIFIED_BATTERY, &[100, 0, 3, 1]).unwrap();
        assert_eq!((p.percent, p.charge_state), (Some(100), ChargeState::Full));

        // 0x1004 unplugged ignores stale complete flag
        let p = parse_hidpp20_battery(F_UNIFIED_BATTERY, &[100, 0, 3, 0]).unwrap();
        assert_eq!((p.percent, p.charge_state), (Some(100), ChargeState::Discharging));

        // 0x1000 status
        let p = parse_hidpp20_battery(F_BATTERY_STATUS, &[55, 0, 0]).unwrap();
        assert_eq!((p.percent, p.charge_state), (Some(55), ChargeState::Discharging));

        // 0x1001 voltage capped at 99% while actively charging
        let p = parse_hidpp20_battery(F_BATTERY_VOLTAGE, &[0x10, 0x60, 0x80]).unwrap();
        assert_eq!(p.percent, Some(99));
        assert_eq!(p.charge_state, ChargeState::Charging);

        // HID++ 1.0 register 0x0D
        let p = parse_hidpp10_register(REG_BATTERY_CHARGE, &[65, 0, 0x30]).unwrap();
        assert_eq!((p.percent, p.charge_state), (Some(65), ChargeState::Discharging));
    }

    #[test]
    fn mock_hidpp20_unified_battery_flow() {
        let ch = HidppChannel {
            key: "test".into(),
            vendor_id: 0x046D,
            product_id: 0xC547,
            connection: ConnectionKind::Receiver24G,
            slots: vec![1],
            allow_hidpp10: true,
            long_iface: fake_iface(0xFF00, 0x0002, 20),
            short_iface: Some(fake_iface(0xFF00, 0x0001, 7)),
        };

        // Replies match rotating SWIDs: 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x0A
        let replies = vec![
            // 1. getFeature(0x1004) fn=0 swid=0x0A -> index 0x07
            Some(vec![0x11, 1, 0x00, 0x0A, 0x07, 0, 0, 0]),
            // 2. getFeature(0x0005) fn=0 swid=0x0B -> index 0x03
            Some(vec![0x11, 1, 0x00, 0x0B, 0x03, 0, 0, 0]),
            // 3. name length fn=0 swid=0x0C -> len 5
            Some(vec![0x11, 1, 0x03, 0x0C, 5, 0, 0, 0]),
            // 4. name chunk fn=1 swid=0x0D -> "GPX 2"
            Some(vec![0x11, 1, 0x03, 0x1D, b'G', b'P', b'X', b' ', b'2']),
            // 5. device type fn=2 swid=0x0E -> 3 (mouse)
            Some(vec![0x11, 1, 0x03, 0x2E, 3, 0, 0, 0]),
            // 6. getFeature(0x0003) fn=0 swid=0x0F -> index 0x02
            Some(vec![0x11, 1, 0x00, 0x0F, 0x02, 0, 0, 0]),
            // 7. device info fn=0 swid=0x0A -> unit id deadbeef
            Some(vec![0x11, 1, 0x02, 0x0A, 1, 0xDE, 0xAD, 0xBE, 0xEF]),
            // 8. unified battery fn=1 swid=0x0B -> 84% discharging
            Some(vec![0x11, 1, 0x07, 0x1B, 84, 0, 0, 0]),
        ];

        let mut long = MockHidTransport::new(20, 16, hidpp_write_validator(true), replies);
        let mut short = MockHidTransport::new(7, 4, hidpp_write_validator(false), []);
        let mut caches = HashMap::new();

        let readings = poll_channel_with_transport(&ch, &mut long, Some(&mut short), &mut caches);
        assert_eq!(readings.len(), 1);
        let r = &readings[0];
        assert_eq!(r.device_id, "logi-unit-deadbeef");
        assert_eq!(r.display_name, "GPX 2");
        assert_eq!(r.kind, DeviceKind::Mouse);
        assert_eq!(r.percent, Some(84));
        assert_eq!(r.charge_state, ChargeState::Discharging);
        assert!(!r.asleep);
    }

    #[test]
    fn write_validator_blocks_unsafe_registers() {
        let v = hidpp_write_validator(false);
        assert!(v(&[0x10, 1, 0x81, 0x0D, 0, 0, 0]).is_ok());
        assert!(v(&[0x10, 1, 0x80, 0x0D, 0, 0, 0]).is_err()); // register write blocked
        assert!(v(&[0x10, 1, 0x81, 0xF1, 0, 0, 0]).is_err()); // arbitrary register blocked
    }
}
