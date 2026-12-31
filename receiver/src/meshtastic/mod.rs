pub mod connection;
pub mod serial;
pub mod tcp;

use chrono::prelude::*;
use chrono::{DateTime, Duration};
use meshtastic::Message as MeshtaticMessage;
use meshtastic::protobufs::mesh_packet::PayloadVariant;
use meshtastic::protobufs::{Data, ServiceEnvelope, Telemetry, telemetry};
use meshtastic::protobufs::{MeshPacket, PortNum, Position as PositionProto};
use std::collections::HashMap;
use std::fmt;

use crate::error::Error;
use crate::logs::SiPunchLog;
use crate::system_info::{HostInfo, MacAddress};
use log::error;
use yaroc_common::punch::SiPunch;
use yaroc_common::status::{Position, SignalStrength};

pub const MESHTASTIC_MQTT_PREFIX: &str = "yar/2/e/";

/// RSSI and SNR of a received LoRa packet.
#[derive(Clone, Debug, PartialEq)]
pub struct LoraSignalInfo {
    /// Received Signal Strength Indicator, in dBm.
    pub rssi_dbm: i16,
    /// Signal-to-Noise Ratio.
    pub snr: f32,
    /// Number of hops from the node.
    pub hop_count: u16,
    /// Optional distance to the sender, in meters, and the name of the receiver.
    pub distance: Option<(f32, String)>,
}

impl LoraSignalInfo {
    /// Creates a new `LoraSignalInfo` if the RSSI value is non-zero.
    ///
    /// Meshtastic devices report 0 RSSI for packets that they originate.
    pub fn new(rssi_dbm: i32, snr: f32, hop_count: u16) -> Option<Self> {
        match rssi_dbm {
            0 => None,
            rx_rssi => Some(Self {
                rssi_dbm: rx_rssi as i16,
                snr,
                hop_count,
                distance: None,
            }),
        }
    }

    /// Creates a new `LoraSignalInfo` from `MeshPacket` if the RSSI value is non-zero.
    pub fn from_mesh_packet(packet: &MeshPacket) -> Option<Self> {
        let MeshPacket {
            rx_rssi,
            rx_snr,
            hop_limit,
            hop_start,
            ..
        } = packet;
        let hop_count = hop_start.saturating_sub(*hop_limit) as u16;
        LoraSignalInfo::new(*rx_rssi, *rx_snr, hop_count)
    }

    /// Adds distance information to the `LoraSignalInfo`.
    pub fn add_distance(&mut self, dist_m: f32, name: &str) {
        self.distance = Some((dist_m, name.to_owned()));
    }

    /// Returns the signal strength of the LoRa connection
    pub fn signal_strength(&self) -> SignalStrength {
        if self.rssi_dbm >= -105 && self.snr >= 0.0 {
            SignalStrength::Excellent
        } else if self.rssi_dbm >= -115 && self.snr >= -5.0 {
            SignalStrength::Good
        } else if self.rssi_dbm >= -125 && self.snr >= -10.0 {
            SignalStrength::Fair
        } else {
            SignalStrength::Weak
        }
    }
}

pub struct PositionName {
    pub position: Position,
    pub name: String,
}

impl PositionName {
    /// Creates a new `PositionName`.
    pub fn new(position: &Position, name: &str) -> Self {
        Self {
            position: *position,
            name: name.to_owned(),
        }
    }
}

/// Metrics from a Meshtastic node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MshMetrics {
    /// Geographical position.
    Position(Position),
    /// Battery level.
    Battery { voltage: f32, percent: u32 },
    /// Environmental metrics: temperature in Celsius and relative humidity in percent.
    EnvironmentMetrics(f32, f32),
}

/// A log entry originating from a Meshtastic device.
#[derive(Debug, Clone)]
pub struct MeshtasticLog {
    /// The actual metrics data.
    pub metrics: MshMetrics,
    /// Information about the host that sent the data.
    pub host_info: HostInfo,
    /// RSSI and SNR of the packet.
    pub rssi_snr: Option<LoraSignalInfo>,
    /// The timestamp of the data, according to the device.
    pub timestamp: DateTime<FixedOffset>,
    /// The latency of the message.
    pub latency: Duration,
}

impl MeshtasticLog {
    /// Returns the signal strength of the Meshtastic packet (`Excellent` when received over wire).
    pub fn signal_strength(&self) -> SignalStrength {
        self.rssi_snr
            .as_ref()
            .map_or(SignalStrength::Excellent, LoraSignalInfo::signal_strength)
    }

    /// Parse MeshtasticLog from a serialized ServiceEnvelope proto.
    ///
    /// # Arguments
    /// * `payload` - The serialized ServiceEnvelope proto.
    /// * `now` - The timestamp when this proto was received.
    /// * `dns` - DNS records, mapping MAC addresses to strings
    /// * `recv_position` - Optional position of the node which received the proto last (if known).
    pub fn from_service_envelope(
        payload: &[u8],
        now: DateTime<FixedOffset>,
        dns: &HashMap<MacAddress, String>,
        recv_position: Option<PositionName>,
    ) -> crate::Result<(Option<Self>, ServiceEnvelope)> {
        let service_envelope = ServiceEnvelope::decode(payload)?;
        let meshtastic_log = if let Some(packet) = service_envelope.packet.clone() {
            Self::from_mesh_packet(packet, now, dns, recv_position)?
        } else {
            None
        };
        Ok((meshtastic_log, service_envelope))
    }

    /// Parse MeshtasticLog from a MeshPacket proto.
    ///
    /// # Arguments
    /// * `packet` - The MeshPacket.
    /// * `now` - The timestamp when this proto was received.
    /// * `dns` - DNS records, mapping MAC addresses to strings
    /// * `recv_position` - Optional position of the node which received the proto last (if known).
    pub fn from_mesh_packet(
        packet: MeshPacket,
        now: DateTime<FixedOffset>,
        dns: &HashMap<MacAddress, String>,
        recv_position: Option<PositionName>,
    ) -> crate::Result<Option<Self>> {
        let rssi_snr = LoraSignalInfo::from_mesh_packet(&packet);
        match packet {
            MeshPacket {
                payload_variant: Some(PayloadVariant::Decoded(data)),
                from,
                ..
            } => {
                let mac_address = MacAddress::Meshtastic(from);
                let name = dns.get(&mac_address).map_or("Unknown", String::as_str);
                Self::parse_data(
                    data,
                    HostInfo {
                        name: name.to_owned(),
                        mac_address,
                    },
                    now,
                    rssi_snr,
                    recv_position,
                )
            }
            MeshPacket {
                payload_variant: Some(PayloadVariant::Encrypted(_)),
                from,
                channel,
                ..
            } => Err(Error::EncryptionError {
                node_id: from,
                channel_id: channel,
            }),
            _ => Ok(None),
        }
    }

    /// Get portnum inside MeshPacket, if it exists and can be decoded.
    pub fn get_mesh_packet_portnum(mesh_packet: &MeshPacket) -> crate::Result<i32> {
        match mesh_packet {
            MeshPacket {
                payload_variant: Some(PayloadVariant::Decoded(Data { portnum, .. })),
                ..
            } => Ok(*portnum),
            MeshPacket {
                payload_variant: Some(PayloadVariant::Encrypted(_)),
                from,
                channel,
                ..
            } => Err(Error::EncryptionError {
                node_id: *from,
                channel_id: *channel,
            }),
            MeshPacket {
                payload_variant: None,
                ..
            } => Err(yaroc_common::error::Error::ValueError.into()),
        }
    }

    fn datetime_from_secs(timestamp: i64, tz: &impl TimeZone) -> DateTime<FixedOffset> {
        tz.timestamp_opt(timestamp, 0).unwrap().fixed_offset()
    }

    /// Creates a `DateTime<FixedOffset>` from a unix timestamp (seconds) in the given offset.
    fn timestamp(posix_time: u32, offset: &FixedOffset) -> DateTime<FixedOffset> {
        Self::datetime_from_secs(i64::from(posix_time), offset)
    }

    fn parse_telemetry(
        telemetry: Telemetry,
        host_info: HostInfo,
        rssi_snr: Option<LoraSignalInfo>,
        now: DateTime<FixedOffset>,
    ) -> Option<Self> {
        let timestamp = Self::timestamp(telemetry.time, now.offset());
        match telemetry.variant {
            Some(telemetry::Variant::DeviceMetrics(metrics)) => Some(Self {
                metrics: MshMetrics::Battery {
                    voltage: metrics.voltage?,
                    percent: metrics.battery_level?,
                },
                host_info,
                rssi_snr,
                timestamp,
                latency: now - timestamp,
            }),
            Some(telemetry::Variant::EnvironmentMetrics(metrics)) => Some(Self {
                metrics: MshMetrics::EnvironmentMetrics(
                    metrics.temperature?,
                    metrics.relative_humidity?,
                ),
                host_info,
                rssi_snr,
                timestamp,
                latency: now - timestamp,
            }),
            _ => None,
        }
    }

    fn parse_position(
        position: PositionProto,
        host_info: HostInfo,
        mut rssi_snr: Option<LoraSignalInfo>,
        now: DateTime<FixedOffset>,
        recv_position: Option<PositionName>,
    ) -> Option<Self> {
        let timestamp = Self::timestamp(position.time, now.offset());
        let position = Position {
            lat: position.latitude_i? as f32 / 10_000_000.,
            lon: position.longitude_i? as f32 / 10_000_000.,
            elevation: position.altitude?,
            timestamp,
        };
        if let Some(recv) = recv_position
            && let Some(rssi_snr) = rssi_snr.as_mut()
            && let Ok(distance) = position.distance_m(&recv.position)
        {
            rssi_snr.add_distance(distance as f32, &recv.name);
        }

        Some(Self {
            metrics: MshMetrics::Position(position),
            host_info,
            timestamp,
            latency: now - timestamp,
            rssi_snr,
        })
    }

    fn parse_data(
        data: Data,
        host_info: HostInfo,
        now: DateTime<FixedOffset>,
        rssi_snr: Option<LoraSignalInfo>,
        recv_position: Option<PositionName>,
    ) -> crate::Result<Option<Self>> {
        match data.portnum {
            TELEMETRY_APP => {
                let telemetry = Telemetry::decode(data.payload.as_slice())?;
                Ok(Self::parse_telemetry(telemetry, host_info, rssi_snr, now))
            }
            POSITION_APP => {
                let position = PositionProto::decode(data.payload.as_slice())?;
                Ok(Self::parse_position(
                    position,
                    host_info,
                    rssi_snr,
                    now,
                    recv_position,
                ))
            }
            _ => Ok(None),
        }
    }
}

/// Parse SiPunchLog from a MeshPacket proto.
///
/// # Arguments
/// * `packet` - The MeshPacket.
/// * `now` - The timestamp when this proto was received.
/// * `dns` - DNS records, mapping MAC addresses to strings
pub fn punches_from_mesh_packet(
    packet: MeshPacket,
    now: DateTime<FixedOffset>,
    dns: &HashMap<MacAddress, String>,
) -> crate::Result<Vec<SiPunchLog>> {
    let rssi_snr = LoraSignalInfo::from_mesh_packet(&packet);
    let MeshPacket {
        from,
        payload_variant,
        channel,
        ..
    } = packet;
    let mac_address = MacAddress::Meshtastic(from);
    let Some(PayloadVariant::Decoded(Data {
        portnum: SERIAL_APP,
        payload,
        ..
    })) = payload_variant
    else {
        // Encrypted message or wrong portnum
        return Err(Error::EncryptionError {
            node_id: from,
            channel_id: channel,
        });
    };

    let name = dns.get(&mac_address).map_or("Unknown", String::as_str);
    let host_info = HostInfo {
        name: name.to_owned(),
        mac_address,
    };

    let mut result = Vec::with_capacity(payload.len() / 20);
    let punches = SiPunch::punches_from_payload::<100>(&payload, now.date_naive(), now.offset());
    for punch in punches {
        match punch {
            Ok(punch) => {
                result.push(SiPunchLog {
                    latency: now - punch.time,
                    punch,
                    host_info: host_info.clone(),
                    rssi_snr: rssi_snr.clone(),
                });
            }
            Err(err) => {
                error!("Error decoding punch from {}: {}", host_info.name, err);
            }
        }
    }

    Ok(result)
}

/// Port number for the telemetry app.
pub const TELEMETRY_APP: i32 = PortNum::TelemetryApp as i32;
/// Port number for the position app.
pub const POSITION_APP: i32 = PortNum::PositionApp as i32;
/// Port number for the serial app.
pub const SERIAL_APP: i32 = PortNum::SerialApp as i32;

impl fmt::Display for MeshtasticLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let timestamp = self.timestamp.format("%H:%M:%S");
        write!(f, "{} {timestamp}:", self.host_info.name)?;
        match self.metrics {
            MshMetrics::Battery { voltage, percent } => {
                write!(f, " batt {:.3}V {}%", voltage, percent)?;
            }
            MshMetrics::EnvironmentMetrics(temperature, relative_humidity) => {
                write!(f, " {temperature}°C {relative_humidity}% humid.")?;
            }
            MshMetrics::Position(Position {
                lat,
                lon,
                elevation,
                ..
            }) => {
                write!(f, " coords {:.5} {:.5} {}m", lat, lon, elevation)?;
            }
        }
        let millis = self.latency.num_milliseconds() as f64 / 1000.0;
        write!(f, ", latency {:4.2}s", millis)?;
        if let Some(LoraSignalInfo {
            rssi_dbm,
            snr,
            hop_count,
            distance,
        }) = &self.rssi_snr
        {
            match distance {
                None => write!(f, ", {}dBm {:.2}SNR ({} hops)", rssi_dbm, snr, hop_count)?,
                Some((meters, name)) => write!(
                    f,
                    ", {rssi_dbm}dBm {snr:.2}SNR ({} hops), {:.2}km from {name}",
                    hop_count,
                    meters / 1000.0,
                )?,
            }
        };
        Ok(())
    }
}

#[cfg(test)]
mod test_meshtastic {
    use super::*;
    use yaroc_common::punch::SiPunchMode;
    use crate::test_utils::decoded_service_envelope;
    use meshtastic::protobufs::{DeviceMetrics, EnvironmentMetrics, telemetry::Variant};

    fn telemetry_service_envelope(
        from: u32,
        telemetry_variant: telemetry::Variant,
        timetamp_ms: u32,
        rx_rssi: i32,
        rx_snr: f32,
    ) -> Vec<u8> {
        let telemetry = Telemetry {
            time: timetamp_ms,
            variant: Some(telemetry_variant),
        };
        let mut envelope =
            decoded_service_envelope(from, PortNum::TelemetryApp, telemetry.encode_to_vec(), "");
        let packet = envelope.packet.as_mut().unwrap();
        packet.rx_rssi = rx_rssi;
        packet.rx_snr = rx_snr;
        envelope.encode_to_vec()
    }

    #[test]
    fn test_volt_batt() {
        let timestamp = DateTime::parse_from_rfc3339("2024-01-29T21:34:49+01:00").unwrap();
        let log_message = MeshtasticLog {
            host_info: HostInfo {
                name: "spr01".into(),
                mac_address: MacAddress::Meshtastic(0x1234),
            },
            timestamp,
            latency: Duration::milliseconds(1230),
            metrics: MshMetrics::Battery {
                voltage: 4.012,
                percent: 82,
            },
            rssi_snr: None,
        };
        assert_eq!(
            format!("{log_message}"),
            "spr01 21:34:49: batt 4.012V 82%, latency 1.23s"
        );
    }

    #[test]
    fn test_position_format() {
        let timestamp = DateTime::parse_from_rfc3339("2024-01-29T13:15:25+01:00").unwrap();
        let log_message = MeshtasticLog {
            host_info: HostInfo {
                name: "spr01".into(),
                mac_address: MacAddress::Meshtastic(0x1234),
            },
            timestamp,
            latency: Duration::milliseconds(1230),
            metrics: MshMetrics::Position(Position {
                lat: 48.29633,
                lon: 17.26675,
                elevation: 170,
                timestamp,
            }),
            rssi_snr: None,
        };
        assert_eq!(
            format!("{log_message}"),
            "spr01 13:15:25: coords 48.29633 17.26675 170m, latency 1.23s",
        );
    }

    #[test]
    fn test_position_dbm_format() {
        let timestamp = DateTime::parse_from_rfc3339("2024-01-29T13:15:25+01:00").unwrap();
        let log_message = MeshtasticLog {
            host_info: HostInfo {
                name: "spr01".into(),
                mac_address: MacAddress::Meshtastic(0x1234),
            },
            timestamp,
            latency: Duration::milliseconds(1230),
            metrics: MshMetrics::Position(Position {
                lat: 48.29633,
                lon: 17.26675,
                elevation: 170,
                timestamp,
            }),
            rssi_snr: Some(LoraSignalInfo {
                rssi_dbm: -80,
                snr: 4.25,
                hop_count: 3,
                distance: Some((813., "spr02".into())),
            }),
        };
        assert_eq!(
            format!("{log_message}"),
            "spr01 13:15:25: coords 48.29633 17.26675 170m, latency 1.23s, -80dBm 4.25SNR (3 hops), \
            0.81km from spr02"
        );
    }

    #[test]
    fn test_device_metrics_parsing() {
        let device_metrics = DeviceMetrics {
            voltage: Some(3.87),
            battery_level: Some(76),
            ..Default::default()
        };
        let message = telemetry_service_envelope(
            0x123456,
            Variant::DeviceMetrics(device_metrics),
            1735157442,
            -98,
            4.0,
        );
        let now = DateTime::from_timestamp(1735157447, 0).unwrap().fixed_offset();
        let dns = HashMap::from([(MacAddress::Meshtastic(0x123456), "yaroc1".to_owned())]);
        let (log_message, _) =
            MeshtasticLog::from_service_envelope(&message, now, &dns, None).unwrap();
        let log_message = log_message.unwrap();

        assert_eq!(
            log_message.rssi_snr,
            Some(LoraSignalInfo {
                rssi_dbm: -98,
                snr: 4.0,
                hop_count: 0,
                distance: None
            })
        );
        assert_eq!(log_message.host_info.name, "yaroc1");
        assert_eq!(
            log_message.host_info.mac_address,
            MacAddress::Meshtastic(0x123456)
        );
        let timestamp = DateTime::from_timestamp(1735157442, 0).unwrap();
        assert_eq!(log_message.timestamp, timestamp);
        assert_eq!(
            log_message.metrics,
            MshMetrics::Battery {
                voltage: 3.87,
                percent: 76
            }
        );
        assert_eq!(log_message.latency, Duration::seconds(5));
    }

    #[test]
    fn test_environment_metrics_parsing() {
        let environment_metrics = EnvironmentMetrics {
            temperature: Some(47.0),
            relative_humidity: Some(84.0),
            ..Default::default()
        };
        let message = telemetry_service_envelope(
            0x123456,
            Variant::EnvironmentMetrics(environment_metrics),
            1735157442,
            -98,
            4.0,
        );
        let now = DateTime::from_timestamp(1735157447, 0).unwrap().fixed_offset();
        let (log_message, _) =
            MeshtasticLog::from_service_envelope(&message, now, &HashMap::new(), None).unwrap();
        let log_message = log_message.unwrap();

        assert_eq!(
            log_message.rssi_snr,
            Some(LoraSignalInfo {
                rssi_dbm: -98,
                snr: 4.0,
                hop_count: 0,
                distance: None
            })
        );
        assert_eq!(
            log_message.host_info.mac_address,
            MacAddress::Meshtastic(0x123456)
        );
        let timestamp = DateTime::from_timestamp(1735157442, 0).unwrap();
        assert_eq!(log_message.timestamp, timestamp);
        assert_eq!(log_message.latency, Duration::seconds(5));
        assert_eq!(
            log_message.metrics,
            MshMetrics::EnvironmentMetrics(47.0, 84.0)
        );
    }

    #[test]
    fn test_telemetry_uses_now_timezone() {
        let device_metrics = DeviceMetrics {
            voltage: Some(3.87),
            battery_level: Some(76),
            ..Default::default()
        };
        // 2024-12-25T19:50:42Z
        let message = telemetry_service_envelope(
            0x123456,
            Variant::DeviceMetrics(device_metrics),
            1735156242,
            -98,
            4.0,
        );
        let dns = HashMap::from([(MacAddress::Meshtastic(0x123456), "yaroc1".to_owned())]);

        for offset_secs in [5 * 3600 + 45 * 60, -4 * 3600] {
            let tz = FixedOffset::east_opt(offset_secs).unwrap();
            let now = DateTime::from_timestamp(1735156247, 0).unwrap().with_timezone(&tz);
            let (log_message, _) =
                MeshtasticLog::from_service_envelope(&message, now, &dns, None).unwrap();
            let log_message = log_message.unwrap();
            assert_eq!(log_message.timestamp.offset(), &tz);
            assert_eq!(log_message.latency, Duration::seconds(5));
        }
    }

    #[test]
    fn test_position_uses_now_timezone() {
        let position = PositionProto {
            latitude_i: Some(482_963_300),
            longitude_i: Some(172_667_500),
            altitude: Some(170),
            time: 1735156242,
            ..Default::default()
        };
        let message =
            decoded_service_envelope(0x123456, PortNum::PositionApp, position.encode_to_vec(), "")
                .encode_to_vec();
        let dns = HashMap::from([(MacAddress::Meshtastic(0x123456), "yaroc1".to_owned())]);

        for offset_secs in [5 * 3600 + 45 * 60, -4 * 3600] {
            let tz = FixedOffset::east_opt(offset_secs).unwrap();
            let now = DateTime::from_timestamp(1735156247, 0).unwrap().with_timezone(&tz);
            let (log_message, _) =
                MeshtasticLog::from_service_envelope(&message, now, &dns, None).unwrap();
            let log_message = log_message.unwrap();
            assert_eq!(log_message.timestamp.offset(), &tz);
            match log_message.metrics {
                MshMetrics::Position(pos) => assert_eq!(pos.timestamp.offset(), &tz),
                other => panic!("Expected MshMetrics::Position, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_signal_strength() {
        use yaroc_common::status::SignalStrength;
        let mut rssi_snr = LoraSignalInfo::new(-90, 5.0, 0).unwrap();
        assert_eq!(rssi_snr.signal_strength(), SignalStrength::Excellent);

        rssi_snr = LoraSignalInfo::new(-100, 0.0, 0).unwrap();
        assert_eq!(rssi_snr.signal_strength(), SignalStrength::Excellent);

        rssi_snr = LoraSignalInfo::new(-105, -5.0, 0).unwrap();
        assert_eq!(rssi_snr.signal_strength(), SignalStrength::Good);

        rssi_snr = LoraSignalInfo::new(-115, -5.0, 0).unwrap();
        assert_eq!(rssi_snr.signal_strength(), SignalStrength::Good);

        rssi_snr = LoraSignalInfo::new(-115, -10.0, 0).unwrap();
        assert_eq!(rssi_snr.signal_strength(), SignalStrength::Fair);

        rssi_snr = LoraSignalInfo::new(-125, -10.0, 0).unwrap();
        assert_eq!(rssi_snr.signal_strength(), SignalStrength::Fair);

        rssi_snr = LoraSignalInfo::new(-130, -20.0, 0).unwrap();
        assert_eq!(rssi_snr.signal_strength(), SignalStrength::Weak);

        let ts = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let lora_log = MeshtasticLog {
            metrics: MshMetrics::Battery {
                voltage: 4.0,
                percent: 80,
            },
            host_info: HostInfo::default(),
            rssi_snr: Some(LoraSignalInfo::new(-110, -2.5, 1).unwrap()),
            timestamp: ts,
            latency: Duration::zero(),
        };
        assert_eq!(lora_log.signal_strength(), SignalStrength::Good);

        let wired_log = MeshtasticLog {
            rssi_snr: None,
            ..lora_log
        };
        assert_eq!(wired_log.signal_strength(), SignalStrength::Excellent);
    }

    #[test]
    fn test_mesh_packet_parsing() {
        let telemetry = Telemetry {
            time: 1735157442,
            variant: Some(Variant::DeviceMetrics(DeviceMetrics {
                battery_level: Some(47),
                voltage: Some(3.712),
                ..Default::default()
            })),
        };
        let data = Data {
            portnum: PortNum::TelemetryApp as i32,
            payload: telemetry.encode_to_vec(),
            ..Default::default()
        };
        let packet = MeshPacket {
            from: 0x123456,
            payload_variant: Some(PayloadVariant::Decoded(data)),
            rx_rssi: -90,
            rx_snr: 5.0,
            hop_start: 3,
            hop_limit: 2,
            ..Default::default()
        };

        let now = DateTime::from_timestamp(1735157447, 0).unwrap().fixed_offset();
        let dns = HashMap::from([(MacAddress::Meshtastic(0x123456), "yaroc1".to_owned())]);
        let log_message =
            MeshtasticLog::from_mesh_packet(packet, now, &dns, None).unwrap().unwrap();

        assert_eq!(
            log_message.rssi_snr,
            Some(LoraSignalInfo {
                rssi_dbm: -90,
                snr: 5.0,
                hop_count: 1,
                distance: None
            })
        );
        assert_eq!(log_message.host_info.name, "yaroc1");
        assert_eq!(
            log_message.host_info.mac_address,
            MacAddress::Meshtastic(0x123456)
        );
    }

    #[test]
    fn test_punches_from_mesh_packet() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03+01:00")
            .unwrap()
            .fixed_offset();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control).raw;

        let data = Data {
            portnum: PortNum::SerialApp as i32,
            payload: punch.to_vec(),
            ..Default::default()
        };
        let packet = MeshPacket {
            from: 0x123456,
            payload_variant: Some(PayloadVariant::Decoded(data)),
            rx_rssi: -90,
            rx_snr: 4.5,
            hop_start: 3,
            hop_limit: 2,
            ..Default::default()
        };

        let now = DateTime::parse_from_rfc3339("2023-11-23T10:00:05+01:00")
            .unwrap()
            .fixed_offset();
        let dns = HashMap::from([(MacAddress::Meshtastic(0x123456), "yaroc1".to_owned())]);
        let punches = punches_from_mesh_packet(packet, now, &dns).unwrap();

        assert_eq!(punches.len(), 1);
        assert_eq!(punches[0].punch.code, 47);
        assert_eq!(punches[0].punch.card, 1715004);
        let rssi_snr = punches[0].rssi_snr.clone().unwrap();
        assert_eq!(rssi_snr.rssi_dbm, -90);
        assert_eq!(rssi_snr.snr, 4.5);
        assert_eq!(rssi_snr.hop_count, 1);
    }
}

#[cfg(test)]
mod test_time {
    use super::*;

    #[test]
    fn test_timestamp() {
        let tz = FixedOffset::east_opt(3600).unwrap();
        let timestamp = MeshtasticLog::datetime_from_secs(1706523131, &tz)
            .format("%H:%M:%S.%3f")
            .to_string();
        assert_eq!("11:12:11.000", timestamp);
    }

    #[test]
    fn test_proto_timestamp_now() {
        let tz = FixedOffset::east_opt(3600).unwrap();
        let now = Local::now().with_timezone(&tz);
        let now_through_proto = MeshtasticLog::datetime_from_secs(now.timestamp(), &tz);
        let now_formatted = now.format("%Y-%m-%d %H:%M:%S").to_string();
        assert_eq!(
            now_formatted,
            now_through_proto.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
    }
}
