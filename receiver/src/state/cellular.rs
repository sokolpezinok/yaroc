use std::collections::HashSet;

use chrono::{DateTime, FixedOffset};
use femtopb::Message as _;
use log::{error, warn};

use super::types::{NodeInfo, SignalInfo};
use crate::logs::{CellularLogMessage, SiPunchLog};
use crate::system_info::HostInfo;
use yaroc_common::proto::{Punches, Status};
use yaroc_common::punch::SiPunch;
use yaroc_common::status::{CellSignalInfo, SignalStrength, voltage_to_percent};

/// Connection and cellular signal state of a cellular node.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub enum CellularState {
    /// The node is disconnected or has timed out.
    #[default]
    Disconnected,
    /// Connected without cellular signal metrics.
    Connected,
    /// Connected with cellular signal metrics.
    Cell(CellSignalInfo),
}

impl CellularState {
    /// Returns the signal strength of the cellular connection.
    pub fn signal_strength(&self) -> SignalStrength {
        match self {
            Self::Disconnected => SignalStrength::Disconnected,
            Self::Connected => SignalStrength::Weak,
            Self::Cell(cell_signal_info) => cell_signal_info.signal_strength(),
        }
    }
}

/// Tracks the diagnostic status and accumulated station codes of a cellular node.
#[derive(Default, Clone)]
pub struct CellularNodeStatus {
    /// Information about the host device (MAC, name).
    host_info: HostInfo,
    /// Connection and cellular signal state of the node.
    state: CellularState,
    /// Current battery level of the node in percent.
    battery_percentage: Option<u8>,
    /// Last reported CPU temperature in degrees Celsius.
    cpu_temperature: Option<f32>,
    /// Set of station codes that have been punched through this node.
    codes: HashSet<u16>,
    /// Timestamp of the last received status update.
    last_update: Option<DateTime<FixedOffset>>,
    /// Timestamp of the last recorded punch.
    last_punch: Option<DateTime<FixedOffset>>,
}

impl CellularNodeStatus {
    /// Creates a new, default status tracker for the given cellular host.
    pub fn new(host_info: HostInfo) -> Self {
        Self {
            host_info,
            state: CellularState::Connected,
            ..Self::default()
        }
    }

    /// Returns the friendly name of the cellular host.
    pub(super) fn name(&self) -> &str {
        &self.host_info.name
    }

    /// Returns whether the node is currently considered connected.
    pub fn is_connected(&self) -> bool {
        !matches!(self.state, CellularState::Disconnected)
    }

    /// Simulates or updates a disconnection event by clearing signal state.
    pub fn disconnect(&mut self) {
        self.state = CellularState::Disconnected;
    }

    /// Translates raw battery voltage into a percentage and stores it.
    pub fn update_voltage(&mut self, mv: u16) {
        let percent = voltage_to_percent(mv);
        self.battery_percentage = Some(percent);
    }

    /// Updates the signal state and update timestamp upon a status update.
    pub fn mqtt_connect_update(
        &mut self,
        signal_info: Option<CellSignalInfo>,
        now: DateTime<FixedOffset>,
    ) {
        self.state = match signal_info {
            Some(signal_info) => CellularState::Cell(signal_info),
            None => CellularState::Connected,
        };
        self.last_update = Some(now);
    }

    /// Applies a decoded [`CellularLogMessage`] to this node's status.
    ///
    /// Returns `true` if the message represents a disconnection event.
    pub(super) fn apply_log(
        &mut self,
        log: &CellularLogMessage,
        now: DateTime<FixedOffset>,
    ) -> bool {
        match log {
            CellularLogMessage::MCH(mch_log) => {
                let mch = &mch_log.mini_call_home;
                self.mqtt_connect_update(mch.signal_info, now);
                if let Some(batt_mv) = mch.batt_mv {
                    self.update_voltage(batt_mv);
                }
                if let Some(temp) = mch.cpu_temperature.filter(|t| t.is_finite()) {
                    self.cpu_temperature = Some(temp);
                }
                false
            }
            CellularLogMessage::Disconnected { .. } => {
                self.disconnect();
                true
            }
            CellularLogMessage::DeviceEvent { .. } => {
                if !self.is_connected() {
                    self.state = CellularState::Connected;
                }
                false
            }
        }
    }

    /// Updates punch-related metrics, storing the punch time and recording the code.
    pub fn punch(&mut self, punch: &SiPunch) {
        if !self.is_connected() {
            self.state = CellularState::Connected;
        }
        self.last_punch = self.last_punch.max(Some(punch.time));
        self.codes.insert(punch.code);
    }

    /// Converts the cellular node status into a standard, serializable [`NodeInfo`].
    pub fn serialize(&self) -> NodeInfo {
        NodeInfo {
            name: self.host_info.name.clone(),
            signal_info: SignalInfo::Cellular(self.state),
            battery_percentage: self.battery_percentage,
            cpu_temperature: self.cpu_temperature,
            codes: self.codes.iter().copied().collect(),
            last_update: self.last_update,
            last_punch: self.last_punch,
        }
    }

    /// Returns the signal strength of the cellular connection.
    pub fn signal_strength(&self) -> SignalStrength {
        self.state.signal_strength()
    }
}

/// Decodes a cellular `Status` protobuf payload into a [`CellularLogMessage`].
pub(super) fn decode_status(
    payload: &[u8],
    host_info: HostInfo,
    now: DateTime<FixedOffset>,
) -> crate::Result<CellularLogMessage> {
    let status_proto = Status::decode(payload)?;
    CellularLogMessage::from_proto(status_proto, host_info, now)
}

/// Decodes a cellular `Punches` protobuf payload into a list of [`SiPunchLog`]s.
pub(super) fn decode_punches(
    payload: &[u8],
    host_info: HostInfo,
    now: DateTime<FixedOffset>,
) -> crate::Result<Vec<SiPunchLog>> {
    let punches = Punches::decode(payload)?;
    let mut result = Vec::with_capacity(punches.punches.len());
    for punch in punches.punches.into_iter().flatten() {
        let si_punch_log = SiPunchLog::from_bytes(punch, host_info.clone(), now);
        let Some((si_punch_log, rest)) = si_punch_log else {
            error!("Wrong punch format: {:?}", punch);
            return Err(yaroc_common::error::Error::ParseError.into());
        };
        result.push(si_punch_log);
        if !rest.is_empty() {
            warn!("Residual bytes after parsing punch: {rest:?}");
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::Local;
    use femtopb::{EnumValue, Repeated};
    use yaroc_common::proto::status::Msg;
    use yaroc_common::proto::{MiniCallHome, Timestamp};
    use yaroc_common::status::CellNetworkType;

    use crate::system_info::MacAddress;

    #[test]
    fn test_cellular_punch_monotonicity() {
        let mut status = CellularNodeStatus::default();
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
    fn test_cellular_node_signal_strength() {
        let now = Local::now().into();
        let mut status = CellularNodeStatus::default();
        assert_eq!(status.signal_strength(), SignalStrength::Disconnected);

        status.mqtt_connect_update(None, now);
        assert_eq!(status.signal_strength(), SignalStrength::Weak);

        status.mqtt_connect_update(
            Some(CellSignalInfo {
                network_type: CellNetworkType::Lte,
                rsrp_dbm: -90,
                snr_cb: 140,
                cellid: None,
            }),
            now,
        );
        assert_eq!(status.signal_strength(), SignalStrength::Excellent);

        status.disconnect();
        assert_eq!(status.signal_strength(), SignalStrength::Disconnected);
    }

    #[test]
    fn test_cellular_apply_log_mch_filters_non_finite_temp() {
        use crate::logs::MiniCallHomeLog;
        use yaroc_common::status::MiniCallHome as StatusMiniCallHome;

        let host = HostInfo::new("spe01", MacAddress::default());
        let now = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+01:00").unwrap();
        let mut status = CellularNodeStatus::new(host.clone());

        for temp in [47.0_f32, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let log = CellularLogMessage::MCH(MiniCallHomeLog {
                mini_call_home: StatusMiniCallHome {
                    cpu_temperature: Some(temp),
                    ..Default::default()
                },
                host_info: host.clone(),
                latency: chrono::Duration::zero(),
            });
            assert!(!status.apply_log(&log, now));
        }

        assert_eq!(status.serialize().cpu_temperature, Some(47.0));
    }

    #[test]
    fn test_cellular_apply_log_disconnect_and_device_event_reconnect() {
        let host = HostInfo::new("spe01", MacAddress::default());
        let t1 = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+01:00").unwrap();
        let t2 = DateTime::parse_from_rfc3339("2026-06-19T10:05:00+01:00").unwrap();
        let mut status = CellularNodeStatus::new(host.clone());
        status.mqtt_connect_update(None, t1);

        let disconnected = CellularLogMessage::Disconnected {
            host_info: host.clone(),
            client: "spe01".to_owned(),
        };
        assert!(status.apply_log(&disconnected, t2));
        assert!(!status.is_connected());
        assert_eq!(
            status.serialize().signal_info,
            SignalInfo::Cellular(CellularState::Disconnected)
        );
        assert_eq!(status.serialize().last_update, Some(t1));

        let dev_event = CellularLogMessage::DeviceEvent {
            host_info: host,
            device_port: "/dev/ttyUSB0".to_owned(),
            added: true,
        };
        assert!(!status.apply_log(&dev_event, t2));
        assert!(status.is_connected());
        assert_eq!(
            status.serialize().signal_info,
            SignalInfo::Cellular(CellularState::Connected)
        );
    }

    #[test]
    fn test_decode_punches_valid() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, 2).raw;
        let punches_slice: &[&[u8]] = &[&punch];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();

        let host = HostInfo::new("spe01", MacAddress::default());
        let punch_logs = decode_punches(&buf, host, Local::now().into()).unwrap();
        assert_eq!(punch_logs.len(), 1);
        assert_eq!(punch_logs[0].punch.code, 47);
        assert_eq!(punch_logs[0].punch.card, 1715004);
    }

    #[test]
    fn test_decode_punches_invalid_returns_error() {
        let punches_slice: &[&[u8]] = &[b"\x12\x43\xa7"];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();

        let host = HostInfo::new("spe01", MacAddress::default());
        let err = decode_punches(&buf, host, Local::now().into()).unwrap_err();
        std::assert_matches!(
            err,
            crate::error::Error::CommonError(yaroc_common::error::Error::ParseError)
        );
    }

    #[test]
    fn test_decode_punches_different_timezone() {
        let fin_tz = FixedOffset::east_opt(3 * 3600).unwrap();
        let punch_time = DateTime::parse_from_rfc3339("2026-06-19T11:24:00+03:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, punch_time, 2).raw;
        let punches_slice: &[&[u8]] = &[&punch];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();

        let server_now = DateTime::parse_from_rfc3339("2026-06-19T10:24:03+02:00").unwrap();
        let now = server_now.with_timezone(&fin_tz);
        let host = HostInfo::new("spe01", MacAddress::default());

        let punch_logs = decode_punches(&buf, host, now).unwrap();
        assert_eq!(punch_logs.len(), 1);
        assert_eq!(punch_logs[0].punch.time, punch_time);
        assert_eq!(punch_logs[0].punch.time.offset(), &fin_tz);
        assert_eq!(punch_logs[0].punch.code, 47);
        assert_eq!(punch_logs[0].punch.card, 1715004);
    }

    #[test]
    fn test_decode_status_mch() {
        let timestamp = Timestamp {
            millis_epoch: 1_706_523_131_124, // 2024-01-29T11:12:11.124+01:00
            ..Default::default()
        };
        let status = Status {
            msg: Some(Msg::MiniCallHome(MiniCallHome {
                cpu_temperature: 47.0,
                millivolts: 3847,
                network_type: EnumValue::Known(yaroc_common::proto::CellNetworkType::LteM),
                rsrp_dbm: -80,
                signal_snr_cb: 120,
                time: Some(timestamp),
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut buffer = vec![0u8; status.encoded_len()];
        status.encode(&mut buffer.as_mut_slice()).unwrap();

        let tz = FixedOffset::east_opt(3600).unwrap();
        let now = Local::now().with_timezone(&tz);
        let host = HostInfo::new("spe01", MacAddress::default());
        let log_message = decode_status(&buffer, host, now).unwrap();
        assert!(
            format!("{log_message}")
                .starts_with("spe01 11:12:11: 47.0°C, RSRP  -80 SNR 12.0   LTE-M, 3.85V")
        );
    }
}
