use chrono::{DateTime, FixedOffset};
use meshtastic::protobufs::ServiceEnvelope;

use crate::logs::{CellularLogMessage, SiPunchLog};
use crate::meshtastic::{LoraSignalInfo, MeshtasticLog};
use yaroc_common::punch::SiPunch;
use yaroc_common::status::{CellSignalInfo, SignalStrength};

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
    Meshtastic(LoraSignalInfo),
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

#[cfg(test)]
mod tests {
    use super::*;
    use yaroc_common::status::CellNetworkType;

    #[test]
    fn test_signal_info_strength() {
        assert_eq!(
            SignalInfo::Disconnected.signal_strength(),
            SignalStrength::Disconnected
        );
        assert_eq!(
            SignalInfo::Connected.signal_strength(),
            SignalStrength::Weak
        );
        assert_eq!(
            SignalInfo::MeshtasticOverWire.signal_strength(),
            SignalStrength::Excellent
        );

        let cell = CellSignalInfo {
            network_type: CellNetworkType::Lte,
            rsrp_dbm: -90,
            snr_cb: 140,
            cellid: None,
        };
        assert_eq!(
            SignalInfo::Cell(cell).signal_strength(),
            SignalStrength::Excellent
        );

        let rssi_snr = LoraSignalInfo::new(-90, 4.0, 0).unwrap();
        assert_eq!(
            SignalInfo::Meshtastic(rssi_snr.clone()).signal_strength(),
            rssi_snr.signal_strength()
        );
    }
}
