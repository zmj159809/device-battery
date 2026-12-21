//! Extended AULA / Sonix / HFD 2.4 GHz receiver battery adapters:
//! - `0C45:FEFE` (`FF60:0061`, 33B, `MI_03`): AULA F87ProV2, MINI 60 HE PRO
//! - `0C45:FEFC` (`FF80:0001`, 33B, `MI_02|MI_03`): AULA F87 Pro V2 C (Mode B w/ identity gate),
//!   MINI60HE MAX / NOVA98 / LANGTU T87 Ultra (Mode C)
//! - `05AC:024F` (`FF60:0061`, 33B, `MI_03`):
//!   - AULA F99 MAX (2-packet `AA 10 18 00` + `AA 10 18 18` w/ identity & charging byte)
//!   - AULA F108Pro / F-NB98 / shared Sonix (`20 01` checksummed query)

use crate::BatteryProvider;
use core_model::{BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use hid_core::guard::{GuardedHidDevice, HidTransport, WriteValidator};
use hid_core::topology::{HidInterfaceInfo, discover_hid_topology};
use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const READ_TIMEOUT: Duration = Duration::from_millis(1200);
const MAX_READS: usize = 8;

const SONIX_AA1018_REQ: [u8; 33] = {
    let mut b = [0u8; 33];
    b[1] = 0xAA;
    b[2] = 0x10;
    b[3] = 0x18;
    b[4] = 0x00;
    b
};

const F99_REQ_18: [u8; 33] = {
    let mut b = [0u8; 33];
    b[1] = 0xAA;
    b[2] = 0x10;
    b[3] = 0x18;
    b[4] = 0x18;
    b[7] = 0x01;
    b
};

const F108_REQ_2001: [u8; 33] = {
    let mut b = [0u8; 33];
    b[1] = 0x20;
    b[2] = 0x01;
    b[32] = 0x21;
    b
};

const HFD_AULA_IDS: &[[u8; 4]] = &[
    [0xA6, 0x38, 0x12, 0x27], // 38A6:2712
    [0xA6, 0x38, 0x38, 0x27], // 38A6:2738
    [0xA6, 0x38, 0x47, 0x27], // 38A6:2747
];

const F99_IDENTITY: [u8; 4] = [0x45, 0x0C, 0x0A, 0x80];

const FEFE_PRODUCTS: &[(&str, &str)] = &[
    ("aula f87prov2d dongle", "AULA F87ProV2"),
    ("mini 60 he pro dongle", "AULA MINI 60 HE PRO"),
];

const FEFC_MODE_C_PRODUCTS: &[(&str, &str)] = &[
    ("mini60he max dongle", "AULA MINI60HE MAX"),
    ("aula nova98 dongle", "AULA NOVA98"),
    ("t87ultra-2.4g", "LANGTU T87 Ultra"),
];

const F108_PRODUCTS: &[(&str, &str)] = &[
    ("F108Pro Dongle", "AULA F108 Pro"),
    ("KB98 Dongle", "AULA F-NB98"),
    ("VK99Pro Wireless Receiver", "瓦尔基里 VK99 Pro"),
    ("VK 75 Wireless Receiver", "瓦尔基里 VK75"),
    ("VK-87 Wireless Receiver", "瓦尔基里 VK-87"),
    ("LT95PRO-2.4G", "狼途 LT95 Pro"),
    ("LT75PRO-2.4G", "狼途 LT75 Pro"),
    ("PD100M 2.4G", "PD100M 2.4G"),
    ("T88-2.4G", "狼途 T88"),
    ("GS3104T-PRO 2.4G", "GANSS GS3104T-PRO"),
    ("GS3108T-PRO 2.4G", "GANSS GS3108T-PRO"),
];

const F108_GENERIC_PRODUCTS: &[&str] = &["2.4G Dongle", "2.4G Wireless Keyboard"];

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Normalize a 32-byte payload (mock) or 33-byte Windows report (`[0x00, payload...]`) to 32 bytes.
pub fn strip_unnumbered_33(raw: &[u8]) -> Option<&[u8]> {
    match raw.len() {
        32 => Some(raw),
        33 if raw[0] == 0x00 => Some(&raw[1..]),
        _ => None,
    }
}

pub fn parse_aa1018_reply(raw: &[u8], require_hfd_id: bool) -> Option<u8> {
    let p = strip_unnumbered_33(raw)?;
    if p[..4] != [0x55, 0x10, 0x18, 0x00] {
        return None;
    }
    if require_hfd_id {
        let id: [u8; 4] = p[12..16].try_into().ok()?;
        if !HFD_AULA_IDS.contains(&id) {
            return None;
        }
    }
    let level = p[25];
    (1..=100).contains(&level).then_some(level)
}

pub fn parse_f99_exchange(first_raw: &[u8], second_raw: &[u8]) -> Option<(u8, ChargeState)> {
    let first = strip_unnumbered_33(first_raw)?;
    let second = strip_unnumbered_33(second_raw)?;
    if first[..4] != [0x55, 0x10, 0x18, 0x00]
        || second[..4] != [0x55, 0x10, 0x18, 0x18]
        || second[3..7] != [0x18, 0x00, 0x00, 0x01]
        || first[12..16] != F99_IDENTITY
    {
        return None;
    }
    let level = first[25];
    let charge = first[26];
    if !(1..=100).contains(&level) || !matches!(charge, 0 | 1) {
        return None;
    }
    let state = if charge == 1 && level < 100 {
        ChargeState::Charging
    } else if charge == 1 && level == 100 {
        ChargeState::Full
    } else {
        ChargeState::Discharging
    };
    Some((level, state))
}

pub fn parse_f108_reply(raw: &[u8]) -> Option<u8> {
    let p = strip_unnumbered_33(raw)?;
    if p[..3] != [0x20, 0x01, 0x00] {
        return None;
    }
    let sum: u8 = p[..31].iter().copied().fold(0u8, u8::wrapping_add);
    if p[31] != sum {
        return None;
    }
    let level = p[3];
    (1..=100).contains(&level).then_some(level)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SonixProtocol {
    FefeAa1018,
    FefcModeB,
    FefcModeC,
    F99Max,
    F108Pro { allow_aa1018_fallback: bool },
}

#[derive(Debug, Clone)]
pub struct SonixCandidate {
    pub protocol: SonixProtocol,
    pub display_name: String,
    pub iface: HidInterfaceInfo,
}

fn is_report_33(info: &HidInterfaceInfo) -> bool {
    info.input_report_len == 33 && info.output_report_len == 33
}

fn is_report_65(info: &HidInterfaceInfo) -> bool {
    info.input_report_len == 65 && info.output_report_len == 65
}

fn has_valid_parent(info: &HidInterfaceInfo) -> bool {
    info.physical_parent_id
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty())
}

/// Strictly match supported extended AULA / Sonix / HFD 2.4 GHz receivers.
pub fn discover_sonix_candidates(interfaces: &[HidInterfaceInfo]) -> Vec<SonixCandidate> {
    let mut by_parent: BTreeMap<String, Vec<&HidInterfaceInfo>> = BTreeMap::new();
    for info in interfaces {
        if !matches!(
            (info.vendor_id, info.product_id),
            (0x0C45, 0xFEFE) | (0x0C45, 0xFEFC) | (0x05AC, 0x024F)
        ) {
            continue;
        }
        if !has_valid_parent(info) {
            continue;
        }
        by_parent
            .entry(info.physical_parent_id.clone().unwrap())
            .or_default()
            .push(info);
    }

    let mut out = Vec::new();
    for (_parent, items) in by_parent {
        let vid = items[0].vendor_id;
        let pid = items[0].product_id;

        match (vid, pid) {
            (0x0C45, 0xFEFE) => {
                let matches: Vec<_> = items
                    .iter()
                    .copied()
                    .filter(|i| {
                        i.usage_page == 0xFF60
                            && i.usage == 0x0061
                            && i.interface_number == Some(3)
                            && is_report_33(i)
                    })
                    .collect();
                if matches.len() == 1 {
                    let prod = matches[0]
                        .product
                        .as_deref()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    if let Some((_, name)) = FEFE_PRODUCTS.iter().find(|(k, _)| *k == prod) {
                        out.push(SonixCandidate {
                            protocol: SonixProtocol::FefeAa1018,
                            display_name: (*name).to_string(),
                            iface: matches[0].clone(),
                        });
                    }
                }
            }
            (0x0C45, 0xFEFC) => {
                let matches: Vec<_> = items
                    .iter()
                    .copied()
                    .filter(|i| {
                        i.usage_page == 0xFF80
                            && i.usage == 0x0001
                            && matches!(i.interface_number, Some(2) | Some(3))
                            && is_report_33(i)
                    })
                    .collect();
                if matches.len() == 1 {
                    let prod = matches[0]
                        .product
                        .as_deref()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    if let Some((_, name)) = FEFC_MODE_C_PRODUCTS.iter().find(|(k, _)| *k == prod) {
                        out.push(SonixCandidate {
                            protocol: SonixProtocol::FefcModeC,
                            display_name: (*name).to_string(),
                            iface: matches[0].clone(),
                        });
                    } else if prod.starts_with("aula f87prov2") && prod.contains("dongle") {
                        out.push(SonixCandidate {
                            protocol: SonixProtocol::FefcModeB,
                            display_name: "AULA F87 Pro V2 C".to_string(),
                            iface: matches[0].clone(),
                        });
                    }
                }
            }
            (0x05AC, 0x024F) => {
                let mi3: Vec<_> = items
                    .iter()
                    .copied()
                    .filter(|i| {
                        i.usage_page == 0xFF60
                            && i.usage == 0x0061
                            && i.interface_number == Some(3)
                            && is_report_33(i)
                    })
                    .collect();
                if mi3.len() != 1 {
                    continue;
                }
                let info = mi3[0];
                let prod = info.product.as_deref().unwrap_or("").trim();
                let has_mi4_65 = items.iter().any(|i| {
                    i.usage_page == 0xFF60
                        && i.usage == 0x0061
                        && i.interface_number == Some(4)
                        && is_report_65(i)
                });

                if prod == "F99 MAX Dongle" {
                    out.push(SonixCandidate {
                        protocol: SonixProtocol::F99Max,
                        display_name: "AULA F99 MAX".to_string(),
                        iface: info.clone(),
                    });
                } else if let Some((_, name)) = F108_PRODUCTS.iter().find(|(k, _)| *k == prod) {
                    let allow_fallback = prod != "F108Pro Dongle" && prod != "VK99Pro Wireless Receiver";
                    out.push(SonixCandidate {
                        protocol: SonixProtocol::F108Pro {
                            allow_aa1018_fallback: allow_fallback,
                        },
                        display_name: (*name).to_string(),
                        iface: info.clone(),
                    });
                } else if F108_GENERIC_PRODUCTS.contains(&prod) && has_mi4_65 {
                    out.push(SonixCandidate {
                        protocol: SonixProtocol::F108Pro {
                            allow_aa1018_fallback: prod == "2.4G Wireless Keyboard",
                        },
                        display_name: "2.4G 无线键盘 (05AC:024F)".to_string(),
                        iface: info.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    out
}

pub fn sonix_write_validator() -> WriteValidator {
    Box::new(|frame: &[u8]| {
        if frame == SONIX_AA1018_REQ || frame == F99_REQ_18 || frame == F108_REQ_2001 {
            Ok(())
        } else {
            Err("only fixed read-only AULA/Sonix 33-byte battery frames are allowed".into())
        }
    })
}

fn read_one_32(transport: &mut dyn HidTransport) -> Option<Vec<u8>> {
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut buf = [0u8; 64];
    for _ in 0..MAX_READS {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remain = deadline.saturating_duration_since(now);
        let Ok(n) = transport.read_input(&mut buf, remain) else {
            break;
        };
        if n == 0 {
            break;
        }
        if n == 32 || n == 33 {
            return Some(buf[..n].to_vec());
        }
    }
    None
}

pub fn poll_sonix_with_transport(
    cand: &SonixCandidate,
    transport: &mut dyn HidTransport,
) -> Option<BatteryReading> {
    let (percent, charge_state) = match cand.protocol {
        SonixProtocol::FefeAa1018 | SonixProtocol::FefcModeC => {
            if transport.write_output(&SONIX_AA1018_REQ).ok()? != 33 {
                return None;
            }
            let raw = read_one_32(transport)?;
            let pct = parse_aa1018_reply(&raw, false)?;
            (pct, ChargeState::Unknown)
        }
        SonixProtocol::FefcModeB => {
            if transport.write_output(&SONIX_AA1018_REQ).ok()? != 33 {
                return None;
            }
            let raw = read_one_32(transport)?;
            let pct = parse_aa1018_reply(&raw, true)?;
            (pct, ChargeState::Unknown)
        }
        SonixProtocol::F99Max => {
            if transport.write_output(&SONIX_AA1018_REQ).ok()? != 33 {
                return None;
            }
            let first = read_one_32(transport)?;
            let first_p = strip_unnumbered_33(&first)?;
            if first_p[..4] != [0x55, 0x10, 0x18, 0x00] || first_p[12..16] != F99_IDENTITY {
                return None;
            }
            if transport.write_output(&F99_REQ_18).ok()? != 33 {
                return None;
            }
            let second = read_one_32(transport)?;
            parse_f99_exchange(&first, &second)?
        }
        SonixProtocol::F108Pro {
            allow_aa1018_fallback,
        } => {
            if transport.write_output(&F108_REQ_2001).ok()? != 33 {
                return None;
            }
            let parsed = read_one_32(transport).and_then(|raw| parse_f108_reply(&raw));
            if let Some(pct) = parsed {
                (pct, ChargeState::Unknown)
            } else if allow_aa1018_fallback {
                if transport.write_output(&SONIX_AA1018_REQ).ok()? != 33 {
                    return None;
                }
                let raw = read_one_32(transport)?;
                (parse_aa1018_reply(&raw, false)?, ChargeState::Unknown)
            } else {
                return None;
            }
        }
    };

    Some(BatteryReading {
        device_id: format!(
            "aula-sonix-{:04x}-{:04x}",
            cand.iface.vendor_id, cand.iface.product_id
        ),
        display_name: cand.display_name.clone(),
        kind: DeviceKind::Keyboard,
        connection: ConnectionKind::Receiver24G,
        percent: Some(percent),
        charge_state,
        voltage_mv: None,
        asleep: false,
        vendor_id: Some(cand.iface.vendor_id),
        product_id: Some(cand.iface.product_id),
        provider: "aula_sonix".into(),
        confirmed_at_unix: unix_now(),
    })
}

pub struct AulaSonixProvider;

impl Default for AulaSonixProvider {
    fn default() -> Self {
        Self
    }
}

impl AulaSonixProvider {
    pub fn new() -> Self {
        Self
    }
}

impl BatteryProvider for AulaSonixProvider {
    fn id(&self) -> &'static str {
        "aula_sonix"
    }

    fn poll(&mut self) -> Vec<BatteryReading> {
        let Ok(scan) = discover_hid_topology() else {
            return Vec::new();
        };
        let candidates = discover_sonix_candidates(&scan.interfaces);
        let mut out = Vec::new();
        for cand in &candidates {
            let Ok(mut dev) = GuardedHidDevice::open(
                &cand.iface,
                None,
                33,
                2,
                sonix_write_validator(),
            ) else {
                continue;
            };
            if let Some(reading) = poll_sonix_with_transport(cand, &mut dev) {
                out.push(reading);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hid_core::guard::MockHidTransport;

    fn make_iface(vid: u16, pid: u16, mi: u8, up: u16, u: u16, len: u16, product: &str) -> HidInterfaceInfo {
        HidInterfaceInfo {
            path: format!(r"\\?\hid#vid_{vid:04x}&pid_{pid:04x}&mi_{mi:02x}"),
            vendor_id: vid,
            product_id: pid,
            version_number: 0x0100,
            manufacturer: None,
            product: Some(product.into()),
            interface_number: Some(mi),
            physical_parent_id: Some(format!("pnp:usb\\vid_{vid:04x}&pid_{pid:04x}\\1")),
            dev_instance_id: None,
            usage_page: up,
            usage: u,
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
    fn parses_fefe_fefc_f99_and_f108_frames() {
        // 0C45:FEFE / 0C45:FEFC 33-byte reply with leading report ID 0x00
        let mut aa = vec![0u8; 33];
        aa[1..5].copy_from_slice(&[0x55, 0x10, 0x18, 0x00]);
        aa[13..17].copy_from_slice(&[0xA6, 0x38, 0x47, 0x27]);
        aa[26] = 88;
        assert_eq!(parse_aa1018_reply(&aa, false), Some(88));
        assert_eq!(parse_aa1018_reply(&aa, true), Some(88));
        aa[13] = 0x00;
        assert_eq!(parse_aa1018_reply(&aa, true), None);

        // F99 MAX 2-packet exchange
        let mut f1 = vec![0u8; 32];
        f1[..4].copy_from_slice(&[0x55, 0x10, 0x18, 0x00]);
        f1[12..16].copy_from_slice(&F99_IDENTITY);
        f1[25] = 63;
        f1[26] = 1;
        let mut f2 = vec![0u8; 32];
        f2[..7].copy_from_slice(&[0x55, 0x10, 0x18, 0x18, 0x00, 0x00, 0x01]);
        assert_eq!(parse_f99_exchange(&f1, &f2), Some((63, ChargeState::Charging)));

        // F108 Pro checksummed reply
        let mut f108 = vec![0u8; 32];
        f108[..4].copy_from_slice(&[0x20, 0x01, 0x00, 87]);
        f108[31] = f108[..31].iter().copied().fold(0u8, u8::wrapping_add);
        assert_eq!(parse_f108_reply(&f108), Some(87));
        f108[31] ^= 0xFF;
        assert_eq!(parse_f108_reply(&f108), None);
    }

    #[test]
    fn mock_f99_and_fefe_flows_pass_strict_gates() {
        let fefe = make_iface(0x0C45, 0xFEFE, 3, 0xFF60, 0x0061, 33, "AULA F87ProV2D Dongle");
        let cands = discover_sonix_candidates(&[fefe]);
        assert_eq!(cands.len(), 1);
        let mut reply = vec![0u8; 33];
        reply[1..5].copy_from_slice(&[0x55, 0x10, 0x18, 0x00]);
        reply[26] = 79;
        let mut mock = MockHidTransport::new(33, 2, sonix_write_validator(), [Some(reply)]);
        let r = poll_sonix_with_transport(&cands[0], &mut mock).unwrap();
        assert_eq!((r.percent, r.display_name.as_str()), (Some(79), "AULA F87ProV2"));

        let f99 = make_iface(0x05AC, 0x024F, 3, 0xFF60, 0x0061, 33, "F99 MAX Dongle");
        let cands = discover_sonix_candidates(&[f99]);
        assert_eq!(cands.len(), 1);
        let mut p1 = vec![0u8; 32];
        p1[..4].copy_from_slice(&[0x55, 0x10, 0x18, 0x00]);
        p1[12..16].copy_from_slice(&F99_IDENTITY);
        p1[25] = 92;
        p1[26] = 0;
        let mut p2 = vec![0u8; 32];
        p2[..7].copy_from_slice(&[0x55, 0x10, 0x18, 0x18, 0x00, 0x00, 0x01]);
        let mut mock = MockHidTransport::new(33, 2, sonix_write_validator(), [Some(p1), Some(p2)]);
        let r = poll_sonix_with_transport(&cands[0], &mut mock).unwrap();
        assert_eq!((r.percent, r.charge_state), (Some(92), ChargeState::Discharging));
    }
}
