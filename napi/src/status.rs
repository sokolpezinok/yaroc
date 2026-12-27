use napi_derive::napi;
use serde::{Deserialize, Serialize};
use yaroc_common::status::{
    CellNetworkType as CellNetworkTypeRs, CellSignalInfo as CellSignalInfoRs,
    SignalStrength as SignalStrengthRs,
};
use yaroc_receiver::meshtastic::LoraSignalInfo as LoraSignalInfoRs;
use yaroc_receiver::state::{
    CellularState as CellularStateRs, MeshtasticState as MeshtasticStateRs, NodeInfo as NodeInfoRs,
    SignalInfo as SignalInfoRs,
};
use yaroc_receiver::system_info::HostInfo as HostInfoRs;

/// Qualitative signal quality level (`0` disconnected to `4` excellent).
#[napi]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalStrength {
    Disconnected = 0,
    Weak = 1,
    Fair = 2,
    Good = 3,
    Excellent = 4,
}

impl From<SignalStrengthRs> for SignalStrength {
    fn from(value: SignalStrengthRs) -> Self {
        match value {
            SignalStrengthRs::Disconnected => Self::Disconnected,
            SignalStrengthRs::Weak => Self::Weak,
            SignalStrengthRs::Fair => Self::Fair,
            SignalStrengthRs::Good => Self::Good,
            SignalStrengthRs::Excellent => Self::Excellent,
        }
    }
}

impl Serialize for SignalStrength {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_u8(*self as u8)
    }
}

/// Cellular radio access technology reported by a node:
/// - `NbIotEcl0`: NB-IoT, Enhanced Coverage Level 0 (normal coverage)
/// - `NbIotEcl1`: NB-IoT, Enhanced Coverage Level 1 (extended coverage)
/// - `NbIotEcl2`: NB-IoT, Enhanced Coverage Level 2 (extreme coverage)
/// - `LteM`: LTE-M (Cat-M1)
/// - `Umts`: 3G UMTS
/// - `Lte`: 4G LTE
/// - `Nr5g`: 5G NR
#[napi(string_enum)]
#[derive(Clone, Copy, Serialize, Debug, PartialEq, Eq)]
pub enum NetworkType {
    NbIotEcl0,
    NbIotEcl1,
    NbIotEcl2,
    LteM,
    Umts,
    Lte,
    Nr5g,
}

impl NetworkType {
    pub(crate) fn from_cell(value: CellNetworkTypeRs) -> Option<Self> {
        match value {
            CellNetworkTypeRs::Unknown => None,
            CellNetworkTypeRs::NbIotEcl0 => Some(Self::NbIotEcl0),
            CellNetworkTypeRs::NbIotEcl1 => Some(Self::NbIotEcl1),
            CellNetworkTypeRs::NbIotEcl2 => Some(Self::NbIotEcl2),
            CellNetworkTypeRs::LteM => Some(Self::LteM),
            CellNetworkTypeRs::Umts => Some(Self::Umts),
            CellNetworkTypeRs::Lte => Some(Self::Lte),
            CellNetworkTypeRs::Nr5g => Some(Self::Nr5g),
        }
    }
}

#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub name: String,
    pub mac_address: String,
}

impl From<HostInfoRs> for HostInfo {
    fn from(host_info: HostInfoRs) -> Self {
        Self {
            name: host_info.name,
            mac_address: host_info.mac_address.to_string(),
        }
    }
}

/// Cellular connection state and optional radio metrics.
#[napi(discriminant = "kind")]
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all_fields = "camelCase")]
pub enum CellularSignalInfo {
    Disconnected,
    ConnectedWithoutInfo,
    Cell {
        signal_strength: SignalStrength,
        #[serde(skip_serializing_if = "Option::is_none")]
        network_type: Option<NetworkType>,
        rsrp_dbm: i32,
        snr: f64,
    },
}

impl From<&CellSignalInfoRs> for CellularSignalInfo {
    fn from(info: &CellSignalInfoRs) -> Self {
        Self::Cell {
            signal_strength: info.signal_strength().into(),
            network_type: NetworkType::from_cell(info.network_type),
            rsrp_dbm: i32::from(info.rsrp_dbm),
            snr: f64::from(info.snr_cb) / 10.0,
        }
    }
}

impl From<&CellularStateRs> for CellularSignalInfo {
    fn from(state: &CellularStateRs) -> Self {
        match state {
            CellularStateRs::Disconnected => Self::Disconnected,
            CellularStateRs::Connected => Self::ConnectedWithoutInfo,
            CellularStateRs::Cell(cell) => Self::from(cell),
        }
    }
}

#[napi(object)]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CellularLogPayload {
    pub mac_address: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_info: Option<CellularSignalInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_percentage: Option<u32>,
}

/// LoRa radio metrics reported for a Meshtastic packet.
#[napi(object)]
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoraSignalInfo {
    pub signal_strength: SignalStrength,
    pub rssi_dbm: i32,
    pub snr: f64,
    pub hop_count: u32,
}

impl From<&LoraSignalInfoRs> for LoraSignalInfo {
    fn from(rssi_snr: &LoraSignalInfoRs) -> Self {
        Self {
            signal_strength: rssi_snr.signal_strength().into(),
            rssi_dbm: i32::from(rssi_snr.rssi_dbm),
            snr: f64::from(rssi_snr.snr),
            hop_count: u32::from(rssi_snr.hop_count),
        }
    }
}

/// Meshtastic connection state; `OverWire` indicates a packet received directly (not via LoRa).
#[napi(discriminant = "kind")]
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all_fields = "camelCase")]
pub enum MeshtasticSignalInfo {
    Disconnected,
    OverWire,
    Lora {
        signal_strength: SignalStrength,
        rssi_dbm: i32,
        snr: f64,
        hop_count: u32,
    },
}

impl From<&LoraSignalInfoRs> for MeshtasticSignalInfo {
    fn from(rssi_snr: &LoraSignalInfoRs) -> Self {
        Self::Lora {
            signal_strength: rssi_snr.signal_strength().into(),
            rssi_dbm: i32::from(rssi_snr.rssi_dbm),
            snr: f64::from(rssi_snr.snr),
            hop_count: u32::from(rssi_snr.hop_count),
        }
    }
}

impl From<&MeshtasticStateRs> for MeshtasticSignalInfo {
    fn from(state: &MeshtasticStateRs) -> Self {
        match state {
            MeshtasticStateRs::Disconnected => Self::Disconnected,
            MeshtasticStateRs::OverWire => Self::OverWire,
            MeshtasticStateRs::LoRa(rssi_snr) => Self::from(rssi_snr),
        }
    }
}

#[napi(object)]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MeshtasticLogPayload {
    pub mac_address: String,
    pub text: String,
    pub signal_info: MeshtasticSignalInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_id: Option<String>,
}

#[napi(discriminant = "kind")]
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind")]
pub enum SignalInfo {
    Cellular { info: CellularSignalInfo },
    Meshtastic { info: MeshtasticSignalInfo },
}

impl From<&SignalInfoRs> for SignalInfo {
    fn from(signal_info: &SignalInfoRs) -> Self {
        match signal_info {
            SignalInfoRs::Cellular(state) => Self::Cellular {
                info: CellularSignalInfo::from(state),
            },
            SignalInfoRs::Meshtastic(state) => Self::Meshtastic {
                info: MeshtasticSignalInfo::from(state),
            },
        }
    }
}

/// Cached status snapshot for a single node.
#[napi(object)]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NodeInfo {
    pub name: String,
    pub signal_info: SignalInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_percentage: Option<u32>,
    /// CPU temperature in °C, rounded to one decimal place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_temperature: Option<f64>,
    pub codes: Vec<u16>,
    /// Last status/heartbeat timestamp formatted as RFC 3339.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_update: Option<String>,
    /// Last punch timestamp formatted as RFC 3339.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_punch: Option<String>,
}

impl From<NodeInfoRs> for NodeInfo {
    fn from(node: NodeInfoRs) -> Self {
        let signal_info = SignalInfo::from(&node.signal_info);
        let cpu_temperature = node
            .cpu_temperature
            .filter(|t| t.is_finite())
            .map(|t| (f64::from(t) * 10.0).round() / 10.0 + 0.0);
        Self {
            name: node.name,
            signal_info,
            battery_percentage: node.battery_percentage.map(u32::from),
            cpu_temperature,
            codes: node.codes,
            last_update: node.last_update.map(|t| t.to_rfc3339()),
            last_punch: node.last_punch.map(|t| t.to_rfc3339()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_network_type_conversions_and_serialization() {
        assert_eq!(NetworkType::from_cell(CellNetworkTypeRs::Unknown), None);
        for (rs_type, expected_str) in [
            (CellNetworkTypeRs::NbIotEcl0, "NbIotEcl0"),
            (CellNetworkTypeRs::NbIotEcl1, "NbIotEcl1"),
            (CellNetworkTypeRs::NbIotEcl2, "NbIotEcl2"),
            (CellNetworkTypeRs::LteM, "LteM"),
            (CellNetworkTypeRs::Umts, "Umts"),
            (CellNetworkTypeRs::Lte, "Lte"),
            (CellNetworkTypeRs::Nr5g, "Nr5g"),
        ] {
            let net = NetworkType::from_cell(rs_type).unwrap();
            assert_eq!(
                serde_json::to_value(net).unwrap(),
                serde_json::json!(expected_str)
            );
        }
    }

    #[test]
    fn test_node_info_from_filters_non_finite_temp_and_rounds() {
        let base = || NodeInfoRs {
            name: "spe01".to_string(),
            signal_info: SignalInfoRs::Cellular(CellularStateRs::Cell(CellSignalInfoRs {
                network_type: CellNetworkTypeRs::Lte,
                rsrp_dbm: -85,
                snr_cb: 150,
                cellid: None,
            })),
            battery_percentage: Some(88),
            cpu_temperature: None,
            codes: vec![31],
            last_update: None,
            last_punch: None,
        };

        let nan_json = serde_json::to_value(NodeInfo::from(NodeInfoRs {
            cpu_temperature: Some(f32::NAN),
            ..base()
        }))
        .unwrap();
        assert!(!nan_json.as_object().unwrap().contains_key("cpuTemperature"));

        let inf_node = NodeInfo::from(NodeInfoRs {
            cpu_temperature: Some(f32::INFINITY),
            ..base()
        });
        assert_eq!(inf_node.cpu_temperature, None);

        let rounded = NodeInfo::from(NodeInfoRs {
            cpu_temperature: Some(47.26),
            ..base()
        });
        assert_eq!(rounded.cpu_temperature, Some(47.3));

        let neg_zero = NodeInfo::from(NodeInfoRs {
            cpu_temperature: Some(-0.04),
            ..base()
        });
        assert_eq!(neg_zero.cpu_temperature, Some(0.0));
        assert!(neg_zero.cpu_temperature.unwrap().is_sign_positive());
    }

    #[test]
    fn test_cell_signal_info_omits_unknown_network_type() {
        let info = CellularSignalInfo::from(&CellSignalInfoRs {
            network_type: CellNetworkTypeRs::Unknown,
            rsrp_dbm: -95,
            snr_cb: 45,
            cellid: None,
        });
        assert_eq!(
            info,
            CellularSignalInfo::Cell {
                signal_strength: SignalStrength::Weak,
                network_type: None,
                rsrp_dbm: -95,
                snr: 4.5,
            }
        );

        let json = serde_json::to_value(&info).unwrap();
        let obj = json.as_object().unwrap();
        assert_eq!(obj["kind"], serde_json::json!("Cell"));
        assert!(!obj.contains_key("networkType"));
        assert_eq!(obj["signalStrength"], serde_json::json!(1));
        assert_eq!(obj["rsrpDbm"], serde_json::json!(-95));
        assert_eq!(obj["snr"], serde_json::json!(4.5));
    }

    #[test]
    fn test_signal_info_conversions_and_serialization() {
        let cell_disc = SignalInfo::from(&SignalInfoRs::Cellular(CellularStateRs::Disconnected));
        assert_eq!(
            serde_json::to_value(&cell_disc).unwrap(),
            serde_json::json!({
                "kind": "Cellular",
                "info": { "kind": "Disconnected" }
            })
        );

        let cell_conn = SignalInfo::from(&SignalInfoRs::Cellular(CellularStateRs::Connected));
        assert_eq!(
            serde_json::to_value(&cell_conn).unwrap(),
            serde_json::json!({
                "kind": "Cellular",
                "info": { "kind": "ConnectedWithoutInfo" }
            })
        );

        let msh_disc = SignalInfo::from(&SignalInfoRs::Meshtastic(MeshtasticStateRs::Disconnected));
        assert_eq!(
            serde_json::to_value(&msh_disc).unwrap(),
            serde_json::json!({
                "kind": "Meshtastic",
                "info": { "kind": "Disconnected" }
            })
        );

        let msh_wired = SignalInfo::from(&SignalInfoRs::Meshtastic(MeshtasticStateRs::OverWire));
        assert_eq!(
            serde_json::to_value(&msh_wired).unwrap(),
            serde_json::json!({
                "kind": "Meshtastic",
                "info": { "kind": "OverWire" }
            })
        );

        let cell = SignalInfo::from(&SignalInfoRs::Cellular(CellularStateRs::Cell(
            CellSignalInfoRs {
                network_type: CellNetworkTypeRs::Lte,
                rsrp_dbm: -85,
                snr_cb: 150,
                cellid: None,
            },
        )));
        assert_eq!(
            serde_json::to_value(&cell).unwrap(),
            serde_json::json!({
                "kind": "Cellular",
                "info": {
                    "kind": "Cell",
                    "signalStrength": 4,
                    "networkType": "Lte",
                    "rsrpDbm": -85,
                    "snr": 15.0
                }
            })
        );

        let mesh = SignalInfo::from(&SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(
            LoraSignalInfoRs::new(-110, -2.5, 1).unwrap(),
        )));
        assert_eq!(
            serde_json::to_value(&mesh).unwrap(),
            serde_json::json!({
                "kind": "Meshtastic",
                "info": {
                    "kind": "Lora",
                    "signalStrength": 3,
                    "rssiDbm": -110,
                    "snr": -2.5,
                    "hopCount": 1
                }
            })
        );
    }
}
