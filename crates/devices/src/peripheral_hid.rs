use crate::BatteryProvider;
use core_model::{BatteryReading, ChargeState, ConnectionKind, DeviceKind};
use hid_core::guard::{GuardedHidDevice, HidTransport, PassiveHidReader, WriteValidator};
use hid_core::topology::{HidInterfaceInfo, discover_hid_topology};
use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct PeripheralHid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Model {
    Atk,
    HyperX,
    Vgn,
    DualSense,
    Edge,
    DualShock,
}

#[derive(Debug, PartialEq, Eq)]
struct Sample {
    percent: u8,
    state: ChargeState,
    mv: Option<u16>,
}

fn receiver_reports_match(info: &HidInterfaceInfo, id: u8, len: u16) -> bool {
    info.input_report_len == len
        && info.output_report_len == len
        && [&info.input_reports, &info.output_reports]
            .iter()
            .all(|caps| {
                caps.iter()
                    .any(|r| r.report_id == id && r.proven_bytes == len)
            })
}

fn identify(info: &HidInterfaceInfo) -> Option<(Model, ConnectionKind)> {
    let parent = info.physical_parent_id.as_deref().unwrap_or_default();
    let usb = parent.starts_with(&format!(
        "pnp:usb\\vid_{:04x}&pid_{:04x}\\",
        info.vendor_id, info.product_id
    ));
    let (model, id, len) = match (info.vendor_id, info.product_id, info.usage_page, info.usage) {
        (0x373b, 0x1278, 0xff02, 2) => (Model::Atk, 8, 17),
        (0x03f0, 0x098d, 0xff43, 0x0202)
            if info.feature_report_len == 0
                && info
                    .path
                    .to_ascii_lowercase()
                    .contains("vid_03f0&pid_098d&mi_03&col01#") =>
        {
            (Model::HyperX, 0x21, 31)
        }
        // A second VGN collection is ambiguous even if its report sizes are unproven.
        (0x320f, 0x5088, 0xff1c, 0x92) if usb => {
            return Some((Model::Vgn, ConnectionKind::Receiver24G));
        }
        (0x054c, pid, 1, 5) => {
            let model = match pid {
                0x0ce6 => Model::DualSense,
                0x0df2 => Model::Edge,
                0x05c4 | 0x09cc => Model::DualShock,
                _ => return None,
            };
            let path = info.path.to_ascii_lowercase();
            let (connection, id, len) = if parent.starts_with("pnp:bthenum\\")
                || path.contains("00001124-0000-1000-8000-00805f9b34fb")
                || path.contains("bthenum")
            {
                (
                    ConnectionKind::Bluetooth,
                    if model == Model::DualShock {
                        0x11
                    } else {
                        0x31
                    },
                    78,
                )
            } else if usb {
                (ConnectionKind::WiredUsb, 1, 64)
            } else {
                return None;
            };
            return ((len..=4096).contains(&info.input_report_len)
                && info
                    .input_reports
                    .iter()
                    .any(|r| r.report_id == id && r.proven_bytes == len))
            .then_some((model, connection));
        }
        _ => return None,
    };
    (usb && receiver_reports_match(info, id, len)).then_some((model, ConnectionKind::Receiver24G))
}

fn atk_packets(nonce: [u8; 4]) -> [[u8; 17]; 2] {
    let mut hello = [0; 17];
    hello[0] = 8;
    hello[1] = 1;
    hello[5] = 8;
    hello[6..10].copy_from_slice(&nonce);
    hello[16] = 0x55u8.wrapping_sub(hello.iter().copied().fold(0, u8::wrapping_add));
    let mut battery = [0; 17];
    battery[0] = 8;
    battery[1] = 4;
    battery[16] = 0x49;
    [hello, battery]
}

fn hyperx_packets() -> [[u8; 31]; 3] {
    [3, 0x0b, 0x0c].map(|op| {
        let mut packet = [0; 31];
        packet[..3].copy_from_slice(&[0x21, 0xbb, op]);
        packet
    })
}

fn vgn_packet() -> [u8; 64] {
    let mut packet = [0; 64];
    packet[..5].copy_from_slice(&[4, 0, 0, 0x1a, 6]);
    packet
}

fn allow_only<const N: usize, const K: usize>(packets: [[u8; N]; K]) -> WriteValidator {
    Box::new(move |raw| {
        if packets.iter().any(|frame| frame == raw) {
            Ok(())
        } else {
            Err("not an approved battery query".into())
        }
    })
}

fn open<const N: usize, const K: usize>(
    info: &HidInterfaceInfo,
    packets: [[u8; N]; K],
) -> Option<GuardedHidDevice> {
    GuardedHidDevice::open(info, Some(packets[0][0]), N, K, allow_only(packets)).ok()
}

fn query<const N: usize>(
    io: &mut dyn HidTransport,
    packet: &[u8; N],
    timeout_ms: u64,
    matches: impl Fn(&[u8; N]) -> bool,
) -> Option<[u8; N]> {
    if io.write_output(packet).ok()? != N {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut reply = [0; N];
    for _ in 0..32 {
        let n = io
            .read_input(&mut reply, deadline.checked_duration_since(Instant::now())?)
            .ok()?;
        if n == 0 {
            return None;
        }
        if n == N && matches(&reply) {
            return Some(reply);
        }
    }
    None
}

fn charging(flag: u8) -> Option<ChargeState> {
    match flag {
        0 => Some(ChargeState::Discharging),
        1 => Some(ChargeState::Charging),
        _ => None,
    }
}

fn atk(io: &mut dyn HidTransport, packets: &[[u8; 17]; 2]) -> Option<Sample> {
    let mut send = |packet: &[u8; 17]| {
        query(io, packet, 3000, |reply| {
            reply[..2] == packet[..2] && reply.iter().copied().fold(0, u8::wrapping_add) == 0x55
        })
    };
    send(&packets[0])?;
    let r = send(&packets[1])?;
    if r == packets[1] || r[6] > 100 {
        return None;
    }
    let mv = u16::from_be_bytes([r[8], r[9]]);
    Some(Sample {
        percent: r[6],
        state: charging(r[7])?,
        mv: (mv != 0).then_some(mv),
    })
}

fn hyperx(io: &mut dyn HidTransport) -> Option<Sample> {
    let mut connected = false;
    let mut percent = None;
    let mut state = ChargeState::Unknown;
    'poll: for packet in hyperx_packets() {
        match io.write_output(&packet) {
            Ok(n) if n == packet.len() => {}
            Ok(_) => break,
            Err(err) if err.is_transient_io() => break,
            Err(_) => return None,
        }
        let deadline = Instant::now() + Duration::from_millis(750);
        let mut reply = [0; 31];
        for _ in 0..32 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let n = match io.read_input(&mut reply, remaining) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.is_transient_io() => break 'poll,
                Err(_) => return None,
            };
            if n != reply.len() || reply[..2] != packet[..2] {
                continue;
            }
            let response = reply[2] == packet[2];
            let command = match reply[2] {
                0x24 => 0x03,
                0x25 => 0x0b,
                0x26 => 0x0c,
                op if response => op,
                _ => continue,
            };
            match (command, reply[3]) {
                (0x03, 1) => return None,
                (0x03, 2) => connected = true,
                (0x0b, value @ 0..=100) if connected => percent = Some(value),
                (0x0c, value @ 0..=1) if connected => state = charging(value)?,
                _ => continue,
            }
            // Events update the sample without consuming the pending command's response.
            if response {
                break;
            }
        }
        if !connected {
            return None;
        }
    }
    Some(Sample {
        percent: percent?,
        state,
        mv: None,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum ReadOutcome {
    Reading(Sample),
    Asleep,
}

fn vgn(io: &mut dyn HidTransport) -> Option<ReadOutcome> {
    // This receiver normally takes just over a second to answer.
    let packet = vgn_packet();
    let reply = query(io, &packet, 2500, |r| {
        r[0] == 4 && (r[3] == 0xff || (r[3..5] == packet[3..5] && *r != packet))
    })?;
    if reply[3] == 0xff {
        return Some(ReadOutcome::Asleep);
    }
    let percent = reply[8];
    (percent <= 100).then_some(ReadOutcome::Reading(Sample {
        percent,
        state: ChargeState::Unknown,
        mv: None,
    }))
}

fn sony_report(model: Model, connection: ConnectionKind, raw: &[u8]) -> Option<Sample> {
    let ds4 = model == Model::DualShock;
    let status = match connection {
        ConnectionKind::WiredUsb if raw.len() == 64 && raw[0] == 1 => {
            raw[if ds4 { 30 } else { 53 }]
        }
        ConnectionKind::Bluetooth if raw.len() >= 78 && raw[0] == if ds4 { 0x11 } else { 0x31 } => {
            let mut crc = crc32fast::Hasher::new();
            crc.update(&[0xa1]);
            crc.update(&raw[..74]);
            if crc.finalize().to_le_bytes() != raw[74..78] || raw[78..].iter().any(|&b| b != 0) {
                return None;
            }
            raw[if ds4 { 32 } else { 54 }]
        }
        _ => return None,
    };
    let level = status & 15;
    let mode = if ds4 { (status >> 4) & 1 } else { status >> 4 };
    let (percent, state) = match (mode, level) {
        (1, 11) if ds4 => (100, ChargeState::Full),
        (2, _) if !ds4 => (100, ChargeState::Full),
        (0 | 1, 0..=10) => ((level * 10 + 5).min(100), charging(mode)?),
        _ => return None,
    };
    Some(Sample {
        percent,
        state,
        mv: None,
    })
}

fn read_device(
    info: &HidInterfaceInfo,
    model: Model,
    connection: ConnectionKind,
) -> Option<ReadOutcome> {
    match model {
        Model::Atk => {
            let mut nonce = [0; 4];
            getrandom::fill(&mut nonce).ok()?;
            let packets = atk_packets(nonce);
            atk(&mut open(info, packets)?, &packets).map(ReadOutcome::Reading)
        }
        Model::HyperX => hyperx(&mut open(info, hyperx_packets())?).map(ReadOutcome::Reading),
        Model::Vgn => vgn(&mut open(info, [vgn_packet()])?),
        _ => {
            let mut reader = PassiveHidReader::open(info).ok()?;
            let mut raw = vec![0; usize::from(info.input_report_len)];
            let deadline = Instant::now() + Duration::from_millis(250);
            for _ in 0..16 {
                let n = reader
                    .read_input(&mut raw, deadline.checked_duration_since(Instant::now())?)
                    .ok()?;
                if n == 0 {
                    break;
                }
                if let Some(sample) = sony_report(model, connection, &raw[..n]) {
                    return Some(ReadOutcome::Reading(sample));
                }
            }
            None
        }
    }
}

fn candidates(
    interfaces: &[HidInterfaceInfo],
) -> impl Iterator<Item = (&str, (&HidInterfaceInfo, Model, ConnectionKind))> {
    let mut candidates = BTreeMap::new();
    for info in interfaces {
        if let Some((model, connection)) = identify(info) {
            // A USB Bluetooth adapter may be the parent of several unrelated controllers.
            let identity = if connection == ConnectionKind::Bluetooth {
                info.path.as_str()
            } else {
                info.physical_parent_id.as_deref().unwrap()
            };
            candidates
                .entry(identity)
                .and_modify(|entry| *entry = None)
                .or_insert(Some((info, model, connection)));
        }
    }
    candidates
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        .filter(|(_, (info, model, _))| *model != Model::Vgn || receiver_reports_match(info, 4, 64))
}

impl BatteryProvider for PeripheralHid {
    fn id(&self) -> &'static str {
        "peripheral_hid"
    }

    fn poll(&mut self) -> Vec<BatteryReading> {
        let Ok(scan) = discover_hid_topology() else {
            return vec![];
        };
        self.poll_interfaces(&scan.interfaces, read_device)
    }
}

impl PeripheralHid {
    fn poll_interfaces(
        &self,
        interfaces: &[HidInterfaceInfo],
        mut read: impl FnMut(&HidInterfaceInfo, Model, ConnectionKind) -> Option<ReadOutcome>,
    ) -> Vec<BatteryReading> {
        candidates(interfaces)
            .filter_map(|(identity, (info, model, connection))| {
                let (percent, charge_state, voltage_mv, confirmed_at_unix) =
                    match read(info, model, connection)? {
                        ReadOutcome::Reading(sample) => (
                            Some(sample.percent),
                            sample.state,
                            sample.mv,
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs(),
                        ),
                        ReadOutcome::Asleep => (None, ChargeState::Unknown, None, 0),
                    };
                let (name, kind) = match model {
                    Model::Atk => ("ATK A9 Air+", DeviceKind::Mouse),
                    Model::HyperX => ("HyperX Cloud Alpha Wireless", DeviceKind::Headset),
                    Model::Vgn => (
                        info.product
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("VGN 2.4G 键盘"),
                        DeviceKind::Keyboard,
                    ),
                    Model::DualSense => ("Sony DualSense", DeviceKind::Gamepad),
                    Model::Edge => ("Sony DualSense Edge", DeviceKind::Gamepad),
                    Model::DualShock => ("Sony DualShock 4", DeviceKind::Gamepad),
                };
                Some(BatteryReading {
                    device_id: format!(
                        "hid-{:04x}-{:04x}-{}",
                        info.vendor_id,
                        info.product_id,
                        crate::redact_identifier(identity)
                    ),
                    display_name: name.into(),
                    kind,
                    connection,
                    percent,
                    charge_state,
                    voltage_mv,
                    asleep: percent.is_none(),
                    vendor_id: Some(info.vendor_id),
                    product_id: Some(info.product_id),
                    provider: self.id().into(),
                    confirmed_at_unix,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hid_core::guard::MockHidTransport;
    use hid_core::topology::ReportIdCap;

    fn interface(vid: u16, pid: u16, page: u16, usage: u16, id: u8, len: u16) -> HidInterfaceInfo {
        let report = ReportIdCap {
            report_id: id,
            proven_bytes: len,
            value_caps: 1,
            button_caps: 0,
        };
        HidInterfaceInfo {
            path: format!("hid#vid_{vid:04x}&pid_{pid:04x}&mi_03&col01#test"),
            vendor_id: vid,
            product_id: pid,
            version_number: 0,
            manufacturer: None,
            product: None,
            interface_number: Some(3),
            physical_parent_id: Some(format!("pnp:usb\\vid_{vid:04x}&pid_{pid:04x}\\1")),
            dev_instance_id: None,
            usage_page: page,
            usage,
            input_report_len: len,
            output_report_len: len,
            feature_report_len: 0,
            input_reports: vec![report.clone()],
            output_reports: vec![report],
            feature_reports: vec![],
            has_battery_usage: false,
        }
    }

    #[test]
    fn receivers_require_unique_proven_collection_per_parent() {
        let first = interface(0x320f, 0x5088, 0xff1c, 0x92, 4, 64);
        let mut second = first.clone();
        second.physical_parent_id = Some("pnp:usb\\vid_320f&pid_5088\\2".into());
        assert_eq!(candidates(&[first.clone(), second]).count(), 2);
        assert_eq!(candidates(&[first.clone(), first.clone()]).count(), 0);
        assert_eq!(candidates(std::slice::from_ref(&first)).count(), 1);
        let mut wrong = first.clone();
        wrong.path.push_str("-other");
        for change in [
            |i: &mut HidInterfaceInfo| i.output_reports[0].proven_bytes = 63,
            |i: &mut HidInterfaceInfo| i.input_report_len = 63,
            |i: &mut HidInterfaceInfo| i.input_reports[0].report_id = 3,
            |i: &mut HidInterfaceInfo| i.output_reports.clear(),
        ] {
            let mut other = wrong.clone();
            change(&mut other);
            assert_eq!(candidates(std::slice::from_ref(&other)).count(), 0);
            assert_eq!(candidates(&[first.clone(), other.clone()]).count(), 0);
            assert_eq!(candidates(&[other, first.clone()]).count(), 0);
        }
        wrong.usage = 0x91;
        assert_eq!(candidates(&[first.clone(), wrong]).count(), 1);
        let mut unresolved = first;
        unresolved.physical_parent_id = None;
        assert_eq!(candidates(&[unresolved]).count(), 0);
        let mut headset = interface(0x03f0, 0x098d, 0xff43, 0x202, 0x21, 31);
        assert_eq!(
            identify(&headset),
            Some((Model::HyperX, ConnectionKind::Receiver24G))
        );
        headset.path.clear();
        assert_eq!(identify(&headset), None);
        let mut mouse = interface(0x373b, 0x1278, 0xff02, 2, 8, 17);
        assert_eq!(
            identify(&mouse),
            Some((Model::Atk, ConnectionKind::Receiver24G))
        );
        mouse.usage_page = 0xff04;
        assert_eq!(identify(&mouse), None);
    }

    #[test]
    fn atk_validates_checksum_and_only_allows_battery_sequence() {
        let frames = atk_packets([1, 2, 3, 4]);
        assert_eq!(frames[0][16], 0x3a);
        let mut response = frames[1];
        response[6..10].copy_from_slice(&[80, 1, 0x0f, 0xa0]);
        response[16] = 0x49u8.wrapping_sub(80 + 1 + 15).wrapping_sub(160);
        let mut invalid = response;
        invalid[6] += 1;
        for (raw, expected) in [
            (
                response,
                Some(Sample {
                    percent: 80,
                    state: ChargeState::Charging,
                    mv: Some(4000),
                }),
            ),
            (invalid, None),
            (frames[1], None),
        ] {
            let mut io = MockHidTransport::new(
                17,
                2,
                allow_only(frames),
                [Some(frames[0].to_vec()), Some(raw.to_vec())],
            );
            assert!(io.write_output(&[8; 17]).is_err());
            assert_eq!(atk(&mut io, &frames), expected);
            assert_eq!(*io.shared_log().lock().unwrap(), frames);
        }
    }

    fn reply(op: u8, value: u8) -> Option<Vec<u8>> {
        let mut raw = vec![0; 31];
        raw[..4].copy_from_slice(&[0x21, 0xbb, op, value]);
        Some(raw)
    }

    fn headset(frames: Vec<Option<Vec<u8>>>) -> MockHidTransport {
        MockHidTransport::new(31, 3, allow_only(hyperx_packets()), frames)
    }

    const ERROR_OPERATION_ABORTED: i32 = 995;
    const ERROR_SEM_TIMEOUT: i32 = 121;
    const ERROR_BUSY: i32 = 170;
    const ERROR_DEVICE_NOT_CONNECTED: i32 = 1167;
    const ERROR_INVALID_HANDLE: i32 = 6;

    enum Fault {
        Write(i32),
        Read(i32),
        ShortWrite,
    }

    struct FaultyHeadset {
        io: MockHidTransport,
        command: u8,
        fault: Fault,
        current: u8,
    }

    impl HidTransport for FaultyHeadset {
        fn write_output(&mut self, report: &[u8]) -> Result<usize, hid_core::HidCoreError> {
            let n = self.io.write_output(report)?;
            self.current = report[2];
            if self.current == self.command {
                match self.fault {
                    Fault::Write(code) => {
                        return Err(hid_core::HidCoreError::IoFailed {
                            op: "WriteFile(timeout)",
                            source: std::io::Error::from_raw_os_error(code).into(),
                        });
                    }
                    Fault::ShortWrite => return Ok(n - 1),
                    Fault::Read(_) => {}
                }
            }
            Ok(n)
        }

        fn read_input(
            &mut self,
            buf: &mut [u8],
            timeout: Duration,
        ) -> Result<usize, hid_core::HidCoreError> {
            if self.current == self.command
                && let Fault::Read(code) = self.fault
            {
                return Err(hid_core::HidCoreError::IoFailed {
                    op: "ReadFile",
                    source: std::io::Error::from_raw_os_error(code).into(),
                });
            }
            self.io.read_input(buf, timeout)
        }
    }

    #[test]
    fn hyperx_preserves_confirmed_level_on_power_query_failures() {
        for fault in [
            Fault::Write(ERROR_OPERATION_ABORTED),
            Fault::Read(ERROR_SEM_TIMEOUT),
            Fault::ShortWrite,
        ] {
            let mut device = FaultyHeadset {
                io: headset(vec![reply(3, 2), reply(11, 75), reply(12, 1)]),
                command: 12,
                fault,
                current: 0,
            };
            assert_eq!(
                hyperx(&mut device),
                Some(Sample {
                    percent: 75,
                    state: ChargeState::Unknown,
                    mv: None,
                })
            );
            assert_eq!(*device.io.shared_log().lock().unwrap(), hyperx_packets());
        }
    }

    #[test]
    fn hyperx_preserves_confirmed_events_on_transient_read_error() {
        let mut device = FaultyHeadset {
            io: headset(vec![reply(3, 2), reply(0x26, 1), reply(11, 75)]),
            command: 12,
            fault: Fault::Read(ERROR_BUSY),
            current: 0,
        };
        let sample = hyperx(&mut device).unwrap();
        assert_eq!((sample.percent, sample.state), (75, ChargeState::Charging));
    }

    #[test]
    fn hyperx_rejects_unconfirmed_removed_and_failed_devices() {
        for (command, fault, writes) in [
            (3, Fault::Read(ERROR_SEM_TIMEOUT), 1),
            (11, Fault::Write(ERROR_OPERATION_ABORTED), 2),
            (12, Fault::Read(ERROR_DEVICE_NOT_CONNECTED), 3),
            (12, Fault::Write(ERROR_DEVICE_NOT_CONNECTED), 3),
            (12, Fault::Read(ERROR_INVALID_HANDLE), 3),
            (12, Fault::Read(ERROR_OPERATION_ABORTED), 3),
        ] {
            let mut device = FaultyHeadset {
                io: headset(vec![reply(3, 2), reply(11, 75), reply(12, 1)]),
                command,
                fault,
                current: 0,
            };
            assert_eq!(hyperx(&mut device), None);
            assert_eq!(device.io.shared_log().lock().unwrap().len(), writes);
        }
    }

    #[test]
    fn hyperx_keeps_events_across_timeouts_only_within_one_poll() {
        for (flag, expected) in [(0, ChargeState::Discharging), (1, ChargeState::Charging)] {
            let mut io = headset(vec![
                reply(0x24, 2),
                None,
                reply(0x23, 1),
                reply(0x25, 75),
                reply(0x26, flag),
                None,
                reply(0x26, 9),
                None,
            ]);
            let sample = hyperx(&mut io).unwrap();
            assert_eq!((sample.percent, sample.state), (75, expected));
            assert_eq!(*io.shared_log().lock().unwrap(), hyperx_packets());
        }
        let mut unconfirmed = headset(vec![reply(0x25, 75), reply(0x26, 1), None]);
        assert_eq!(hyperx(&mut unconfirmed), None);
        assert_eq!(unconfirmed.shared_log().lock().unwrap().len(), 1);
    }

    #[test]
    fn hyperx_ignores_unverified_stale_and_malformed_data() {
        let mut io = headset(vec![
            reply(0x25, 85),
            reply(0x26, 1),
            reply(3, 2),
            reply(0x25, 101),
            reply(12, 1),
            Some(vec![0x21, 0xbb, 0x25, 80]),
            None,
            reply(11, 80),
            None,
        ]);
        assert_eq!(hyperx(&mut io), None);
        let mut io = headset(vec![
            reply(0x26, 1),
            reply(3, 2),
            reply(0x25, 55),
            reply(11, 56),
            reply(0x25, 57),
            reply(0x0c, 2),
            None,
        ]);
        let sample = hyperx(&mut io).unwrap();
        assert_eq!((sample.percent, sample.state), (57, ChargeState::Unknown));
    }

    #[test]
    fn hyperx_disconnect_invalidates_events_and_stops_writes() {
        let mut io = headset(vec![
            reply(3, 2),
            reply(0x25, 75),
            reply(0x26, 1),
            reply(0x24, 1),
            reply(11, 75),
        ]);
        assert_eq!(hyperx(&mut io), None);
        assert_eq!(io.shared_log().lock().unwrap().len(), 2);
    }

    #[test]
    fn hyperx_limits_unrelated_events_per_query() {
        let mut frames = vec![reply(0x23, 1); 32];
        frames.extend([reply(3, 2), reply(11, 75), reply(12, 0)]);
        let mut io = headset(frames);
        assert_eq!(hyperx(&mut io), None);
        assert_eq!(io.shared_log().lock().unwrap().len(), 1);
    }

    #[test]
    fn hyperx_requires_live_headset_and_stops_on_disconnect() {
        let mut offline = headset(vec![reply(3, 1), reply(11, 75)]);
        assert_eq!(hyperx(&mut offline), None);
        assert_eq!(offline.shared_log().lock().unwrap().len(), 1);
        let mut unplugged = headset(vec![
            reply(3, 2),
            reply(11, 75),
            reply(0x24, 1),
            reply(12, 0),
        ]);
        assert_eq!(hyperx(&mut unplugged), None);
        let mut partial = headset(vec![reply(3, 2), reply(11, 75), None]);
        assert_eq!(hyperx(&mut partial).unwrap().state, ChargeState::Unknown);
        let mut online = headset(vec![reply(3, 2), reply(11, 75), reply(12, 0)]);
        assert_eq!(
            hyperx(&mut online),
            Some(Sample {
                percent: 75,
                state: ChargeState::Discharging,
                mv: None
            })
        );
    }

    #[test]
    fn vgn_rejects_echo_short_frame_timeout_and_invalid_percent() {
        let packet = vgn_packet();
        let mut good = packet;
        good[8] = 63;
        let mut bad = packet;
        bad[8] = 101;
        for frame in [
            Some(packet.to_vec()),
            Some(good[..9].to_vec()),
            Some(bad.to_vec()),
            None,
        ] {
            let mut io = MockHidTransport::new(64, 1, allow_only([packet]), [frame]);
            assert_eq!(vgn(&mut io), None);
        }
        let mut io = MockHidTransport::new(
            64,
            1,
            allow_only([packet]),
            [Some(packet.to_vec()), Some(good.to_vec())],
        );
        assert_eq!(
            vgn(&mut io),
            Some(ReadOutcome::Reading(Sample {
                percent: 63,
                state: ChargeState::Unknown,
                mv: None
            }))
        );
    }

    #[test]
    fn vgn_ambiguous_collection_never_reaches_transport() {
        let valid = interface(0x320f, 0x5088, 0xff1c, 0x92, 4, 64);
        let mut other = valid.clone();
        other.path.push_str("-other");
        other.output_reports.clear();
        let readings =
            PeripheralHid.poll_interfaces(&[valid, other], |_, _, _| panic!("unexpected open"));
        assert!(readings.is_empty());
        let mut io = MockHidTransport::new(64, 1, allow_only([vgn_packet()]), []);
        assert!(io.write_output(&[4; 64]).is_err());
        assert!(io.shared_log().lock().unwrap().is_empty());
    }

    #[test]
    fn vgn_sleep_preserves_only_confirmed_readings_until_wake() {
        use crate::scheduler::BatteryScheduler;
        use core_model::{AlertTracker, AppConfig, HistoryStore};

        struct Replay(std::vec::IntoIter<Option<Vec<u8>>>);
        impl BatteryProvider for Replay {
            fn id(&self) -> &'static str {
                "replay"
            }

            fn poll(&mut self) -> Vec<BatteryReading> {
                let Some(frame) = self.0.next() else {
                    return PeripheralHid
                        .poll_interfaces(&[], |_, _, _| panic!("receiver removed"));
                };
                let info = interface(0x320f, 0x5088, 0xff1c, 0x92, 4, 64);
                let mut io = MockHidTransport::new(64, 1, allow_only([vgn_packet()]), [frame]);
                PeripheralHid.poll_interfaces(&[info], |_, model, _| {
                    assert_eq!(model, Model::Vgn);
                    vgn(&mut io)
                })
            }
        }

        let level = |percent| {
            let mut frame = vgn_packet();
            frame[8] = percent;
            Some(frame.to_vec())
        };
        let mut sleep = vgn_packet();
        sleep[3] = 0xff;
        let asleep = Some(sleep.to_vec());
        let mut frames = vec![asleep.clone(), level(63), None, level(101)];
        frames.extend(vec![asleep; 10]);
        frames.push(level(61));
        let mut scheduler = BatteryScheduler::new(vec![Box::new(Replay(frames.into_iter()))]);
        let cold = scheduler.poll_once().remove(0);
        assert!(cold.asleep);
        assert_eq!((cold.percent, cold.confirmed_at_unix), (None, 0));
        let awake = scheduler.poll_once().remove(0);
        assert!(!awake.asleep);
        assert_eq!(awake.percent, Some(63));
        assert!(awake.confirmed_at_unix > 0);
        assert!(scheduler.poll_once().is_empty());
        assert!(scheduler.poll_once().is_empty());
        let mut history = HistoryStore::new();
        let mut alerts = AlertTracker::new();
        let config = AppConfig {
            low_battery_threshold: 80,
            ..AppConfig::default()
        };
        for _ in 0..10 {
            let readings = scheduler.poll_once();
            let cached = &readings[0];
            assert!(cached.asleep);
            assert_eq!(cached.device_id, awake.device_id);
            assert_eq!(cached.percent, Some(63));
            assert_eq!(cached.confirmed_at_unix, awake.confirmed_at_unix);
            assert!(history.record_readings(&readings, 1000, 60).is_empty());
            assert!(alerts.evaluate(&readings, &config).is_empty());
        }
        let wake = scheduler.poll_once();
        assert!(!wake[0].asleep);
        assert_eq!(wake[0].percent, Some(61));
        assert_eq!(history.record_readings(&wake, 1000, 60).len(), 1);
        assert_eq!(alerts.evaluate(&wake, &config).len(), 1);
        assert!(scheduler.poll_once().is_empty());
    }

    #[test]
    fn sony_usb_accounts_for_generation_and_charge_errors() {
        let mut raw = [0; 64];
        raw[0] = 1;
        raw[30] = 0x1b;
        raw[53] = 0x17;
        let usb = ConnectionKind::WiredUsb;
        assert_eq!(
            sony_report(Model::DualShock, usb, &raw).unwrap().state,
            ChargeState::Full
        );
        assert_eq!(
            sony_report(Model::Edge, usb, &raw),
            Some(Sample {
                percent: 75,
                state: ChargeState::Charging,
                mv: None
            })
        );
        raw[53] = 0xa5;
        assert_eq!(sony_report(Model::DualSense, usb, &raw), None);
        assert_eq!(sony_report(Model::DualSense, usb, &raw[..32]), None);
    }

    #[test]
    fn sony_bluetooth_requires_full_report_and_matching_crc() {
        for (pid, model, id, offset) in [
            (0x0ce6, Model::DualSense, 0x31, 54),
            (0x09cc, Model::DualShock, 0x11, 32),
        ] {
            let mut pad = interface(0x054c, pid, 1, 5, id, 78);
            pad.physical_parent_id = Some("pnp:bthenum\\controller\\1".into());
            let bt = ConnectionKind::Bluetooth;
            assert_eq!(identify(&pad), Some((model, bt)));
            let mut raw = [0; 78];
            raw[0] = id;
            raw[offset] = 4;
            let crc = crc32fast::hash(&[&[0xa1][..], &raw[..74]].concat());
            raw[74..].copy_from_slice(&crc.to_le_bytes());
            assert_eq!(sony_report(model, bt, &raw).unwrap().percent, 45);
            raw[offset] ^= 1;
            assert_eq!(sony_report(model, bt, &raw), None);
        }
    }
}
