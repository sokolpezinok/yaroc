use std::collections::{HashMap, HashSet};

use chrono::{DateTime, FixedOffset};
use meshtastic::Message as _;
use meshtastic::protobufs::{MeshPacket, ServiceEnvelope};

use super::types::{NodeInfo, SignalInfo};
use crate::logs::SiPunchLog;
use crate::meshtastic::{MeshtasticLog, MshMetrics, PositionName, RssiSnr};
use crate::system_info::MacAddress;
use yaroc_common::punch::SiPunch;

/// Connection and radio signal state of a Meshtastic node.
#[derive(Default, Clone, Debug, PartialEq)]
enum MeshtasticState {
    /// The node is disconnected or has timed out.
    #[default]
    Disconnected,
    /// Connected via a USB cable or over MQTT without LoRa transmission.
    OverWire,
    /// Connected over LoRa with RSSI and SNR metrics.
    LoRa(RssiSnr),
}

/// Tracks the diagnostic status and accumulated station codes of a Meshtastic node.
#[derive(Default, Clone)]
pub struct MeshtasticNodeStatus {
    /// The hostname or identity of the Meshtastic device.
    pub name: String,
    /// Battery level in percent, if available.
    battery_percentage: Option<u8>,
    /// Connection and radio signal state of the node.
    state: MeshtasticState,
    /// Geographical coordinates and altitude of the node.
    pub position: Option<yaroc_common::status::Position>,
    /// Station codes that have been transmitted through this node.
    codes: HashSet<u16>,
    /// The timestamp of the last status update received.
    last_update: Option<DateTime<FixedOffset>>,
    /// The timestamp of the last punch recorded on this node.
    last_punch: Option<DateTime<FixedOffset>>,
}

impl MeshtasticNodeStatus {
    /// Creates a new status tracker for a Meshtastic node.
    pub fn new(name: String) -> Self {
        Self {
            name,
            state: MeshtasticState::OverWire,
            ..Default::default()
        }
    }

    /// Returns whether the node is currently considered connected.
    pub fn is_connected(&self) -> bool {
        !matches!(self.state, MeshtasticState::Disconnected)
    }

    /// Marks the node as disconnected, clearing any previous radio signal state.
    pub fn disconnect(&mut self) {
        self.state = MeshtasticState::Disconnected;
    }

    /// Updates the node's battery percentage and updates the last status timestamp.
    pub fn update_battery(&mut self, percent: u8, now: DateTime<FixedOffset>) {
        self.battery_percentage = Some(percent);
        self.last_update = Some(now);
    }

    /// Updates the RSSI and SNR details, marking the node as connected over LoRa.
    pub fn update_rssi_snr(&mut self, rssi_snr: RssiSnr, now: DateTime<FixedOffset>) {
        self.state = MeshtasticState::LoRa(rssi_snr);
        self.last_update = Some(now);
    }

    /// Marks the node as connected over wire (USB/MQTT) with no LoRa signal metrics.
    pub fn clear_rssi_snr(&mut self, now: DateTime<FixedOffset>) {
        self.state = MeshtasticState::OverWire;
        self.last_update = Some(now);
    }

    /// Applies a decoded [`MeshtasticLog`] to this node's metrics and signal state.
    pub(super) fn apply_log(&mut self, log: &MeshtasticLog, now: DateTime<FixedOffset>) {
        match log.metrics {
            MshMetrics::Battery { percent, .. } => {
                self.update_battery(u8::try_from(percent).unwrap_or(u8::MAX), now);
            }
            MshMetrics::Position(position) => self.position = Some(position),
            // TODO: handle temperature
            _ => {}
        }
        if let Some(rssi_snr) = log.rssi_snr.as_ref() {
            self.update_rssi_snr(rssi_snr.clone(), now);
        } else {
            self.clear_rssi_snr(now);
        }
    }

    /// Applies a batch of decoded punches and their optional radio signal metrics.
    pub(super) fn apply_punches(
        &mut self,
        punches: &[SiPunchLog],
        rssi_snr: Option<RssiSnr>,
        now: DateTime<FixedOffset>,
    ) {
        for punch_log in punches {
            self.punch(&punch_log.punch);
        }
        if let Some(rssi_snr) = rssi_snr {
            self.update_rssi_snr(rssi_snr, now);
        } else {
            self.clear_rssi_snr(now);
        }
    }

    /// Registers a punch event, updating the last punch timestamp and adding the station code.
    pub fn punch(&mut self, punch: &SiPunch) {
        if !self.is_connected() {
            self.state = MeshtasticState::OverWire;
        }
        self.last_punch = self.last_punch.max(Some(punch.time));
        self.codes.insert(punch.code);
    }

    /// Serializes this Meshtastic node status into a standard [`NodeInfo`].
    pub fn serialize(&self) -> NodeInfo {
        let signal_info = match &self.state {
            MeshtasticState::Disconnected => SignalInfo::Disconnected,
            MeshtasticState::OverWire => SignalInfo::MeshtasticOverWire,
            MeshtasticState::LoRa(rssi_snr) => SignalInfo::Meshtastic(rssi_snr.clone()),
        };
        NodeInfo {
            name: self.name.clone(),
            signal_info,
            battery_percentage: self.battery_percentage,
            cpu_temperature: None,
            codes: self.codes.iter().copied().collect(),
            last_update: self.last_update,
            last_punch: self.last_punch,
        }
    }
}

/// Decodes a Meshtastic status `ServiceEnvelope` payload into an optional [`MeshtasticLog`] and envelope.
pub(super) fn decode_status_envelope(
    payload: &[u8],
    now: DateTime<FixedOffset>,
    dns: &HashMap<MacAddress, String>,
    recv_position: Option<PositionName>,
) -> crate::Result<(Option<MeshtasticLog>, ServiceEnvelope)> {
    let service_envelope = ServiceEnvelope::decode(payload)?;
    let meshtastic_log = if let Some(packet) = service_envelope.packet.clone() {
        MeshtasticLog::from_mesh_packet(packet, now, dns, recv_position)?
    } else {
        None
    };
    Ok((meshtastic_log, service_envelope))
}

/// Decodes a Meshtastic serial `ServiceEnvelope` payload and extracts its inner `MeshPacket`.
pub(super) fn decode_serial_envelope(
    payload: &[u8],
) -> crate::Result<(MeshPacket, ServiceEnvelope)> {
    let service_envelope = ServiceEnvelope::decode(payload)?;
    let packet = service_envelope.packet.clone().ok_or(yaroc_common::error::Error::ValueError)?;
    Ok((packet, service_envelope))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::assert_matches;

    use chrono::{Duration, Local};
    use yaroc_common::status::Position;

    use crate::error::Error;
    use crate::system_info::HostInfo;

    #[test]
    fn test_meshtastic_punch_monotonicity() {
        let mut status = MeshtasticNodeStatus::new("test".to_string());
        let t1 = DateTime::parse_from_rfc3339("2024-01-01T12:00:00+00:00").unwrap();
        let t2 = DateTime::parse_from_rfc3339("2024-01-01T12:05:00+00:00").unwrap();
        let t0 = DateTime::parse_from_rfc3339("2024-01-01T11:55:00+00:00").unwrap();

        let punch1 = SiPunch::new_send_last_record(1715004, 47, t1, 2);
        let punch2 = SiPunch::new_send_last_record(1715004, 47, t2, 2);
        let punch0 = SiPunch::new_send_last_record(1715004, 47, t0, 2);

        status.punch(&punch1);
        assert_eq!(status.serialize().last_punch, Some(t1));

        // Older punch should not move last_punch backwards
        status.punch(&punch0);
        assert_eq!(status.serialize().last_punch, Some(t1));

        // Newer punch moves last_punch forward
        status.punch(&punch2);
        assert_eq!(status.serialize().last_punch, Some(t2));
    }

    #[test]
    fn test_meshtastic_disconnect_and_reconnect_over_wire() {
        let mut status = MeshtasticNodeStatus::new("msh_node".to_string());

        status.update_rssi_snr(RssiSnr::new(-90, 4.0, 0).unwrap(), Local::now().into());

        let node_info = status.serialize();
        assert_matches!(node_info.signal_info, SignalInfo::Meshtastic(_));
        assert!(node_info.last_update.is_some());

        let last_update = node_info.last_update;
        // Disconnect clears previous RssiSnr and leaves last_update unchanged
        status.disconnect();
        let node_info_disconnected = status.serialize();
        assert_eq!(node_info_disconnected.signal_info, SignalInfo::Disconnected);
        assert_eq!(node_info_disconnected.last_update, last_update);

        // Punch without RssiSnr reconnects as OverWire without resurrecting stale RssiSnr
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, 2);
        status.punch(&punch);
        let node_info_reconnected = status.serialize();
        assert_eq!(
            node_info_reconnected.signal_info,
            SignalInfo::MeshtasticOverWire
        );
    }

    #[test]
    fn test_meshtastic_apply_log_battery_position_and_signal() {
        let now = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+01:00").unwrap();
        let host = HostInfo::new("msh01", MacAddress::Meshtastic(0x1234));
        let mut status = MeshtasticNodeStatus::new("msh01".to_string());

        let battery_log = MeshtasticLog {
            metrics: MshMetrics::Battery {
                voltage: 3.8,
                percent: 72,
            },
            host_info: host.clone(),
            rssi_snr: RssiSnr::new(-95, 3.5, 1),
            timestamp: now,
            latency: Duration::zero(),
        };
        status.apply_log(&battery_log, now);
        let info = status.serialize();
        assert_eq!(info.battery_percentage, Some(72));
        assert_matches!(info.signal_info, SignalInfo::Meshtastic(_));

        let pos_log = MeshtasticLog {
            metrics: MshMetrics::Position(Position {
                lat: 59.3293,
                lon: 18.0686,
                elevation: 28,
                timestamp: now,
            }),
            host_info: host,
            rssi_snr: None,
            timestamp: now,
            latency: Duration::zero(),
        };
        status.apply_log(&pos_log, now);
        assert!(status.position.is_some());
        assert_eq!(
            status.serialize().signal_info,
            SignalInfo::MeshtasticOverWire
        );
    }

    #[test]
    fn test_meshtastic_apply_log_saturates_battery_percent() {
        let now = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+01:00").unwrap();
        let host = HostInfo::new("msh01", MacAddress::Meshtastic(0x1234));
        let mut status = MeshtasticNodeStatus::new("msh01".to_string());

        for (raw_percent, expected) in [(101, 101), (300, u8::MAX)] {
            let log = MeshtasticLog {
                metrics: MshMetrics::Battery {
                    voltage: 4.2,
                    percent: raw_percent,
                },
                host_info: host.clone(),
                rssi_snr: None,
                timestamp: now,
                latency: Duration::zero(),
            };
            status.apply_log(&log, now);
            assert_eq!(status.serialize().battery_percentage, Some(expected));
        }
    }

    #[test]
    fn test_decode_status_envelope_empty_packet() {
        let envelope = ServiceEnvelope {
            packet: None,
            ..Default::default()
        };
        let payload = envelope.encode_to_vec();
        let (log, _) =
            decode_status_envelope(&payload, Local::now().into(), &HashMap::new(), None).unwrap();
        assert!(log.is_none());
    }

    #[test]
    fn test_decode_serial_envelope_missing_packet_errors() {
        let envelope = ServiceEnvelope {
            packet: None,
            ..Default::default()
        };
        let payload = envelope.encode_to_vec();
        let err = decode_serial_envelope(&payload).unwrap_err();
        assert_matches!(
            err,
            Error::CommonError(yaroc_common::error::Error::ValueError)
        );
    }
}
