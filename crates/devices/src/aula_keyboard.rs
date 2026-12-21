//! AULA / shared CompX BY 20-byte keyboard battery adapter.
//!
//! Primary target: `3554:FA09` ("2.4G Wireless Receiver") verified on the user's keyboard:
//! - Requires a unique `FF04:0002` marker collection AND a unique `FF02:0002` transport
//!   collection on the same non-empty USB physical parent.
//! - Transport must prove exact `input_report_len == 20`, `output_report_len == 20`,
//!   and single Report ID `0x13` in both directions.
//! - **Strictly rejects** `FF04:0002` Feature `0x06` (8B) before opening (proven fake 100%).
//! - Strictly rejects echoed query frames and `percent == 0` asleep placeholders.

use crate::BatteryProvider;
use core_model::{BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use hid_core::guard::{GuardedHidDevice, HidTransport, WriteValidator};
use hid_core::topology::{HidInterfaceInfo, ReportIdCap, discover_hid_topology};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const BY_VID: u16 = 0x3554;
pub const BY_FA09_PID: u16 = 0xFA09;
const BY_REPORT_ID: u8 = 0x13;
const BY_REPORT_LEN: usize = 20;
const READ_TIMEOUT: Duration = Duration::from_millis(2200);
const MAX_READS: usize = 12;

const ALLOWED_RECEIVER_NAMES: &[&str] = &["2.4G Wireless Receiver", "MCHOSE 2.4G Wireless"];

const MODEL_CODES: &[(&[u8; 6], &str)] = &[
    (&[0x03, 0x00, 0x00, 0x00, 0x02, 0x1C], "MCHOSE G87"),
    (&[0x03, 0x00, 0x00, 0x00, 0x00, 0x77], "MCHOSE K99"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0xDF], "MCHOSE K99 V2"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0x32], "MCHOSE G98"),
    (&[0x03, 0x00, 0x00, 0x00, 0x00, 0xD6], "MCHOSE X75"),
    (&[0x0A, 0x00, 0x00, 0x00, 0x00, 0x03], "MCHOSE G98 Pro"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0xC6], "MCHOSE X75 V2"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0x15], "MCHOSE G75 Pro"),
    (&[0x0A, 0x00, 0x00, 0x00, 0x00, 0x18], "MCHOSE G98 V2"),
    (&[0x0A, 0x00, 0x00, 0x00, 0x00, 0x2B], "MCHOSE UT98"),
    (&[0x0A, 0x00, 0x00, 0x00, 0x00, 0x01], "MCHOSE Z75"),
    (&[0x0A, 0x00, 0x00, 0x00, 0x00, 0x09], "MCHOSE Z75S"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0xC7], "MCHOSE KX75"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0x74], "MCHOSE GX87"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0xED], "MCHOSE GX87 V2"),
    (&[0x03, 0x00, 0x00, 0x00, 0x01, 0x35], "MCHOSE K87"),
    (&[0x03, 0x00, 0x00, 0x00, 0x03, 0x35], "MCHOSE G75 V2"),
    (&[0x0A, 0x00, 0x00, 0x00, 0x00, 0x34], "MCHOSE G87 V2"),
];

pub const IDENTITY_REQUEST: [u8; 20] = [
    0x13, 0x05, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x19,
];

pub const BATTERY_REQUEST: [u8; 20] = [
    0x13, 0x4A, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x5E,
];

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Strict allowlist permitting only the two exact read-only 20-byte BY queries.
pub fn by_write_validator() -> WriteValidator {
    Box::new(|frame: &[u8]| {
        if frame == IDENTITY_REQUEST || frame == BATTERY_REQUEST {
            Ok(())
        } else {
            Err("only exact BY 0x05 identity and 0x4A battery read frames are allowed".into())
        }
    })
}

fn has_single_report_13(caps: &[ReportIdCap]) -> bool {
    caps.len() == 1 && caps[0].report_id == BY_REPORT_ID
}

fn is_proven_by_transport(info: &HidInterfaceInfo) -> bool {
    !info.path.is_empty()
        && info.input_report_len as usize == BY_REPORT_LEN
        && info.output_report_len as usize == BY_REPORT_LEN
        && has_single_report_13(&info.input_reports)
        && has_single_report_13(&info.output_reports)
}

fn is_forbidden_feature06_only(info: &HidInterfaceInfo) -> bool {
    info.vendor_id == BY_VID
        && info.product_id == BY_FA09_PID
        && info.usage_page == 0xFF04
        && info.usage == 0x0002
        && info.input_report_len == 0
        && info.output_report_len == 0
        && info.feature_report_len == 8
        && info.feature_reports.len() == 1
        && info.feature_reports[0].report_id == 0x06
}

fn is_allowed_receiver_name(name: Option<&str>) -> bool {
    name.is_some_and(|n| ALLOWED_RECEIVER_NAMES.contains(&n))
}

#[derive(Debug, Clone)]
pub struct ByCandidate {
    pub key: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub transport: HidInterfaceInfo,
}

/// Locate eligible `3554:FA09` BY 20B transports with strict physical-parent & Feature-06 gates.
pub fn discover_fa09_candidates(interfaces: &[HidInterfaceInfo]) -> Vec<ByCandidate> {
    let mut groups: BTreeMap<String, Vec<&HidInterfaceInfo>> = BTreeMap::new();
    for info in interfaces {
        if info.vendor_id != BY_VID || info.product_id != BY_FA09_PID {
            continue;
        }
        let Some(parent) = info.physical_parent_id.as_ref().filter(|p| !p.trim().is_empty()) else {
            continue;
        };
        groups.entry(parent.clone()).or_default().push(info);
    }

    let mut out = Vec::new();
    for (parent, items) in groups {
        let markers: Vec<&HidInterfaceInfo> = items
            .iter()
            .copied()
            .filter(|i| i.usage_page == 0xFF04 && i.usage == 0x0002)
            .collect();
        if markers.len() != 1 || !is_allowed_receiver_name(markers[0].product.as_deref()) {
            continue;
        }

        let by_transports: Vec<&HidInterfaceInfo> = items
            .iter()
            .copied()
            .filter(|i| {
                ((i.usage_page == 0xFF02 && i.usage == 0x0002)
                    || (i.usage_page == 0xFF04 && i.usage == 0x0002))
                    && is_proven_by_transport(i)
            })
            .collect();

        // Must be exactly one proven BY transport; never fall back to Feature 0x06.
        if by_transports.len() != 1 {
            continue;
        }
        let chosen = by_transports[0];
        if is_forbidden_feature06_only(chosen) {
            continue;
        }
        if !is_allowed_receiver_name(chosen.product.as_deref()) {
            continue;
        }

        out.push(ByCandidate {
            key: parent,
            vendor_id: BY_VID,
            product_id: BY_FA09_PID,
            transport: chosen.clone(),
        });
    }
    out
}

fn extract_payload(reply: &[u8], command: u8) -> Option<&[u8]> {
    if reply.len() != BY_REPORT_LEN {
        return None;
    }
    if reply[..4] != [BY_REPORT_ID, command, 0x01, 0x00] {
        return None;
    }
    if reply == IDENTITY_REQUEST || reply == BATTERY_REQUEST {
        return None;
    }
    Some(&reply[5..19])
}

pub fn parse_identity_model(reply: &[u8]) -> Option<&'static str> {
    let payload = extract_payload(reply, 0x05)?;
    let code: &[u8; 6] = payload.get(..6)?.try_into().ok()?;
    MODEL_CODES
        .iter()
        .find_map(|(known, name)| (*known == code).then_some(*name))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByBatteryOutcome {
    Reading {
        percent: u8,
        charge_state: ChargeState,
    },
    AsleepZero,
}

fn checksum_valid(reply: &[u8]) -> bool {
    reply.len() == BY_REPORT_LEN
        && reply[BY_REPORT_LEN - 1]
            == reply[..BY_REPORT_LEN - 1]
                .iter()
                .fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Parse a 20-byte BY battery reply (either `0x4A` response or `0x0A`/`0x05` async push).
///
/// Known M HUB models trust the flag byte unconditionally. Generic `3554:FA09` firmware
/// (e.g. model code `03 00 00 00 00 8F`, verified live returning `flags = 0x10` while charging)
/// only promotes `Charging`/`Full` when the 20-byte additive checksum and nibble range validate,
/// leaving `0x00` as `Unknown`.
pub fn parse_by_battery_reply(reply: &[u8], known_model: bool) -> Option<ByBatteryOutcome> {
    if reply.len() != BY_REPORT_LEN {
        return None;
    }
    let (level, flags) = if reply[0] == BY_REPORT_ID && reply[1] == 0x0A && reply[5] == 0x05 {
        (reply[6], reply[7])
    } else {
        let p = extract_payload(reply, 0x4A)?;
        (p[0], p[1])
    };

    if level > 100 {
        return None;
    }
    if level == 0 {
        return Some(ByBatteryOutcome::AsleepZero);
    }

    let full = flags & 0x0F;
    let charge = flags >> 4;

    if !known_model {
        let charge_state = if checksum_valid(reply)
            && matches!(full, 0 | 1)
            && matches!(charge, 0 | 1)
        {
            if charge == 1 && level < 100 {
                ChargeState::Charging
            } else if full == 1 && level == 100 {
                ChargeState::Full
            } else {
                ChargeState::Unknown
            }
        } else {
            ChargeState::Unknown
        };
        return Some(ByBatteryOutcome::Reading {
            percent: level,
            charge_state,
        });
    }

    if !matches!(full, 0 | 1) || !matches!(charge, 0 | 1) {
        return None;
    }
    let charge_state = if charge == 1 && level < 100 {
        ChargeState::Charging
    } else if full == 1 && level == 100 {
        ChargeState::Full
    } else {
        ChargeState::Discharging
    };
    Some(ByBatteryOutcome::Reading {
        percent: level,
        charge_state,
    })
}

#[derive(Debug, Default)]
struct CachedIdentity {
    /// `Some(Some(name))` = known model; `Some(None)` = firmware answered unknown / ignored.
    model: Option<Option<&'static str>>,
    silent_attempts: u32,
    next_retry_at: Option<Instant>,
}

/// Poll one `3554:FA09` transport (real or mock).
pub fn poll_fa09_with_transport(
    candidate: &ByCandidate,
    transport: &mut dyn HidTransport,
    known_model: Option<&'static str>,
    try_identify: bool,
) -> (Option<BatteryReading>, Option<Option<&'static str>>) {
    let mut resolved_model: Option<Option<&'static str>> = known_model.map(Some);

    if try_identify && resolved_model.is_none() {
        if let Ok(written) = transport.write_output(&IDENTITY_REQUEST)
            && written == IDENTITY_REQUEST.len()
        {
            let mut buf = [0u8; 32];
            for _ in 0..MAX_READS {
                let Ok(n) = transport.read_input(&mut buf, Duration::from_millis(600)) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                if let Some(model) = parse_identity_model(&buf[..n]) {
                    resolved_model = Some(Some(model));
                    break;
                }
                if extract_payload(&buf[..n], 0x05).is_some() {
                    resolved_model = Some(None);
                    break;
                }
            }
        }
    }

    let is_known_model = matches!(resolved_model, Some(Some(_)));
    let display_name = match resolved_model {
        Some(Some(name)) => format!("{name} (3554:FA09)"),
        _ => "狼蛛 / 2.4G 无线键盘 (3554:FA09)".to_string(),
    };
    let device_id = format!("by-{:04x}-{:04x}", candidate.vendor_id, candidate.product_id);

    let written = match transport.write_output(&BATTERY_REQUEST) {
        Ok(w) if w == BATTERY_REQUEST.len() => w,
        _ => return (None, resolved_model),
    };
    let _ = written;

    let deadline = Instant::now() + READ_TIMEOUT;
    let mut buf = [0u8; 32];
    for _ in 0..MAX_READS {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remain = deadline.saturating_duration_since(now).min(Duration::from_millis(1200));
        let Ok(n) = transport.read_input(&mut buf, remain) else {
            break;
        };
        if n == 0 {
            break;
        }
        match parse_by_battery_reply(&buf[..n], is_known_model) {
            Some(ByBatteryOutcome::Reading {
                percent,
                charge_state,
            }) => {
                return (
                    Some(BatteryReading {
                        device_id,
                        display_name,
                        kind: DeviceKind::Keyboard,
                        connection: ConnectionKind::Receiver24G,
                        percent: Some(percent),
                        charge_state,
                        voltage_mv: None,
                        asleep: false,
                        vendor_id: Some(candidate.vendor_id),
                        product_id: Some(candidate.product_id),
                        provider: "aula_by_fa09".into(),
                        confirmed_at_unix: unix_now(),
                    }),
                    resolved_model,
                );
            }
            Some(ByBatteryOutcome::AsleepZero) => {
                return (
                    Some(BatteryReading {
                        device_id,
                        display_name,
                        kind: DeviceKind::Keyboard,
                        connection: ConnectionKind::Receiver24G,
                        percent: None,
                        charge_state: ChargeState::Unknown,
                        voltage_mv: None,
                        asleep: true,
                        vendor_id: Some(candidate.vendor_id),
                        product_id: Some(candidate.product_id),
                        provider: "aula_by_fa09".into(),
                        confirmed_at_unix: 0,
                    }),
                    resolved_model,
                );
            }
            None => continue,
        }
    }

    // Silent timeout while receiver is attached -> mark asleep so scheduler preserves last reading.
    (
        Some(BatteryReading {
            device_id,
            display_name,
            kind: DeviceKind::Keyboard,
            connection: ConnectionKind::Receiver24G,
            percent: None,
            charge_state: ChargeState::Unknown,
            voltage_mv: None,
            asleep: true,
            vendor_id: Some(candidate.vendor_id),
            product_id: Some(candidate.product_id),
            provider: "aula_by_fa09".into(),
            confirmed_at_unix: 0,
        }),
        resolved_model,
    )
}

/// Extension hook descriptor for future AULA families (`0C45:FEFE`, `05AC:024F`, etc.).
pub struct AulaFamilySpec {
    pub vendor_id: u16,
    pub product_id: u16,
    pub name: &'static str,
    pub usage_page: u16,
    pub usage: u16,
}

pub const EXTENSIBLE_AULA_FAMILIES: &[AulaFamilySpec] = &[
    AulaFamilySpec {
        vendor_id: 0x0C45,
        product_id: 0xFEFE,
        name: "AULA F87ProV2 / MINI 60 HE PRO",
        usage_page: 0xFF60,
        usage: 0x0061,
    },
    AulaFamilySpec {
        vendor_id: 0x05AC,
        product_id: 0x024F,
        name: "AULA F108Pro / F99 MAX / F-NB98",
        usage_page: 0xFF60,
        usage: 0x0061,
    },
];

/// Production AULA / `3554:FA09` keyboard battery provider.
pub struct AulaKeyboardProvider {
    identities: HashMap<String, CachedIdentity>,
}

impl Default for AulaKeyboardProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AulaKeyboardProvider {
    pub fn new() -> Self {
        Self {
            identities: HashMap::new(),
        }
    }
}

impl BatteryProvider for AulaKeyboardProvider {
    fn id(&self) -> &'static str {
        "aula_by_fa09"
    }

    fn poll(&mut self) -> Vec<BatteryReading> {
        let Ok(scan) = discover_hid_topology() else {
            return Vec::new();
        };
        let candidates = discover_fa09_candidates(&scan.interfaces);
        let active: HashSet<String> = candidates.iter().map(|c| c.key.clone()).collect();
        self.identities.retain(|k, _| active.contains(k));

        let mut readings = Vec::new();
        for cand in &candidates {
            let entry = self.identities.entry(cand.key.clone()).or_default();
            let now = Instant::now();
            let try_identify = entry.model.is_none()
                && entry.next_retry_at.is_none_or(|t| now >= t);

            let Ok(mut dev) = GuardedHidDevice::open(
                &cand.transport,
                Some(BY_REPORT_ID),
                BY_REPORT_LEN,
                2,
                by_write_validator(),
            ) else {
                continue;
            };

            let known = entry.model.flatten();
            let (reading, resolved) =
                poll_fa09_with_transport(cand, &mut dev, known, try_identify);

            if let Some(res) = resolved {
                entry.model = Some(res);
                entry.next_retry_at = None;
            } else if try_identify {
                entry.silent_attempts = entry.silent_attempts.saturating_add(1);
                let shift = entry.silent_attempts.saturating_sub(1).min(5);
                let secs = (60u64 << shift).min(1800);
                entry.next_retry_at = Some(now + Duration::from_secs(secs));
            }

            if let Some(r) = reading {
                readings.push(r);
            }
        }

        readings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hid_core::guard::MockHidTransport;

    fn fa09_iface(
        usage_page: u16,
        usage: u16,
        in_len: u16,
        out_len: u16,
        feat_len: u16,
        id: u8,
    ) -> HidInterfaceInfo {
        let cap = |len| {
            vec![ReportIdCap {
                report_id: id,
                proven_bytes: len,
                value_caps: 1,
                button_caps: 0,
            }]
        };
        HidInterfaceInfo {
            path: format!(r"\\?\hid#vid_3554&pid_fa09&mi_01#{usage_page:04x}"),
            vendor_id: BY_VID,
            product_id: BY_FA09_PID,
            version_number: 0x2007,
            manufacturer: Some("Compx".into()),
            product: Some("2.4G Wireless Receiver".into()),
            interface_number: Some(1),
            physical_parent_id: Some("pnp:usb\\vid_3554&pid_fa09\\9&12e7bd63&0&4".into()),
            dev_instance_id: None,
            usage_page,
            usage,
            input_report_len: in_len,
            output_report_len: out_len,
            feature_report_len: feat_len,
            input_reports: if in_len > 0 { cap(in_len) } else { vec![] },
            output_reports: if out_len > 0 { cap(out_len) } else { vec![] },
            feature_reports: if feat_len > 0 { cap(feat_len) } else { vec![] },
            has_battery_usage: false,
        }
    }

    #[test]
    fn selects_ff02_transport_and_rejects_feature06_only() {
        let ff02 = fa09_iface(0xFF02, 0x0002, 20, 20, 0, 0x13);
        let ff04_feat = fa09_iface(0xFF04, 0x0002, 0, 0, 8, 0x06);

        let found = discover_fa09_candidates(&[ff02, ff04_feat.clone()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].transport.usage_page, 0xFF02);

        // Feature 0x06 alone must be strictly rejected
        let rejected = discover_fa09_candidates(&[ff04_feat]);
        assert!(rejected.is_empty());
    }

    #[test]
    fn rejects_echo_and_zero_percent_sleep_and_parses_generic_reply() {
        assert_eq!(parse_by_battery_reply(&BATTERY_REQUEST, false), None);

        let mut zero = [0u8; 20];
        zero[..7].copy_from_slice(&[0x13, 0x4A, 0x01, 0x00, 0x02, 0, 0]);
        assert_eq!(
            parse_by_battery_reply(&zero, false),
            Some(ByBatteryOutcome::AsleepZero)
        );

        let mut valid = [0u8; 20];
        valid[..7].copy_from_slice(&[0x13, 0x4A, 0x01, 0x00, 0x02, 68, 0x10]);
        // Bad checksum on generic FA09 keeps charging Unknown
        assert_eq!(
            parse_by_battery_reply(&valid, false),
            Some(ByBatteryOutcome::Reading {
                percent: 68,
                charge_state: ChargeState::Unknown
            })
        );
        // Live captured generic 3554:FA09 charging reply (47%, flags=0x10, sum=0x9F)
        let mut live_4a = [0u8; 20];
        live_4a[..7].copy_from_slice(&[0x13, 0x4A, 0x01, 0x00, 0x02, 0x2F, 0x10]);
        live_4a[19] = 0x9F;
        assert_eq!(
            parse_by_battery_reply(&live_4a, false),
            Some(ByBatteryOutcome::Reading {
                percent: 47,
                charge_state: ChargeState::Charging
            })
        );
        // Live captured generic 3554:FA09 async 0x0A push (47%, flags=0x10, sum=0x66)
        let mut live_0a = [0u8; 20];
        live_0a[..8].copy_from_slice(&[0x13, 0x0A, 0x01, 0x00, 0x04, 0x05, 0x2F, 0x10]);
        live_0a[19] = 0x66;
        assert_eq!(
            parse_by_battery_reply(&live_0a, false),
            Some(ByBatteryOutcome::Reading {
                percent: 47,
                charge_state: ChargeState::Charging
            })
        );
        // Known model honors charge nibble even without checksum gate
        assert_eq!(
            parse_by_battery_reply(&valid, true),
            Some(ByBatteryOutcome::Reading {
                percent: 68,
                charge_state: ChargeState::Charging
            })
        );
    }

    #[test]
    fn mock_fa09_poll_reads_generic_battery_and_ignores_echo() {
        let cand = ByCandidate {
            key: "pnp:test".into(),
            vendor_id: BY_VID,
            product_id: BY_FA09_PID,
            transport: fa09_iface(0xFF02, 0x0002, 20, 20, 0, 0x13),
        };
        let mut reply = vec![0u8; 20];
        reply[..7].copy_from_slice(&[0x13, 0x4A, 0x01, 0x00, 0x02, 81, 0x00]);
        let mut mock = MockHidTransport::new(
            20,
            2,
            by_write_validator(),
            [Some(BATTERY_REQUEST.to_vec()), Some(reply)],
        );

        let (reading, _) = poll_fa09_with_transport(&cand, &mut mock, None, false);
        let r = reading.expect("reading should be returned");
        assert_eq!(r.percent, Some(81));
        assert_eq!(r.charge_state, ChargeState::Unknown);
        assert_eq!(r.kind, DeviceKind::Keyboard);
        assert!(!r.asleep);
    }
}
