use chrono::{DateTime, FixedOffset};
use meshtastic::protobufs::ServiceEnvelope;

use super::cellular::CellularState;
use super::meshtastic::MeshtasticState;
use crate::logs::{CellularLogMessage, SiPunchLog};
use crate::meshtastic::MeshtasticLog;
use crate::system_info::MacAddress;
use yaroc_common::punch::SiPunch;
use yaroc_common::status::SignalStrength;

/// Connection type and signal details of a fleet node.
#[derive(Clone, Debug, PartialEq)]
pub enum SignalInfo {
    /// A cellular node's connection and signal state.
    Cellular(CellularState),
    /// A Meshtastic node's connection and signal state.
    Meshtastic(MeshtasticState),
}

impl SignalInfo {
    /// Returns the [`SignalStrength`] corresponding to this connection type.
    pub fn signal_strength(&self) -> SignalStrength {
        match self {
            SignalInfo::Cellular(state) => state.signal_strength(),
            SignalInfo::Meshtastic(state) => state.signal_strength(),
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
    /// A node connected or reconnected after being disconnected or timed out.
    NodeConnected {
        /// The MAC address of the connected node.
        mac_address: MacAddress,
        /// The resolved name of the connected node.
        name: String,
    },
    /// A node explicitly disconnected.
    NodeDisconnected {
        /// The MAC address of the disconnected node.
        mac_address: MacAddress,
        /// The resolved name of the disconnected node.
        name: String,
    },
    /// A node exceeded its inactivity timeout and was marked disconnected.
    NodeTimedOut {
        /// The MAC address of the timed-out node.
        mac_address: MacAddress,
        /// The resolved name of the timed-out node.
        name: String,
    },
    /// A local serial or USB device change event.
    DeviceEvent {
        /// True if the device was connected; false if disconnected.
        added: bool,
        /// The serial or identifier string of the device.
        device: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meshtastic::LoraSignalInfo;
    use yaroc_common::status::{CellNetworkType, CellSignalInfo};

    #[test]
    fn test_signal_info_strength() {
        assert_eq!(
            SignalInfo::Cellular(CellularState::Disconnected).signal_strength(),
            SignalStrength::Disconnected
        );
        assert_eq!(
            SignalInfo::Meshtastic(MeshtasticState::Disconnected).signal_strength(),
            SignalStrength::Disconnected
        );
        assert_eq!(
            SignalInfo::Cellular(CellularState::Connected).signal_strength(),
            SignalStrength::Weak
        );
        assert_eq!(
            SignalInfo::Meshtastic(MeshtasticState::OverWire).signal_strength(),
            SignalStrength::Excellent
        );

        let cell = CellSignalInfo {
            network_type: CellNetworkType::Lte,
            rsrp_dbm: -90,
            snr_cb: 140,
            cellid: None,
        };
        assert_eq!(
            SignalInfo::Cellular(CellularState::Cell(cell)).signal_strength(),
            SignalStrength::Excellent
        );

        let rssi_snr = LoraSignalInfo::new(-90, 4.0, 0).unwrap();
        assert_eq!(
            SignalInfo::Meshtastic(MeshtasticState::LoRa(rssi_snr.clone())).signal_strength(),
            rssi_snr.signal_strength()
        );
    }
}
