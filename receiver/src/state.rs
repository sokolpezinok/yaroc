use chrono::DateTime;
use chrono::prelude::*;
use femtopb::Message as _;
use futures::StreamExt;
use log::{debug, error, info, trace, warn};
use meshtastic::Message as _;
use meshtastic::protobufs::{MeshPacket, ServiceEnvelope};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::time::DelayQueue;
use tokio_util::time::delay_queue::Key;

use crate::error::Error;
use crate::logs::{CellularLogMessage, SiPunchLog};
use crate::meshtastic::{
    MeshtasticLog, MshMetrics, POSITION_APP, PositionName, RssiSnr, SERIAL_APP, TELEMETRY_APP,
    punches_from_mesh_packet,
};
use crate::mqtt::Message as MqttMessage;
use crate::system_info::{HostInfo, MacAddress};
use yaroc_common::proto::{Punches, Status};
use yaroc_common::punch::SiPunch;
use yaroc_common::status::{CellSignalInfo, SignalStrength, voltage_to_percent};

/// Connection type and signal details of a fleet node.
#[derive(Clone, Debug, PartialEq)]
pub enum SignalInfo {
    /// The node is disconnected or has timed out.
    Disconnected,
    /// Connected without cellular signal metrics (e.g., Wi-Fi/Ethernet or before status telemetry).
    Connected,
    /// Connected via cellular network.
    Cell(CellSignalInfo),
    /// Connected via Meshtastic network.
    Meshtastic(RssiSnr),
    /// Connected via a USB cable or over MQTT. No LoRa transmission involved.
    MeshtasticOverWire,
}

impl SignalInfo {
    /// Returns the [`SignalStrength`] corresponding to this connection type.
    pub fn signal_strength(&self) -> SignalStrength {
        match self {
            SignalInfo::Cell(cell_signal_info) => cell_signal_info.signal_strength(),
            SignalInfo::Meshtastic(rssi_snr) => rssi_snr.signal_strength(),
            SignalInfo::MeshtasticOverWire => SignalStrength::Excellent,
            SignalInfo::Connected => SignalStrength::Weak,
            SignalInfo::Disconnected => SignalStrength::Disconnected,
        }
    }
}

/// A representation of a node's current status and diagnostic state.
#[derive(Clone, Debug)]
pub struct NodeInfo {
    /// The name of the node.
    pub name: String,
    /// The signal strength and connection type.
    pub signal_info: SignalInfo,
    /// Battery level in percent, if available.
    pub battery_percentage: Option<u8>,
    /// CPU temperature in degrees Celsius, if available.
    pub cpu_temperature: Option<f32>,
    /// List of punch codes (station IDs) collected by this node.
    pub codes: Vec<u16>,
    /// The timestamp of the last received status update.
    pub last_update: Option<DateTime<FixedOffset>>,
    /// The timestamp of the last recorded punch.
    pub last_punch: Option<DateTime<FixedOffset>>,
}

/// Connection and cellular signal state of a cellular node.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
enum CellularState {
    /// The node is disconnected or has timed out.
    #[default]
    Disconnected,
    /// Connected without cellular signal metrics.
    Connected,
    /// Connected with cellular signal metrics.
    Cell(CellSignalInfo),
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
    /// Internal tracking key for handling network timeouts.
    pub timeout_key: Option<Key>,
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

    /// Returns whether the node is currently considered connected.
    pub fn is_connected(&self) -> bool {
        !matches!(self.state, CellularState::Disconnected)
    }

    /// Simulates or updates a disconnection event by clearing signal state.
    pub fn disconnect(&mut self, now: DateTime<FixedOffset>) {
        self.state = CellularState::Disconnected;
        self.last_update = Some(now);
        self.timeout_key = None;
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
        let signal_info = match self.state {
            CellularState::Disconnected => SignalInfo::Disconnected,
            CellularState::Connected => SignalInfo::Connected,
            CellularState::Cell(signal_info) => SignalInfo::Cell(signal_info),
        };

        NodeInfo {
            name: self.host_info.name.clone(),
            signal_info,
            battery_percentage: self.battery_percentage,
            cpu_temperature: self.cpu_temperature,
            codes: self.codes.iter().copied().collect(),
            last_update: self.last_update,
            last_punch: self.last_punch,
        }
    }

    /// Returns the signal strength of the cellular connection.
    pub fn signal_strength(&self) -> SignalStrength {
        match self.state {
            CellularState::Disconnected => SignalStrength::Disconnected,
            CellularState::Connected => SignalStrength::Weak,
            CellularState::Cell(cell_signal_info) => cell_signal_info.signal_strength(),
        }
    }
}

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
    /// Internal tracking key for handling network timeouts.
    pub timeout_key: Option<Key>,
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
        self.timeout_key = None;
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

/// Events produced by the receiver's state machine for routing and reporting.
#[derive(Debug)]
pub enum Event {
    /// A log or status message from a cellular node.
    CellularLog(CellularLogMessage),
    /// A collection of processed SportIdent punch logs.
    SiPunches(Vec<SiPunchLog>),
    /// A collection of processed SportIdent punch logs received via Meshtastic.
    SiPunchesMeshtastic(Vec<SiPunchLog>, ServiceEnvelope),
    /// A single SportIdent punch event.
    SiPunch(SiPunch),
    /// A telemetry or status update from a Meshtastic node.
    MeshtasticLog(MeshtasticLog, Box<ServiceEnvelope>),
    /// A collective update of the statuses of all nodes.
    NodeInfos(Vec<NodeInfo>),
    /// A local serial or USB device change event.
    DeviceEvent {
        /// True if the device was connected; false if disconnected.
        added: bool,
        /// The serial or identifier string of the device.
        device: String,
    },
}

/// Tracks the statuses, connection states, and data collections of the whole node fleet.
///
/// It coordinates processing of messages from both cellular and Meshtastic nodes,
/// handles timeouts, and schedules periodic node information updates.
pub struct FleetState {
    /// A simple DNS-like map associating node MAC addresses with user-friendly names.
    dns: HashMap<MacAddress, String>,
    /// State of all cellular nodes.
    cellular_statuses: HashMap<MacAddress, CellularNodeStatus>,
    /// State of all Meshtastic nodes.
    meshtastic_statuses: HashMap<MacAddress, MeshtasticNodeStatus>,
    /// Tracks timeouts of nodes to detect disconnects.
    timeouts: DelayQueue<MacAddress>,
    /// The minimum interval between node info broadcasts.
    node_infos_interval: Duration,
    /// The duration since the last activity before a cellular node is considered offline.
    cellular_timeout: Duration,
    /// The duration since the last activity before a Meshtastic node is considered offline.
    meshtastic_timeout: Duration,
    /// Timestamp when the node information list was last generated/sent.
    last_node_info_push: Instant,
    /// Signal notifier triggered when node infos should be published immediately
    /// (e.g., when a new node joins or a cellular node disconnects).
    node_infos_notify: Notify,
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
            timeouts: DelayQueue::new(),
            node_infos_interval: Duration::from_secs(60),
            meshtastic_timeout: Duration::from_secs(600),
            cellular_timeout: Duration::from_secs(120),
            last_node_info_push: Instant::now(),
            node_infos_notify: Notify::new(),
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

    /// Sets the periodic status update interval.
    pub fn with_node_infos_interval(mut self, interval: Duration) -> Self {
        self.node_infos_interval = interval;
        self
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
    ///
    /// # Arguments
    ///
    /// * `mqtt_message` - The MQTT message wrapper.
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
    ///
    /// # Arguments
    ///
    /// * `service_envelope` - The service envelope wrapper around the mesh packet.
    /// * `recv_mac_address` - The local receiver node's MAC address.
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
    ///
    /// # Arguments
    ///
    /// * `payload` - Raw protobuf payload of the Status.
    /// * `mac_address` - MAC address of the source device.
    /// * `now` - Server receive time.
    fn status_update(
        &mut self,
        payload: &[u8],
        mac_address: MacAddress,
        now: DateTime<FixedOffset>,
    ) -> crate::Result<CellularLogMessage> {
        let status_proto = Status::decode(payload)?;
        let log_message =
            CellularLogMessage::from_proto(status_proto, self.resolve(mac_address), now)?;

        let mut notify = false;
        let mut disconnected_timeout_key = None;
        let status = self.cellular_node_status(mac_address);
        match &log_message {
            CellularLogMessage::MCH(mch_log) => {
                let mch = &mch_log.mini_call_home;
                status.mqtt_connect_update(mch.signal_info, now);
                if let Some(batt_mv) = mch.batt_mv {
                    status.update_voltage(batt_mv);
                }
                if let Some(temp) = mch.cpu_temperature.filter(|t| t.is_finite()) {
                    status.cpu_temperature = Some(temp);
                }
            }
            CellularLogMessage::Disconnected { .. } => {
                disconnected_timeout_key = status.timeout_key.take();
                status.disconnect(now);
                notify = true;
            }
            CellularLogMessage::DeviceEvent { .. } => {
                if !status.is_connected() {
                    status.state = CellularState::Connected;
                }
            }
        }
        if let Some(key) = disconnected_timeout_key {
            self.timeouts.remove(&key);
        }
        if notify {
            self.node_infos_notify.notify_one();
        }
        Ok(log_message)
    }

    /// Parses cellular Punches messages, updating local punch caches and status.
    ///
    /// # Arguments
    ///
    /// * `payload` - Raw protobuf payload of the punches.
    /// * `mac_address` - MAC address of the source device.
    /// * `now` - Current system time when processed.
    fn punches(
        &mut self,
        payload: &[u8],
        mac_address: MacAddress,
        now: DateTime<FixedOffset>,
    ) -> Result<Vec<SiPunchLog>, Error> {
        let punches = Punches::decode(payload)?;
        let host_info = self.resolve(mac_address);
        let mut result = Vec::with_capacity(punches.punches.len());
        for punch in punches.punches.into_iter().flatten() {
            let si_punch_log = SiPunchLog::from_bytes(punch, host_info.clone(), now);
            let Some((si_punch_log, rest)) = si_punch_log else {
                error!("Wrong punch format: {:?}", punch);
                continue;
            };
            result.push(si_punch_log);
            if !rest.is_empty() {
                warn!("Residual bytes after parsing punch: {rest:?}");
            }
        }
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
        let service_envelope = ServiceEnvelope::decode(payload)?;
        let meshtastic_log = if let Some(packet) = service_envelope.packet.clone() {
            MeshtasticLog::from_mesh_packet(packet, now, &self.dns, recv_position)?
        } else {
            None
        };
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
        let status = self.msh_node_status(&log_message.host_info);
        match log_message.metrics {
            MshMetrics::Battery { percent, .. } => {
                status.update_battery(percent as u8, now);
            }
            MshMetrics::Position(position) => status.position = Some(position),
            // TODO: handle temperature
            _ => {}
        }
        if let Some(rssi_snr) = log_message.rssi_snr.as_ref() {
            status.update_rssi_snr(rssi_snr.clone(), now);
        } else {
            status.clear_rssi_snr(now);
        }
    }

    /// Processes a serial module message from Meshtastic wrapped in a `ServiceEnvelope`.
    fn msh_serial_service_envelope(
        &mut self,
        payload: &[u8],
        now: DateTime<FixedOffset>,
    ) -> crate::Result<(Vec<SiPunchLog>, ServiceEnvelope)> {
        let service_envelope = ServiceEnvelope::decode(payload)?;
        let packet =
            service_envelope.packet.clone().ok_or(yaroc_common::error::Error::ValueError)?;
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
        let rssi_snr = RssiSnr::from_mesh_packet(&packet);
        let punches = punches_from_mesh_packet(packet, now, &self.dns)?;

        let host_info = self.resolve(mac_address);
        let status = self.msh_node_status(&host_info);
        for punch_log in &punches {
            status.punch(&punch_log.punch);
        }
        if let Some(rssi_snr) = rssi_snr {
            status.update_rssi_snr(rssi_snr, now);
        } else {
            status.clear_rssi_snr(now);
        }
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

    /// Expire a node given by its MAC address
    fn expire_node(&mut self, expired: MacAddress) {
        match expired {
            MacAddress::Full(mac_address) => {
                if let Some(status) = self.cellular_statuses.get_mut(&MacAddress::Full(mac_address))
                    && status.is_connected()
                {
                    status.disconnect(Local::now().into());
                    info!("Cellular node {} timed out", status.host_info.name);
                }
            }
            MacAddress::Meshtastic(mac_address) => {
                if let Some(status) =
                    self.meshtastic_statuses.get_mut(&MacAddress::Meshtastic(mac_address))
                    && status.is_connected()
                {
                    status.disconnect();
                    info!("Meshtastic node {} timed out", status.name);
                }
            }
        }
    }

    /// Async loop selection that publishes node info reports when the interval expires,
    /// a new node joins, a cellular node disconnects, or a Meshtastic node times out.
    pub async fn publish_node_infos(&mut self) -> Vec<NodeInfo> {
        let next_node_infos = self.last_node_info_push + self.node_infos_interval;
        tokio::select! {
            biased;
            Some(expired) = self.timeouts.next(), if !self.timeouts.is_empty() => {
                Self::expire_node(self, expired.into_inner())
            }
            _ = tokio::time::sleep_until(next_node_infos) => {}
            _ = self.node_infos_notify.notified() => {}
        }
        self.last_node_info_push = Instant::now();
        self.node_infos()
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
        let status = self.meshtastic_statuses.entry(mac_addr).or_insert_with(|| {
            info!("New Meshtastic node discovered: {}", host_info.name);
            self.node_infos_notify.notify_one();
            MeshtasticNodeStatus::new(host_info.name.clone())
        });
        if let Some(key) = &status.timeout_key {
            self.timeouts.reset(key, self.meshtastic_timeout);
        } else {
            let key = self.timeouts.insert(mac_addr, self.meshtastic_timeout);
            status.timeout_key = Some(key);
        }
        status
    }

    /// Retrieves or inserts a cellular status tracker for the given MAC address.
    fn cellular_node_status(&mut self, mac_addr: MacAddress) -> &mut CellularNodeStatus {
        let host_info = self.resolve(mac_addr);
        let status = self.cellular_statuses.entry(mac_addr).or_insert_with(|| {
            info!("New cellular node discovered: {}", host_info.name);
            self.node_infos_notify.notify_one();
            CellularNodeStatus::new(host_info)
        });
        if let Some(key) = &status.timeout_key {
            self.timeouts.reset(key, self.cellular_timeout);
        } else {
            let key = self.timeouts.insert(mac_addr, self.cellular_timeout);
            status.timeout_key = Some(key);
        }
        status
    }
}

#[cfg(test)]
mod test_punch {
    use super::*;

    use yaroc_common::proto::status::Msg;
    use yaroc_common::proto::{MiniCallHome, Timestamp};
    use yaroc_common::punch::SiPunch;

    use chrono::Local;
    use femtopb::{EnumValue, Repeated};

    #[tokio::test]
    async fn test_wrong_punch() {
        let punches_slice: &[&[u8]] = &[b"\x12\x43\xa7"];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();

        let mut state = FleetState::default();
        let now = Local::now().into();
        // TODO: should propagate errors
        let punches = state.punches(&buf, MacAddress::default(), now).unwrap();
        assert_eq!(punches.len(), 0);
        assert!(state.node_info(MacAddress::default()).is_none());
    }

    #[tokio::test]
    async fn test_punch() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, 2).raw;
        let punches_slice: &[&[u8]] = &[&punch];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();

        let mut state = FleetState::default();
        let now = Local::now().into();
        let punch_logs = state.punches(&buf, MacAddress::default(), now).unwrap();
        assert_eq!(punch_logs.len(), 1);
        assert_eq!(punch_logs[0].punch.code, 47);
        assert_eq!(punch_logs[0].punch.card, 1715004);
    }

    #[tokio::test]
    async fn test_punch_different_timezone() {
        // Punched at 11:24 Finnish time (UTC+3)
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
        let mut state = FleetState::default();

        // Swedish server time (UTC+2) at which we parse it
        let server_now = DateTime::parse_from_rfc3339("2026-06-19T10:24:03+02:00").unwrap();
        // Competition is configured with Finnish timezone (fin_tz), so we convert
        // server_now to the competition timezone before passing it as now.
        let now = server_now.with_timezone(&fin_tz);

        let punch_logs = state.punches(&buf, MacAddress::default(), now).unwrap();
        assert_eq!(punch_logs.len(), 1);
        let parsed_punch = &punch_logs[0].punch;
        // The parsed punch should be 11:24 Finnish time
        assert_eq!(parsed_punch.time, punch_time);
        assert_eq!(parsed_punch.time.offset(), &fin_tz);
        assert_eq!(parsed_punch.code, 47);
        assert_eq!(parsed_punch.card, 1715004);
    }

    #[tokio::test]
    async fn test_cellular_status() {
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
        let mut state = FleetState::new(vec![("spe01".to_owned(), MacAddress::default())]);
        let mut buffer = vec![0u8; status.encoded_len()];
        status.encode(&mut buffer.as_mut_slice()).unwrap();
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
        std::assert_matches!(node_infos[0].signal_info, SignalInfo::Cell(_));

        let single = state.node_info(MacAddress::default()).unwrap();
        assert_eq!(single.name, "spe01");
        assert_eq!(single.cpu_temperature, Some(47.0));
        assert!(state.node_info(MacAddress::Meshtastic(0x1234)).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn test_cellular_disconnect() {
        use yaroc_common::proto::Disconnected;
        let status = Status {
            msg: Some(Msg::Disconnected(Disconnected {
                client_name: "spe01",
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut state = FleetState::new(vec![("spe01".to_owned(), MacAddress::default())]);
        // Pretend we were connected first
        let status_node = state.cellular_node_status(MacAddress::default());
        status_node.state = CellularState::Cell(yaroc_common::status::CellSignalInfo {
            network_type: yaroc_common::status::CellNetworkType::Lte,
            rsrp_dbm: -90,
            snr_cb: 110,
            cellid: None,
        });
        // Consume the initial new-node notification
        state.publish_node_infos().await;

        let mut buffer = vec![0u8; status.encoded_len()];
        status.encode(&mut buffer.as_mut_slice()).unwrap();
        let tz = FixedOffset::east_opt(3600).unwrap();
        let now = Local::now().with_timezone(&tz);
        let log_message = state.status_update(&buffer, MacAddress::default(), now).unwrap();
        std::assert_matches!(log_message, CellularLogMessage::Disconnected { .. });

        // Disconnect should trigger publish_node_infos immediately without waiting 60s
        let node_infos = tokio::time::timeout(Duration::from_secs(1), state.publish_node_infos())
            .await
            .expect("publish_node_infos should trigger immediately on cellular disconnect");
        assert_eq!(node_infos.len(), 1);
        assert_eq!(node_infos[0].signal_info, SignalInfo::Disconnected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_cellular_timeout() {
        let mac = MacAddress::Full(0x1234_5678_90ab);
        let mut state = FleetState {
            dns: HashMap::from([(mac, "spe01".to_owned())]),
            node_infos_interval: Duration::from_secs(600),
            cellular_timeout: Duration::from_secs(120),
            ..Default::default()
        };

        let status = Status {
            msg: Some(Msg::MiniCallHome(MiniCallHome {
                network_type: EnumValue::Known(yaroc_common::proto::CellNetworkType::LteM),
                rsrp_dbm: -80,
                signal_snr_cb: 120,
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut buffer = vec![0u8; status.encoded_len()];
        status.encode(&mut buffer.as_mut_slice()).unwrap();

        let now = Local::now().into();
        state.status_update(&buffer, mac, now).unwrap();

        // Consume the initial new-node notification
        let node_infos = state.publish_node_infos().await;
        assert_eq!(node_infos.len(), 1);
        std::assert_matches!(node_infos[0].signal_info, SignalInfo::Cell(_));

        // Activity before the timeout expires should reset the timer
        tokio::time::advance(Duration::from_secs(80)).await;
        state.status_update(&buffer, mac, now).unwrap();
        tokio::time::advance(Duration::from_secs(80)).await;
        assert!(
            tokio::time::timeout(Duration::from_secs(1), state.publish_node_infos())
                .await
                .is_err(),
            "cellular node should not time out before cellular_timeout elapses since last update"
        );
        std::assert_matches!(state.node_infos()[0].signal_info, SignalInfo::Cell(_));

        // Advancing past the remaining timeout should mark the node disconnected
        tokio::time::advance(Duration::from_secs(40)).await;
        let node_infos = tokio::time::timeout(Duration::from_secs(1), state.publish_node_infos())
            .await
            .expect("publish_node_infos should trigger on cellular timeout");
        assert_eq!(node_infos.len(), 1);
        assert_eq!(node_infos[0].signal_info, SignalInfo::Disconnected);
        assert!(state.cellular_statuses[&mac].timeout_key.is_none());

        // Reconnecting after timeout should re-arm the timeout
        state.status_update(&buffer, mac, now).unwrap();
        std::assert_matches!(state.node_infos()[0].signal_info, SignalInfo::Cell(_));
        assert!(state.cellular_statuses[&mac].timeout_key.is_some());

        tokio::time::advance(Duration::from_secs(121)).await;
        let node_infos = tokio::time::timeout(Duration::from_secs(1), state.publish_node_infos())
            .await
            .expect("publish_node_infos should trigger again after reconnect timeout");
        assert_eq!(node_infos.len(), 1);
        assert_eq!(node_infos[0].signal_info, SignalInfo::Disconnected);
    }

    #[tokio::test(start_paused = true)]
    async fn test_cellular_status_without_signal_info() {
        let mac = MacAddress::default();
        let mut state = FleetState {
            dns: HashMap::from([(mac, "spe01".to_owned())]),
            node_infos_interval: Duration::from_secs(600),
            cellular_timeout: Duration::from_secs(120),
            ..Default::default()
        };
        let tz = FixedOffset::east_opt(3600).unwrap();
        let t1 = DateTime::parse_from_rfc3339("2026-06-19T10:00:00+01:00").unwrap();
        let t2 = DateTime::parse_from_rfc3339("2026-06-19T10:01:00+01:00").unwrap();

        // Non-cellular / unattached MiniCallHome marks node connected without signal info
        let status_no_sig = Status {
            msg: Some(Msg::MiniCallHome(MiniCallHome {
                cpu_temperature: 44.5,
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut buf = vec![0u8; status_no_sig.encoded_len()];
        status_no_sig.encode(&mut buf.as_mut_slice()).unwrap();
        state.status_update(&buf, mac, t1).unwrap();

        // Consume the initial new-node notification
        let node_infos = state.publish_node_infos().await;
        assert_eq!(node_infos[0].last_update, Some(t1));
        assert_eq!(node_infos[0].signal_info, SignalInfo::Connected);
        assert_eq!(
            node_infos[0].signal_info.signal_strength(),
            SignalStrength::Weak
        );

        // If previously on cellular, a subsequent signal-less MiniCallHome clears stale cell info
        // while keeping the node connected
        state.cellular_node_status(mac).state =
            CellularState::Cell(yaroc_common::status::CellSignalInfo {
                network_type: yaroc_common::status::CellNetworkType::LteM,
                rsrp_dbm: -85,
                snr_cb: 100,
                cellid: None,
            });
        let now = t2.with_timezone(&tz);
        state.status_update(&buf, mac, now).unwrap();

        let node_infos = state.node_infos();
        assert_eq!(node_infos[0].last_update, Some(now));
        assert_eq!(node_infos[0].signal_info, SignalInfo::Connected);

        // A signal-less connected node still times out to Disconnected
        tokio::time::advance(Duration::from_secs(121)).await;
        let node_infos = tokio::time::timeout(Duration::from_secs(1), state.publish_node_infos())
            .await
            .expect("publish_node_infos should trigger on timeout for signal-less node");
        assert_eq!(node_infos[0].signal_info, SignalInfo::Disconnected);

        // Receiving a punch reconnects the node as Connected even without a MiniCallHome
        let punch = SiPunch::new_send_last_record(1715004, 47, t2, 2).raw;
        let punches_slice: &[&[u8]] = &[&punch];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut punch_buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut punch_buf.as_mut_slice()).unwrap();
        state.punches(&punch_buf, mac, now).unwrap();

        let node_infos = state.node_infos();
        assert_eq!(node_infos[0].signal_info, SignalInfo::Connected);
    }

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

    #[tokio::test]
    async fn test_process_mqtt_message_timezone() {
        let finland_tz = FixedOffset::east_opt(3 * 3600).unwrap();
        let mut state = FleetState::default().with_timezone(finland_tz);

        // 1. Test CellularStatus message conversion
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
        let punch = SiPunch::new_send_last_record(1715004, 47, time, 2).raw;
        let punches_slice: &[&[u8]] = &[&punch];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();

        let msg = MqttMessage::Punches(MacAddress::default(), server_now, buf);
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
        let status = Status {
            msg: Some(Msg::MiniCallHome(MiniCallHome {
                cpu_temperature: 47.0,
                time: Some(Timestamp {
                    millis_epoch: 1_706_523_131_000,
                    ..Default::default()
                }),
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut buffer = vec![0u8; status.encoded_len()];
        status.encode(&mut buffer.as_mut_slice()).unwrap();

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
}

#[cfg(test)]
mod test_meshtastic {
    use super::*;

    use std::assert_matches;

    use meshtastic::Message;
    use meshtastic::protobufs::mesh_packet::PayloadVariant;
    use meshtastic::protobufs::telemetry::Variant;
    use meshtastic::protobufs::{Data, DeviceMetrics, PortNum, Telemetry};

    use crate::meshtastic::RssiSnr;
    use crate::test_utils::decoded_service_envelope;
    use yaroc_common::status::{CellNetworkType, CellSignalInfo};

    #[tokio::test]
    async fn test_meshtastic_serial() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, 2).raw;

        let mut envelope =
            decoded_service_envelope(0xdeadbeef, PortNum::SerialApp, punch.to_vec(), "");
        envelope.packet.as_mut().unwrap().rx_rssi = -90;
        envelope.packet.as_mut().unwrap().rx_snr = 4.5;
        let message = envelope.encode_to_vec();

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
            SignalInfo::Meshtastic(RssiSnr {
                rssi_dbm: -90,
                snr: 4.5,
                hop_count: 0,
                distance: None
            })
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
        let mut envelope1 =
            decoded_service_envelope(0, PortNum::TelemetryApp, telemetry.encode_to_vec(), "");
        let packet = envelope1.packet.as_mut().unwrap();
        packet.rx_rssi = -98;
        packet.rx_snr = 4.0;
        let message = envelope1.encode_to_vec();

        let mut state = FleetState::default();
        state
            .msh_status_service_envelope(&message, Local::now().into(), MacAddress::default())
            .unwrap();
        let node_infos = state.node_infos();
        assert_eq!(node_infos.len(), 1);
        assert_eq!(node_infos[0].battery_percentage, Some(47));
        assert_eq!(
            node_infos[0].signal_info,
            SignalInfo::Meshtastic(RssiSnr {
                rssi_dbm: -98,
                snr: 4.0,
                hop_count: 0,
                distance: None
            })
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
        assert_eq!(node_infos[0].signal_info, SignalInfo::MeshtasticOverWire);
        assert_eq!(
            node_infos[0].signal_info.signal_strength(),
            SignalStrength::Excellent
        );
    }

    #[tokio::test]
    async fn test_meshtastic_serial_and_status() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, 2).raw;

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

        status.disconnect(now);
        assert_eq!(status.signal_strength(), SignalStrength::Disconnected);
    }

    #[tokio::test]
    async fn test_meshtastic_disconnect() {
        let mut state = FleetState::default();
        let host_info = HostInfo::new("msh_node", MacAddress::default());
        let status = state.msh_node_status(&host_info);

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

    #[tokio::test(start_paused = true)]
    async fn test_meshtastic_timeout() {
        let mut state = FleetState {
            meshtastic_timeout: Duration::from_secs(600),
            ..Default::default()
        };
        let host_info = HostInfo::new("msh_node", MacAddress::Meshtastic(0x1234));

        // This will insert the node and set the timeout key
        let status = state.msh_node_status(&host_info);
        status.update_rssi_snr(RssiSnr::new(-90, 4.0, 0).unwrap(), Local::now().into());

        let node_info = status.serialize();
        assert!(matches!(node_info.signal_info, SignalInfo::Meshtastic(_)));

        // Consume the new_node notification
        state.publish_node_infos().await;

        // Advance Tokio's virtual clock by the timeout duration (plus margin)
        tokio::time::advance(Duration::from_secs(601)).await;

        // publish_node_infos will process the timeout
        let node_infos = state.publish_node_infos().await;

        assert_eq!(node_infos.len(), 1);
        assert_eq!(node_infos[0].signal_info, SignalInfo::Disconnected);
    }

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
}
