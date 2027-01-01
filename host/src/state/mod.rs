use ::meshtastic::protobufs::{MeshPacket, ServiceEnvelope};
use chrono::DateTime;
use chrono::prelude::*;
use log::{debug, info, trace};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use crate::error::Error;
use crate::logs::{CellularLogMessage, SiPunchLog};
use crate::meshtastic::{
    LoraSignalInfo, MeshtasticLog, POSITION_APP, PositionName, SERIAL_APP, TELEMETRY_APP,
    punches_from_mesh_packet,
};
use crate::mqtt::Message as MqttMessage;
use crate::system_info::{HostInfo, MacAddress};

mod cellular;
mod meshtastic;
mod timeouts;
mod types;

pub use cellular::{CellularNodeStatus, CellularState};
pub use meshtastic::{MeshtasticNodeStatus, MeshtasticState};
use timeouts::NodeTimeouts;
pub use types::{Event, NodeInfo, SignalInfo};

/// Tracks the statuses, connection states, and data collections of the whole node fleet.
///
/// It coordinates processing of messages from both cellular and Meshtastic nodes,
/// handles timeouts, and emits node info updates on state transitions.
pub struct FleetState {
    /// A simple DNS-like map associating node MAC addresses with user-friendly names.
    dns: HashMap<MacAddress, String>,
    /// State of all cellular nodes.
    cellular_statuses: HashMap<MacAddress, CellularNodeStatus>,
    /// State of all Meshtastic nodes.
    meshtastic_statuses: HashMap<MacAddress, MeshtasticNodeStatus>,
    /// Tracks timeouts of nodes to detect disconnects.
    timeouts: NodeTimeouts,
    /// The duration since the last activity before a cellular node is considered offline.
    cellular_timeout: Duration,
    /// The duration since the last activity before a Meshtastic node is considered offline.
    meshtastic_timeout: Duration,
    /// Pending node connectivity transition events queued during message processing.
    pending_events: VecDeque<Event>,
    /// Optional fixed timezone offset used for timestamps (`None` uses the local timezone dynamically).
    timezone: Option<FixedOffset>,
}

impl Default for FleetState {
    /// Creates a default empty [`FleetState`] tracker.
    fn default() -> Self {
        Self {
            dns: HashMap::new(),
            cellular_statuses: HashMap::new(),
            meshtastic_statuses: HashMap::new(),
            timeouts: NodeTimeouts::default(),
            meshtastic_timeout: Duration::from_secs(600),
            cellular_timeout: Duration::from_secs(120),
            pending_events: VecDeque::new(),
            timezone: None,
        }
    }
}

impl FleetState {
    /// Creates a new [`FleetState`] tracker.
    ///
    /// # Arguments
    ///
    /// * `dns` - Mapping of device friendly names to MAC addresses.
    pub fn new(dns: Vec<(String, MacAddress)>) -> Self {
        Self {
            dns: dns.into_iter().map(|(name, mac)| (mac, name)).collect(),
            ..Default::default()
        }
    }

    /// Sets the inactivity timeout limit for cellular nodes.
    pub fn with_cellular_timeout(mut self, timeout: Duration) -> Self {
        self.cellular_timeout = timeout;
        self
    }

    /// Sets the inactivity timeout limit for Meshtastic nodes.
    pub fn with_meshtastic_timeout(mut self, timeout: Duration) -> Self {
        self.meshtastic_timeout = timeout;
        self
    }

    /// Sets the timezone offset to use.
    pub fn with_timezone(mut self, timezone: FixedOffset) -> Self {
        self.timezone = Some(timezone);
        self
    }

    /// Converts an arrival timestamp to the configured timezone, or preserves its local offset.
    fn resolve_time(&self, now: DateTime<Local>) -> DateTime<FixedOffset> {
        match self.timezone {
            Some(tz) => now.with_timezone(&tz),
            None => now.fixed_offset(),
        }
    }

    /// Processes an incoming MQTT message and returns a parsed system event, if applicable.
    pub fn process_mqtt_message(
        &mut self,
        mqtt_message: MqttMessage,
    ) -> crate::Result<Option<Event>> {
        match mqtt_message {
            MqttMessage::CellularStatus(mac_address, now, payload) => self
                .status_update(&payload, mac_address, self.resolve_time(now))
                .map(|msg| Some(Event::CellularLog(msg))),
            MqttMessage::Punches(mac_address, now, payload) => self
                .punches(&payload, mac_address, self.resolve_time(now))
                .map(|msg| Some(Event::SiPunches(msg))),
            MqttMessage::MeshtasticSerial(_, now, payload) => self
                .msh_serial_service_envelope(&payload, self.resolve_time(now))
                .map(|(msg, envelope)| Some(Event::SiPunchesMeshtastic(msg, envelope))),
            MqttMessage::MeshtasticStatus(recv_mac_address, now, payload) => self
                .msh_status_service_envelope(&payload, self.resolve_time(now), recv_mac_address)
                .map(|msg| {
                    msg.map(|(log, envelope)| Event::MeshtasticLog(log, Box::new(envelope)))
                }),
        }
    }

    /// Processes a `ServiceEnvelope` received from a Meshtastic mesh node.
    pub fn process_mesh_packet(
        &mut self,
        service_envelope: ServiceEnvelope,
        recv_mac_address: MacAddress,
        now: DateTime<FixedOffset>,
    ) -> crate::Result<Option<Event>> {
        let Some(mesh_packet) = service_envelope.packet.clone() else {
            return Ok(None);
        };
        let portnum = MeshtasticLog::get_mesh_packet_portnum(&mesh_packet);
        if let Err(Error::EncryptionError { node_id, .. }) = portnum {
            debug!(
                "Ignoring encrypted message, cannot decrypt without a key. From node ID={node_id:x}."
            );
            return Ok(None);
        }
        let portnum = portnum?;
        match portnum {
            TELEMETRY_APP | POSITION_APP => self
                .msh_status_mesh_packet(mesh_packet, now, recv_mac_address)
                .map(|log| log.map(|log| Event::MeshtasticLog(log, Box::new(service_envelope)))),
            SERIAL_APP => self
                .msh_serial_mesh_packet(mesh_packet, now)
                .map(|punches| Some(Event::SiPunchesMeshtastic(punches, service_envelope))),
            _ => Ok(None),
        }
    }

    /// Parses cellular Status messages, updating target connection and power levels.
    fn status_update(
        &mut self,
        payload: &[u8],
        mac_address: MacAddress,
        now: DateTime<FixedOffset>,
    ) -> crate::Result<CellularLogMessage> {
        let host_info = self.resolve(mac_address);
        let log_message = cellular::decode_status(payload, host_info, now)?;
        if matches!(log_message, CellularLogMessage::Disconnected { .. }) {
            let status = self.get_or_insert_cellular(mac_address, false);
            let was_connected = status.is_connected();
            status.apply_log(&log_message, now);
            let name = status.name().to_string();
            self.timeouts.cancel(&mac_address);
            if was_connected {
                self.pending_events.push_back(Event::NodeDisconnected { mac_address, name });
            }
        } else {
            self.cellular_node_status(mac_address).apply_log(&log_message, now);
        }
        Ok(log_message)
    }

    /// Parses cellular Punches messages, updating local punch caches and status.
    fn punches(
        &mut self,
        payload: &[u8],
        mac_address: MacAddress,
        now: DateTime<FixedOffset>,
    ) -> Result<Vec<SiPunchLog>, Error> {
        let result = cellular::decode_punches(payload, self.resolve(mac_address), now)?;
        if !result.is_empty() {
            let status = self.cellular_node_status(mac_address);
            for si_punch_log in &result {
                status.punch(&si_punch_log.punch);
            }
        }

        Ok(result)
    }

    /// Resolves a given MAC address into a full [`HostInfo`] structure containing its name.
    fn resolve(&self, mac_address: MacAddress) -> HostInfo {
        let name = self.dns.get(&mac_address).map_or("Unknown", String::as_str);
        HostInfo::new(name, mac_address)
    }

    /// Processes a Meshtastic status update given as a `MeshPacket`.
    fn msh_status_mesh_packet(
        &mut self,
        mesh_packet: MeshPacket,
        now: DateTime<FixedOffset>,
        recv_mac_address: MacAddress,
    ) -> crate::Result<Option<MeshtasticLog>> {
        let recv_position = self.get_position_name(recv_mac_address);
        let meshtastic_log =
            MeshtasticLog::from_mesh_packet(mesh_packet, now, &self.dns, recv_position)?;
        self.msh_status_update(&meshtastic_log, now);
        Ok(meshtastic_log)
    }

    /// Processes a Meshtastic status update given as a `ServiceEnvelope`.
    fn msh_status_service_envelope(
        &mut self,
        payload: &[u8],
        now: DateTime<FixedOffset>,
        recv_mac_address: MacAddress,
    ) -> crate::Result<Option<(MeshtasticLog, ServiceEnvelope)>> {
        let recv_position = self.get_position_name(recv_mac_address);
        let (meshtastic_log, service_envelope) =
            MeshtasticLog::from_service_envelope(payload, now, &self.dns, recv_position)?;
        self.msh_status_update(&meshtastic_log, now);
        Ok(meshtastic_log.map(|log| (log, service_envelope)))
    }

    /// Updates internal metrics for a Meshtastic node from a parsed log message.
    fn msh_status_update(
        &mut self,
        log_message: &Option<MeshtasticLog>,
        now: DateTime<FixedOffset>,
    ) {
        let Some(log_message) = log_message else {
            trace!("Ignored meshtastic proto");
            return;
        };
        self.msh_node_status(&log_message.host_info).apply_log(log_message, now);
    }

    /// Processes a serial module message from Meshtastic wrapped in a `ServiceEnvelope`.
    fn msh_serial_service_envelope(
        &mut self,
        payload: &[u8],
        now: DateTime<FixedOffset>,
    ) -> crate::Result<(Vec<SiPunchLog>, ServiceEnvelope)> {
        let (packet, service_envelope) = meshtastic::decode_serial_envelope(payload)?;
        let punches = self.msh_serial_mesh_packet(packet, now)?;
        Ok((punches, service_envelope))
    }

    /// Processes a serial module message from Meshtastic given as a `MeshPacket`.
    pub fn msh_serial_mesh_packet(
        &mut self,
        packet: MeshPacket,
        now: DateTime<FixedOffset>,
    ) -> crate::Result<Vec<SiPunchLog>> {
        let mac_address = MacAddress::Meshtastic(packet.from);
        let rssi_snr = LoraSignalInfo::from_mesh_packet(&packet);
        let punches = punches_from_mesh_packet(packet, now, &self.dns)?;

        let host_info = self.resolve(mac_address);
        self.msh_node_status(&host_info).apply_punches(&punches, rssi_snr, now);
        Ok(punches)
    }

    /// Returns the `NodeInfo` summary for a single node by MAC address, if tracked.
    pub fn node_info(&self, mac_address: MacAddress) -> Option<NodeInfo> {
        self.meshtastic_statuses
            .get(&mac_address)
            .map(MeshtasticNodeStatus::serialize)
            .or_else(|| self.cellular_statuses.get(&mac_address).map(CellularNodeStatus::serialize))
    }

    /// Generates and sorts the `NodeInfo` summaries for all registered nodes.
    pub fn node_infos(&self) -> Vec<NodeInfo> {
        let mut res: Vec<_> = self
            .meshtastic_statuses
            .values()
            .map(|status| status.serialize())
            .chain(self.cellular_statuses.values().map(|status| status.serialize()))
            .collect();
        res.sort_by(|a, b| a.name.cmp(&b.name));
        res
    }

    /// Expire a node given by its MAC address, returning its name if it transitioned to disconnected.
    fn expire_node(&mut self, expired: MacAddress) -> Option<String> {
        match expired {
            MacAddress::Full(_) => {
                if let Some(status) = self.cellular_statuses.get_mut(&expired)
                    && status.is_connected()
                {
                    status.disconnect();
                    let name = status.name().to_string();
                    info!("Cellular node {name} timed out");
                    return Some(name);
                }
            }
            MacAddress::Meshtastic(_) => {
                if let Some(status) = self.meshtastic_statuses.get_mut(&expired)
                    && status.is_connected()
                {
                    status.disconnect();
                    let name = status.name.clone();
                    info!("Meshtastic node {name} timed out");
                    return Some(name);
                }
            }
        }
        None
    }

    /// Pops the next queued node connectivity transition event, if any.
    pub fn pop_pending_event(&mut self) -> Option<Event> {
        self.pending_events.pop_front()
    }

    /// Async loop selection that drains queued node transition events and expires timed-out nodes.
    pub async fn next_timer_event(&mut self) -> Event {
        if let Some(event) = self.pending_events.pop_front() {
            return event;
        }
        loop {
            let Some(expired) = self.timeouts.next_expired().await else {
                return std::future::pending().await;
            };
            if let Some(name) = self.expire_node(expired) {
                return Event::NodeTimedOut {
                    mac_address: expired,
                    name,
                };
            }
        }
    }

    /// Resolves the name of a given MAC address's position name, if tracking GPS.
    fn get_position_name(&self, mac_address: MacAddress) -> Option<PositionName> {
        let status = self.meshtastic_statuses.get(&mac_address)?;
        status
            .position
            .as_ref()
            .map(|position| PositionName::new(position, &status.name))
    }

    /// Retrieves or creates a status tracker for a given Meshtastic host, resetting its timeout.
    fn msh_node_status(&mut self, host_info: &HostInfo) -> &mut MeshtasticNodeStatus {
        let mac_addr = host_info.mac_address;
        let mut inserted = false;
        let status = self.meshtastic_statuses.entry(mac_addr).or_insert_with(|| {
            info!("New Meshtastic node discovered: {}", host_info.name);
            inserted = true;
            MeshtasticNodeStatus::new(host_info.name.clone())
        });
        if inserted || !status.is_connected() {
            self.pending_events.push_back(Event::NodeConnected {
                mac_address: mac_addr,
                name: status.name.clone(),
            });
        }
        self.timeouts.arm_or_reset(mac_addr, self.meshtastic_timeout);
        status
    }

    /// Retrieves or inserts a cellular status tracker, optionally arming its timeout.
    fn get_or_insert_cellular(
        &mut self,
        mac_addr: MacAddress,
        arm_timeout: bool,
    ) -> &mut CellularNodeStatus {
        let mut inserted = false;
        let status = self.cellular_statuses.entry(mac_addr).or_insert_with(|| {
            let name = self.dns.get(&mac_addr).map_or("Unknown", String::as_str);
            info!("New cellular node discovered: {name}");
            inserted = true;
            CellularNodeStatus::new(HostInfo::new(name, mac_addr))
        });
        if arm_timeout {
            if inserted || !status.is_connected() {
                self.pending_events.push_back(Event::NodeConnected {
                    mac_address: mac_addr,
                    name: status.name().to_string(),
                });
            }
            self.timeouts.arm_or_reset(mac_addr, self.cellular_timeout);
        }
        status
    }

    /// Retrieves or inserts a cellular status tracker for the given MAC address.
    fn cellular_node_status(&mut self, mac_addr: MacAddress) -> &mut CellularNodeStatus {
        self.get_or_insert_cellular(mac_addr, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ::meshtastic::Message;
    use ::meshtastic::protobufs::mesh_packet::PayloadVariant;
    use ::meshtastic::protobufs::telemetry::Variant;
    use ::meshtastic::protobufs::{Data, DeviceMetrics, PortNum, Telemetry};
    use chrono::Local;
    use femtopb::EnumValue;
    use yaroc_common::proto::{MiniCallHome, Timestamp};
    use yaroc_common::punch::{SiPunch, SiPunchMode};
    use yaroc_common::status::{SignalStrength, voltage_to_percent};

    use crate::meshtastic::LoraSignalInfo;
    use crate::test_utils::{
        decoded_service_envelope, disconnected_bytes, encrypted_service_envelope,
        mini_call_home_bytes, punches_bytes,
    };

    async fn assert_node_connected(
        state: &mut FleetState,
        expected_mac: MacAddress,
        expected_name: &str,
    ) {
        let event = tokio::time::timeout(Duration::from_secs(1), state.next_timer_event())
            .await
            .expect("expected Event::NodeConnected");
        std::assert_matches!(
            event,
            Event::NodeConnected {
                mac_address,
                ref name,
            } if mac_address == expected_mac && name == expected_name
        );
    }

    async fn assert_node_disconnected(
        state: &mut FleetState,
        expected_mac: MacAddress,
        expected_name: &str,
    ) {
        let event = tokio::time::timeout(Duration::from_secs(1), state.next_timer_event())
            .await
            .expect("expected Event::NodeDisconnected");
        std::assert_matches!(
            event,
            Event::NodeDisconnected {
                mac_address,
                ref name,
            } if mac_address == expected_mac && name == expected_name
        );
    }

    async fn assert_timed_out(
        state: &mut FleetState,
        expected_mac: MacAddress,
        expected_name: &str,
    ) {
        let event = tokio::time::timeout(Duration::from_secs(1), state.next_timer_event())
            .await
            .expect("expected Event::NodeTimedOut");
        std::assert_matches!(
            event,
            Event::NodeTimedOut {
                mac_address,
                ref name,
            } if mac_address == expected_mac && name == expected_name
        );
    }

    async fn assert_no_timer_event(state: &mut FleetState) {
        assert!(
            tokio::time::timeout(Duration::from_secs(1), state.next_timer_event())
                .await
                .is_err(),
            "unexpected timer event"
        );
    }

    fn sample_mini_call_home_bytes() -> Vec<u8> {
        mini_call_home_bytes(MiniCallHome {
            cpu_temperature: 47.0,
            millivolts: 3847,
            network_type: EnumValue::Known(yaroc_common::proto::CellNetworkType::LteM),
            rsrp_dbm: -80,
            signal_snr_cb: 120,
            time: Some(Timestamp {
                millis_epoch: 1_706_523_131_124, // 2024-01-29T11:12:11.124+01:00
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    fn meshtastic_envelope_bytes(
        from: u32,
        portnum: PortNum,
        payload: Vec<u8>,
        rx_rssi: i32,
        rx_snr: f32,
    ) -> Vec<u8> {
        let mut envelope = decoded_service_envelope(from, portnum, payload, "");
        let packet = envelope.packet.as_mut().unwrap();
        packet.rx_rssi = rx_rssi;
        packet.rx_snr = rx_snr;
        envelope.encode_to_vec()
    }

    #[tokio::test]
    async fn test_wrong_punch() {
        let buf = punches_bytes(&[b"\x12\x43\xa7"]);

        let mut state = FleetState::default();
        let now = Local::now().into();
        let err = state.punches(&buf, MacAddress::default(), now).unwrap_err();
        std::assert_matches!(
            err,
            Error::CommonError(yaroc_common::error::Error::ParseError)
        );
        assert!(state.node_info(MacAddress::default()).is_none());
    }

    #[tokio::test]
    async fn test_cellular_status() {
        let buffer = sample_mini_call_home_bytes();
        let mut state = FleetState::new(vec![("spe01".to_owned(), MacAddress::default())]);
        let tz = FixedOffset::east_opt(3600).unwrap();
        let now = Local::now().with_timezone(&tz);
        let log_message = state.status_update(&buffer, MacAddress::default(), now).unwrap();
        assert!(
            format!("{log_message}")
                .starts_with("spe01 11:12:11: 47.0°C, RSRP  -80 SNR 12.0   LTE-M, 3.85V")
        );

        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        assert_eq!(
            node_infos[0].battery_percentage,
            Some(voltage_to_percent(3847))
        );
        assert_eq!(node_infos[0].cpu_temperature, Some(47.0));
        std::assert_matches!(
            node_infos[0].signal_info,
            SignalInfo::Cellular(CellularState::Cell(_))
        );

        let single = state.node_info(MacAddress::default()).unwrap();
        assert_eq!(single.name, "spe01");
        assert_eq!(single.cpu_temperature, Some(47.0));
        assert!(state.node_info(MacAddress::Meshtastic(0x1234)).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn test_cellular_disconnect() {
        let mac = MacAddress::default();
        let mut state = FleetState::new(vec![("spe01".to_owned(), mac)]);
        let tz = FixedOffset::east_opt(3600).unwrap();
        let now = Local::now().with_timezone(&tz);
        // Pretend we were connected first
        state.cellular_node_status(mac).mqtt_connect_update(
            Some(yaroc_common::status::CellSignalInfo {
                network_type: yaroc_common::status::CellNetworkType::Lte,
                rsrp_dbm: -90,
                snr_cb: 110,
                cellid: None,
            }),
            now,
        );
        assert_node_connected(&mut state, mac, "spe01").await;
        assert!(state.timeouts.has_pending(&mac));

        let buffer = disconnected_bytes("spe01");
        let log_message = state.status_update(&buffer, mac, now).unwrap();
        std::assert_matches!(log_message, CellularLogMessage::Disconnected { .. });
        assert!(!state.timeouts.has_pending(&mac));

        // Disconnect should emit NodeDisconnected immediately
        assert_node_disconnected(&mut state, mac, "spe01").await;
        assert_eq!(
            state.node_infos()[0].signal_info,
            SignalInfo::Cellular(CellularState::Disconnected)
        );
        assert_no_timer_event(&mut state).await;

        // A duplicate disconnect while already disconnected should not emit another NodeDisconnected
        state.status_update(&buffer, mac, now).unwrap();
        assert_no_timer_event(&mut state).await;
    }

    #[tokio::test(start_paused = true)]
    async fn test_cellular_timeout() {
        let mac = MacAddress::Full(0x1234_5678_90ab);
        let mut state = FleetState::new(vec![("spe01".to_owned(), mac)]);

        let buffer = mini_call_home_bytes(MiniCallHome {
            network_type: EnumValue::Known(yaroc_common::proto::CellNetworkType::LteM),
            rsrp_dbm: -80,
            signal_snr_cb: 120,
            ..Default::default()
        });

        let t1 = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+01:00").unwrap();
        state.status_update(&buffer, mac, t1).unwrap();

        assert_node_connected(&mut state, mac, "spe01").await;
        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        std::assert_matches!(
            node_infos[0].signal_info,
            SignalInfo::Cellular(CellularState::Cell(_))
        );

        // Activity before the timeout expires should reset the timer without emitting NodeConnected
        tokio::time::advance(Duration::from_secs(80)).await;
        state.status_update(&buffer, mac, t1).unwrap();
        tokio::time::advance(Duration::from_secs(80)).await;
        assert_no_timer_event(&mut state).await;
        std::assert_matches!(
            state.node_infos()[0].signal_info,
            SignalInfo::Cellular(CellularState::Cell(_))
        );

        // Advancing past the remaining timeout should emit NodeTimedOut only
        tokio::time::advance(Duration::from_secs(40)).await;
        assert_timed_out(&mut state, mac, "spe01").await;
        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Cellular(CellularState::Disconnected)
        );
        assert_eq!(node_infos[0].last_update, Some(t1));
        assert!(!state.timeouts.has_pending(&mac));

        // Reconnecting after timeout should emit NodeConnected immediately and re-arm the timeout
        state.status_update(&buffer, mac, t1).unwrap();
        assert_node_connected(&mut state, mac, "spe01").await;
        std::assert_matches!(
            state.node_infos()[0].signal_info,
            SignalInfo::Cellular(CellularState::Cell(_))
        );
        assert!(state.timeouts.has_pending(&mac));
        assert_no_timer_event(&mut state).await;

        tokio::time::advance(Duration::from_secs(121)).await;
        assert_timed_out(&mut state, mac, "spe01").await;
        assert_eq!(
            state.node_infos()[0].signal_info,
            SignalInfo::Cellular(CellularState::Disconnected)
        );

        // An explicit disconnect arriving after timeout should not emit NodeDisconnected
        let disc = disconnected_bytes("spe01");
        state.status_update(&disc, mac, t1).unwrap();
        assert_no_timer_event(&mut state).await;
    }

    #[tokio::test(start_paused = true)]
    async fn test_cellular_status_without_signal_info() {
        let mac = MacAddress::default();
        let mut state = FleetState::new(vec![("spe01".to_owned(), mac)]);
        let tz = FixedOffset::east_opt(3600).unwrap();
        let t1 = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+01:00").unwrap();
        let t2 = DateTime::parse_from_rfc3339("2026-06-19T10:01:00+01:00").unwrap();

        // Non-cellular / unattached MiniCallHome marks node connected without signal info
        let buf = mini_call_home_bytes(MiniCallHome {
            cpu_temperature: 44.5,
            ..Default::default()
        });
        state.status_update(&buf, mac, t1).unwrap();

        assert_node_connected(&mut state, mac, "spe01").await;
        let node_infos = state.node_infos();
        assert_eq!(node_infos[0].last_update, Some(t1));
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Cellular(CellularState::Connected)
        );
        assert_eq!(
            node_infos[0].signal_info.signal_strength(),
            SignalStrength::Weak
        );

        // If previously on cellular, a subsequent signal-less MiniCallHome clears stale cell info
        // while keeping the node connected
        state.cellular_node_status(mac).mqtt_connect_update(
            Some(yaroc_common::status::CellSignalInfo {
                network_type: yaroc_common::status::CellNetworkType::LteM,
                rsrp_dbm: -85,
                snr_cb: 100,
                cellid: None,
            }),
            t1,
        );
        let now = t2.with_timezone(&tz);
        state.status_update(&buf, mac, now).unwrap();

        let node_infos = state.node_infos();
        assert_eq!(node_infos[0].last_update, Some(now));
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Cellular(CellularState::Connected)
        );

        // A signal-less connected node still times out to Disconnected
        tokio::time::advance(Duration::from_secs(121)).await;
        assert_timed_out(&mut state, mac, "spe01").await;
        assert_eq!(
            state.node_infos()[0].signal_info,
            SignalInfo::Cellular(CellularState::Disconnected)
        );

        // Receiving a punch reconnects the node as Connected even without a MiniCallHome
        let punch = SiPunch::new_send_last_record(1715004, 47, t2, SiPunchMode::Control).raw;
        state.punches(&punches_bytes(&[&punch]), mac, now).unwrap();

        assert_node_connected(&mut state, mac, "spe01").await;
        assert_eq!(
            state.node_infos()[0].signal_info,
            SignalInfo::Cellular(CellularState::Connected)
        );
    }

    #[tokio::test]
    async fn test_process_mqtt_message_timezone() {
        let finland_tz = FixedOffset::east_opt(3 * 3600).unwrap();
        let mut state = FleetState::default().with_timezone(finland_tz);

        // 1. Test CellularStatus message conversion
        let buffer = sample_mini_call_home_bytes();

        let server_now = Local::now();
        let msg = MqttMessage::CellularStatus(MacAddress::default(), server_now, buffer);

        let event = state.process_mqtt_message(msg).unwrap();
        if let Some(Event::CellularLog(CellularLogMessage::MCH(mch_log))) = event {
            let timestamp = mch_log.mini_call_home.timestamp.unwrap();
            assert_eq!(timestamp.offset(), &finland_tz);
            assert_eq!(timestamp.timestamp(), 1_706_523_131);
        } else {
            panic!(
                "Expected Event::CellularLog(CellularLogMessage::MCH), got {:?}",
                event
            );
        }

        // 2. Test Punches message conversion
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control).raw;
        let msg = MqttMessage::Punches(MacAddress::default(), server_now, punches_bytes(&[&punch]));
        let event = state.process_mqtt_message(msg).unwrap();
        if let Some(Event::SiPunches(punch_logs)) = event {
            assert_eq!(punch_logs.len(), 1);
            let parsed_punch = &punch_logs[0].punch;
            assert_eq!(parsed_punch.time.offset(), &finland_tz);
        } else {
            panic!("Expected Event::SiPunches, got {:?}", event);
        }
    }

    #[tokio::test]
    async fn test_default_timezone_preserves_incoming_local_offset() {
        let mut state = FleetState::default();
        let buffer = mini_call_home_bytes(MiniCallHome {
            cpu_temperature: 47.0,
            time: Some(Timestamp {
                millis_epoch: 1_706_523_131_000,
                ..Default::default()
            }),
            ..Default::default()
        });

        for rfc3339 in ["2026-01-15T12:00:00Z", "2026-07-15T12:00:00Z"] {
            let local_now = DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&Local);
            let expected_offset = *local_now.fixed_offset().offset();
            let msg = MqttMessage::CellularStatus(MacAddress::default(), local_now, buffer.clone());
            let event = state.process_mqtt_message(msg).unwrap();
            let Some(Event::CellularLog(CellularLogMessage::MCH(mch_log))) = event else {
                panic!("Expected Event::CellularLog(CellularLogMessage::MCH), got {event:?}");
            };
            assert_eq!(
                mch_log.mini_call_home.timestamp.unwrap().offset(),
                &expected_offset
            );
        }
    }

    #[tokio::test]
    async fn test_meshtastic_serial() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control).raw;

        let message =
            meshtastic_envelope_bytes(0xdeadbeef, PortNum::SerialApp, punch.to_vec(), -90, 4.5);

        let mut state = FleetState::default();
        let (punch_logs, _) =
            state.msh_serial_service_envelope(&message, Local::now().into()).unwrap();
        assert_eq!(punch_logs.len(), 1);
        assert_eq!(punch_logs[0].punch.code, 47);
        assert_eq!(punch_logs[0].punch.card, 1715004);
        let rssi_snr = punch_logs[0].rssi_snr.clone().unwrap();
        assert_eq!(rssi_snr.rssi_dbm, -90);
        assert_eq!(rssi_snr.snr, 4.5);

        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        assert_eq!(
            node_infos[0].last_punch.unwrap().time(),
            NaiveTime::from_hms_opt(10, 0, 3).unwrap()
        );
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Meshtastic(MeshtasticState::LoRa(LoraSignalInfo {
                rssi_dbm: -90,
                snr: 4.5,
                hop_count: 0,
                distance: None
            }))
        );
    }

    #[tokio::test]
    async fn test_meshtastic_status() {
        let telemetry = Telemetry {
            time: 1735157442,
            variant: Some(Variant::DeviceMetrics(DeviceMetrics {
                battery_level: Some(47),
                voltage: Some(3.712),
                ..Default::default()
            })),
        };
        let message = meshtastic_envelope_bytes(
            0,
            PortNum::TelemetryApp,
            telemetry.encode_to_vec(),
            -98,
            4.0,
        );

        let mut state = FleetState::default();
        state
            .msh_status_service_envelope(&message, Local::now().into(), MacAddress::default())
            .unwrap();
        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        assert_eq!(node_infos[0].battery_percentage, Some(47));
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Meshtastic(MeshtasticState::LoRa(LoraSignalInfo {
                rssi_dbm: -98,
                snr: 4.0,
                hop_count: 0,
                distance: None
            }))
        );

        let mesh_packet = MeshPacket {
            payload_variant: Some(PayloadVariant::Decoded(Data {
                portnum: PortNum::TelemetryApp as i32,
                payload: telemetry.encode_to_vec(),
                ..Default::default()
            })),
            ..Default::default()
        };
        state
            .msh_status_mesh_packet(mesh_packet, Local::now().into(), MacAddress::default())
            .unwrap();
        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Meshtastic(MeshtasticState::OverWire)
        );
        assert_eq!(
            node_infos[0].signal_info.signal_strength(),
            SignalStrength::Excellent
        );
    }

    #[tokio::test]
    async fn test_meshtastic_serial_and_status() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control).raw;

        let message = decoded_service_envelope(0xdeadbeef, PortNum::SerialApp, punch.to_vec(), "")
            .encode_to_vec();

        let mut state = FleetState::default();
        state.msh_serial_service_envelope(&message, Local::now().into()).unwrap();

        let telemetry = Telemetry {
            time: 1735157442,
            variant: Some(Variant::DeviceMetrics(Default::default())),
        };
        let message = decoded_service_envelope(
            0xdeadbeef,
            PortNum::TelemetryApp,
            telemetry.encode_to_vec(),
            "",
        )
        .encode_to_vec();
        state
            .msh_status_service_envelope(&message, Local::now().into(), MacAddress::default())
            .unwrap();
        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn test_meshtastic_timeout() {
        let mut state = FleetState::default();
        let mac = MacAddress::Meshtastic(0x1234);
        let host_info = HostInfo::new("msh_node", mac);

        // This will insert the node and set the timeout key
        let status = state.msh_node_status(&host_info);
        status.update_rssi_snr(
            LoraSignalInfo::new(-90, 4.0, 0).unwrap(),
            Local::now().into(),
        );

        let node_info = status.serialize();
        std::assert_matches!(
            node_info.signal_info,
            SignalInfo::Meshtastic(MeshtasticState::LoRa(_))
        );

        assert_node_connected(&mut state, mac, "msh_node").await;
        assert_no_timer_event(&mut state).await;

        // Advance Tokio's virtual clock by the timeout duration (plus margin)
        tokio::time::advance(Duration::from_secs(601)).await;

        // next_timer_event emits only NodeTimedOut
        assert_timed_out(&mut state, mac, "msh_node").await;
        assert_eq!(
            state.node_infos()[0].signal_info,
            SignalInfo::Meshtastic(MeshtasticState::Disconnected)
        );
        assert_no_timer_event(&mut state).await;

        // Reconnecting after timeout should emit NodeConnected immediately
        let status = state.msh_node_status(&host_info);
        status.update_rssi_snr(
            LoraSignalInfo::new(-95, 3.0, 1).unwrap(),
            Local::now().into(),
        );
        assert_node_connected(&mut state, mac, "msh_node").await;
        std::assert_matches!(
            state.node_infos()[0].signal_info,
            SignalInfo::Meshtastic(MeshtasticState::LoRa(_))
        );
        assert_no_timer_event(&mut state).await;
    }

    #[tokio::test(start_paused = true)]
    async fn test_cellular_disconnect_unknown_node_does_not_arm_timeout() {
        let mac = MacAddress::Full(0x1234_5678_90ab);
        let mut state = FleetState::new(vec![("spe01".to_owned(), mac)]);

        let buf = disconnected_bytes("spe01");
        let now = Local::now().into();
        state.status_update(&buf, mac, now).unwrap();
        assert!(!state.timeouts.has_pending(&mac));

        assert_node_disconnected(&mut state, mac, "spe01").await;
        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Cellular(CellularState::Disconnected)
        );
        assert_eq!(node_infos[0].last_update, None);

        assert_no_timer_event(&mut state).await;
    }

    #[test]
    fn test_process_mesh_packet_encrypted_and_empty_ignored() {
        let mut state = FleetState::default();
        let now = Local::now().into();

        let empty_envelope = ServiceEnvelope {
            packet: None,
            ..Default::default()
        };
        assert!(
            state
                .process_mesh_packet(empty_envelope, MacAddress::default(), now)
                .unwrap()
                .is_none()
        );

        let encrypted_envelope = encrypted_service_envelope(0xdeadbeef, vec![1, 2, 3], "");
        assert!(
            state
                .process_mesh_packet(encrypted_envelope, MacAddress::default(), now)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_no_events_emitted_when_idle() {
        let mut state = FleetState::default();
        tokio::time::advance(Duration::from_secs(300)).await;
        assert_no_timer_event(&mut state).await;
    }
}
