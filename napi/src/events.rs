use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use yaroc_receiver::logs::CellularLogMessage;
use yaroc_receiver::state::{Event as EventRs, NodeInfo as NodeInfoRs};
use yaroc_receiver::system_info::MacAddress;

use crate::punch::SiPunchLog;
use crate::status::{
    CellularLogPayload, CellularSignalInfo, MeshtasticLogPayload, MeshtasticSignalInfo, NodeInfo,
};

#[derive(Serialize, Clone)]
#[serde(tag = "type", content = "payload")]
pub enum YarocEvent {
    CellularLog(CellularLogPayload),
    SiPunches(Vec<SiPunchLog>),
    MeshtasticLog(MeshtasticLogPayload),
    NodeInfos(Vec<NodeInfo>),
}

fn convert_event(event: EventRs) -> Option<YarocEvent> {
    match event {
        EventRs::CellularLog(cell_log) => match cell_log {
            CellularLogMessage::MCH(ref mch) => {
                let signal_info =
                    mch.mini_call_home.signal_info.as_ref().map(CellularSignalInfo::from);
                let battery = mch.mini_call_home.batt_percents().map(u32::from);
                Some(YarocEvent::CellularLog(CellularLogPayload {
                    mac_address: cell_log.mac_address().to_string(),
                    text: format!("{cell_log}"),
                    signal_info,
                    battery_percentage: battery,
                }))
            }
            CellularLogMessage::Disconnected { .. } => {
                Some(YarocEvent::CellularLog(CellularLogPayload {
                    mac_address: cell_log.mac_address().to_string(),
                    text: format!("{cell_log}"),
                    signal_info: Some(CellularSignalInfo::Disconnected),
                    battery_percentage: None,
                }))
            }
            CellularLogMessage::DeviceEvent { .. } => None,
        },
        EventRs::SiPunches(si_punches) | EventRs::SiPunchesMeshtastic(si_punches, _) => Some(
            YarocEvent::SiPunches(si_punches.into_iter().map(SiPunchLog::from).collect()),
        ),
        EventRs::MeshtasticLog(msh_log, service_envelope) => {
            let signal_info = msh_log
                .rssi_snr
                .as_ref()
                .map_or(MeshtasticSignalInfo::OverWire, MeshtasticSignalInfo::from);
            Some(YarocEvent::MeshtasticLog(MeshtasticLogPayload {
                mac_address: msh_log.host_info.mac_address.to_string(),
                text: format!("{msh_log}"),
                signal_info,
                channel: Some(service_envelope.channel_id),
                gateway_id: Some(service_envelope.gateway_id),
            }))
        }
        EventRs::NodeInfos(node_infos) => Some(YarocEvent::NodeInfos(
            node_infos.into_iter().map(NodeInfo::from).collect(),
        )),
        EventRs::NodeTimedOut { mac_address, name } => {
            if mac_address.is_meshtastic() {
                Some(YarocEvent::MeshtasticLog(MeshtasticLogPayload {
                    mac_address: mac_address.to_string(),
                    text: format!("{name} timed out"),
                    signal_info: MeshtasticSignalInfo::Disconnected,
                    channel: None,
                    gateway_id: None,
                }))
            } else {
                Some(YarocEvent::CellularLog(CellularLogPayload {
                    mac_address: mac_address.to_string(),
                    text: format!("{name} timed out"),
                    signal_info: Some(CellularSignalInfo::Disconnected),
                    battery_percentage: None,
                }))
            }
        }
        EventRs::SiPunch(_) | EventRs::DeviceEvent { .. } => None,
    }
}

fn event_mac_address(event: &EventRs) -> Option<MacAddress> {
    match event {
        EventRs::CellularLog(cell_log) => Some(cell_log.mac_address()),
        EventRs::MeshtasticLog(msh_log, _) => Some(msh_log.host_info.mac_address),
        EventRs::SiPunches(punches) => punches.first().map(|p| p.host_info.mac_address),
        EventRs::SiPunchesMeshtastic(punches, envelope) => punches
            .first()
            .map(|p| p.host_info.mac_address)
            .or_else(|| envelope.packet.as_ref().map(|p| MacAddress::Meshtastic(p.from))),
        EventRs::NodeTimedOut { mac_address, .. } => Some(*mac_address),
        EventRs::NodeInfos(_) | EventRs::SiPunch(_) | EventRs::DeviceEvent { .. } => None,
    }
}

#[derive(Default)]
pub(crate) struct NodeCache {
    nodes: Mutex<HashMap<MacAddress, NodeInfo>>,
}

impl NodeCache {
    pub(crate) fn get(&self, mac_address: &str) -> Option<NodeInfo> {
        let mac = MacAddress::try_from(mac_address).ok()?;
        self.nodes.lock().ok()?.get(&mac).cloned()
    }

    pub(crate) fn get_all(&self) -> Vec<NodeInfo> {
        let mut nodes: Vec<NodeInfo> = self
            .nodes
            .lock()
            .map(|guard| guard.values().cloned().collect())
            .unwrap_or_default();
        nodes.sort_by(|a, b| a.name.cmp(&b.name));
        nodes
    }

    pub(crate) fn process_event(
        &self,
        lookup_node: impl Fn(MacAddress) -> Option<NodeInfoRs>,
        event: EventRs,
    ) -> Option<YarocEvent> {
        let updated_mac = event_mac_address(&event);
        let is_node_infos = matches!(event, EventRs::NodeInfos(_));
        let js_event = convert_event(event);

        if let Ok(mut guard) = self.nodes.lock() {
            if is_node_infos {
                for (&mac, entry) in guard.iter_mut() {
                    if let Some(node) = lookup_node(mac) {
                        *entry = NodeInfo::from(node);
                    }
                }
            } else if let Some(mac) = updated_mac
                && let Some(node) = lookup_node(mac)
            {
                guard.insert(mac, NodeInfo::from(node));
            }
        }

        js_event
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{NetworkType, SignalInfo, SignalStrength};
    use chrono::{DateTime, FixedOffset, Local};
    use femtopb::{EnumValue, Message as _, Repeated};
    use meshtastic::protobufs::{MeshPacket, ServiceEnvelope};
    use yaroc_common::proto::{
        CellNetworkType as ProtoCellNetworkType, Disconnected, MiniCallHome as MiniCallHomeProto,
        Punches, Status, status::Msg,
    };
    use yaroc_common::punch::SiPunch as SiPunchRs;
    use yaroc_common::status::{
        CellNetworkType as CellNetworkTypeRs, CellSignalInfo as CellSignalInfoRs, MiniCallHome,
    };
    use yaroc_receiver::logs::MiniCallHomeLog;
    use yaroc_receiver::meshtastic::{
        LoraSignalInfo as LoraSignalInfoRs, MeshtasticLog, MshMetrics,
    };
    use yaroc_receiver::mqtt::Message as MqttMessage;
    use yaroc_receiver::state::{
        CellularState as CellularStateRs, FleetState, MeshtasticState as MeshtasticStateRs,
        SignalInfo as SignalInfoRs,
    };
    use yaroc_receiver::system_info::HostInfo as HostInfoRs;

    fn test_ts() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap()
    }

    fn lte_signal(rsrp_dbm: i16, snr_cb: i16) -> CellSignalInfoRs {
        CellSignalInfoRs {
            network_type: CellNetworkTypeRs::Lte,
            rsrp_dbm,
            snr_cb,
            cellid: None,
        }
    }

    fn mch_event(name: &str, mac: MacAddress, mini_call_home: MiniCallHome) -> EventRs {
        EventRs::CellularLog(CellularLogMessage::MCH(MiniCallHomeLog {
            mini_call_home,
            host_info: HostInfoRs::new(name, mac),
            latency: chrono::Duration::zero(),
        }))
    }

    fn msh_log(name: &str, mac: MacAddress, rssi_snr: Option<LoraSignalInfoRs>) -> MeshtasticLog {
        MeshtasticLog {
            metrics: MshMetrics::Battery {
                voltage: 4.05,
                percent: 87,
            },
            host_info: HostInfoRs::new(name, mac),
            rssi_snr,
            timestamp: test_ts(),
            latency: chrono::Duration::zero(),
        }
    }

    fn msh_envelope() -> ServiceEnvelope {
        ServiceEnvelope {
            channel_id: "LongFast".to_string(),
            gateway_id: "!11223344".to_string(),
            packet: None,
        }
    }

    fn node_info(name: &str, signal_info: SignalInfoRs) -> NodeInfoRs {
        NodeInfoRs {
            name: name.to_string(),
            signal_info,
            battery_percentage: None,
            cpu_temperature: None,
            codes: vec![],
            last_update: Some(test_ts()),
            last_punch: None,
        }
    }

    fn encode_mch_status(rsrp_dbm: i32, snr_cb: i32, cpu_temperature: f32) -> Vec<u8> {
        let status = Status {
            msg: Some(Msg::MiniCallHome(MiniCallHomeProto {
                cpu_temperature,
                millivolts: 4038,
                network_type: EnumValue::Known(ProtoCellNetworkType::Lte),
                rsrp_dbm,
                signal_snr_cb: snr_cb,
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut buf = vec![0u8; status.encoded_len()];
        status.encode(&mut buf.as_mut_slice()).unwrap();
        buf
    }

    fn encode_disconnect_status(client_name: &str) -> Vec<u8> {
        let status = Status {
            msg: Some(Msg::Disconnected(Disconnected {
                client_name,
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut buf = vec![0u8; status.encoded_len()];
        status.encode(&mut buf.as_mut_slice()).unwrap();
        buf
    }

    fn encode_punches(punch_bytes: &[u8]) -> Vec<u8> {
        let punches_slice: &[&[u8]] = &[punch_bytes];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();
        buf
    }

    #[test]
    fn test_convert_event_cellular_log() {
        let mac = MacAddress::default();
        let host = HostInfoRs::new("TestNode", mac);

        // Case 1: MCH CellularLog
        let mch = MiniCallHome {
            signal_info: Some(lte_signal(-85, 120)),
            batt_mv: Some(4038),
            ..Default::default()
        };
        let js_event = convert_event(mch_event("TestNode", mac, mch)).unwrap();
        let YarocEvent::CellularLog(payload) = &js_event else {
            panic!("Expected CellularLog event");
        };
        assert_eq!(payload.mac_address, "000000001234");
        assert_eq!(
            payload.signal_info,
            Some(CellularSignalInfo::Cell {
                signal_strength: SignalStrength::Good,
                network_type: Some(NetworkType::Lte),
                rsrp_dbm: -85,
                snr: 12.0,
            })
        );
        assert_eq!(payload.battery_percentage, Some(88));
        assert_eq!(
            serde_json::to_value(&js_event).unwrap()["payload"]["signalInfo"],
            serde_json::json!({
                "kind": "Cell",
                "signalStrength": 3,
                "networkType": "Lte",
                "rsrpDbm": -85,
                "snr": 12.0
            })
        );

        // Case 2: Disconnected CellularLog emits Disconnected and omits optional metrics
        let disc = CellularLogMessage::Disconnected {
            host_info: host.clone(),
            client: "test_client".to_string(),
        };
        let disc_json =
            serde_json::to_value(convert_event(EventRs::CellularLog(disc)).unwrap()).unwrap();
        let disc_obj = disc_json["payload"].as_object().unwrap();
        assert_eq!(disc_obj["macAddress"], serde_json::json!("000000001234"));
        assert_eq!(
            disc_obj["text"],
            serde_json::json!("TestNode disconnected client: test_client")
        );
        assert_eq!(
            disc_obj["signalInfo"],
            serde_json::json!({ "kind": "Disconnected" })
        );
        assert!(!disc_obj.contains_key("batteryPercentage"));

        // Case 3: DeviceEvent remains suppressed from CellularLog
        let dev_event = CellularLogMessage::DeviceEvent {
            host_info: host,
            device_port: "/dev/ttyUSB0".to_string(),
            added: true,
        };
        assert!(convert_event(EventRs::CellularLog(dev_event)).is_none());
    }

    #[test]
    fn test_convert_event_node_infos() {
        let js_event = convert_event(EventRs::NodeInfos(vec![
            NodeInfoRs {
                battery_percentage: Some(88),
                cpu_temperature: Some(47.2),
                codes: vec![31],
                ..node_info(
                    "cell01",
                    SignalInfoRs::Cellular(CellularStateRs::Cell(lte_signal(-85, 150))),
                )
            },
            NodeInfoRs {
                battery_percentage: Some(75),
                ..node_info(
                    "msh01",
                    SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(
                        LoraSignalInfoRs::new(-110, -2.5, 1).unwrap(),
                    )),
                )
            },
            NodeInfoRs {
                last_update: None,
                ..node_info(
                    "disc01",
                    SignalInfoRs::Cellular(CellularStateRs::Disconnected),
                )
            },
        ]))
        .unwrap();

        let json = serde_json::to_value(&js_event).unwrap();
        assert_eq!(
            json["payload"][0]["signalInfo"],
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
        assert_eq!(
            json["payload"][0]["cpuTemperature"],
            serde_json::json!(47.2)
        );
        assert_eq!(
            json["payload"][1]["signalInfo"],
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
        assert_eq!(
            json["payload"][2]["signalInfo"],
            serde_json::json!({
                "kind": "Cellular",
                "info": { "kind": "Disconnected" }
            })
        );
        let disc_obj = json["payload"][2].as_object().unwrap();
        assert!(!disc_obj.contains_key("cpuTemperature"));
        assert!(!disc_obj.contains_key("batteryPercentage"));
    }

    #[test]
    fn test_cellular_log_omits_unset_optional_fields() {
        let js_event = convert_event(mch_event(
            "TestNode",
            MacAddress::default(),
            MiniCallHome::default(),
        ))
        .unwrap();
        let json = serde_json::to_value(&js_event).unwrap();
        let payload = json["payload"].as_object().unwrap();
        assert!(!payload.contains_key("signalInfo"));
        assert!(!payload.contains_key("batteryPercentage"));
    }

    #[test]
    fn test_convert_event_meshtastic_log() {
        let mac = MacAddress::Meshtastic(0xdead_beef);
        let wired_log = msh_log("msh01", mac, None);

        let js_event = convert_event(EventRs::MeshtasticLog(
            wired_log.clone(),
            Box::new(msh_envelope()),
        ))
        .unwrap();
        let YarocEvent::MeshtasticLog(payload) = &js_event else {
            panic!("Expected MeshtasticLog event");
        };
        assert_eq!(payload.mac_address, "deadbeef");
        assert_eq!(payload.signal_info, MeshtasticSignalInfo::OverWire);
        assert_eq!(payload.channel.as_deref(), Some("LongFast"));
        assert_eq!(payload.gateway_id.as_deref(), Some("!11223344"));
        assert_eq!(
            serde_json::to_value(&js_event).unwrap()["payload"]["signalInfo"],
            serde_json::json!({ "kind": "OverWire" })
        );

        let lora_log = MeshtasticLog {
            rssi_snr: LoraSignalInfoRs::new(-110, -2.5, 1),
            ..wired_log
        };
        let lora_event =
            convert_event(EventRs::MeshtasticLog(lora_log, Box::new(msh_envelope()))).unwrap();
        let YarocEvent::MeshtasticLog(lora_payload) = &lora_event else {
            panic!("Expected MeshtasticLog event");
        };
        assert_eq!(
            lora_payload.signal_info,
            MeshtasticSignalInfo::Lora {
                signal_strength: SignalStrength::Good,
                rssi_dbm: -110,
                snr: -2.5,
                hop_count: 1,
            }
        );
        assert_eq!(
            serde_json::to_value(&lora_event).unwrap()["payload"]["signalInfo"],
            serde_json::json!({
                "kind": "Lora",
                "signalStrength": 3,
                "rssiDbm": -110,
                "snr": -2.5,
                "hopCount": 1
            })
        );
    }

    #[tokio::test]
    async fn test_process_event_updates_cache_incrementally_and_on_disconnect() {
        let mac = MacAddress::default();
        let mut fleet = FleetState::new(vec![("spe01".to_string(), mac)]);
        let cache = NodeCache::default();
        assert!(cache.get("000000001234").is_none());
        assert!(cache.get("invalid").is_none());

        let expected_lte = SignalInfo::Cellular {
            info: CellularSignalInfo::Cell {
                signal_strength: SignalStrength::Excellent,
                network_type: Some(NetworkType::Lte),
                rsrp_dbm: -85,
                snr: 15.0,
            },
        };

        // 1. MiniCallHome updates node info immediately
        let mch = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac,
                Local::now(),
                encode_mch_status(-85, 150, 47.2),
            ))
            .unwrap()
            .unwrap();
        assert!(matches!(
            cache.process_event(|m| fleet.node_info(m), mch),
            Some(YarocEvent::CellularLog(_))
        ));

        let node = cache.get("000000001234").unwrap();
        assert_eq!(node.name, "spe01");
        assert_eq!(node.signal_info, expected_lte);
        assert_eq!(node.cpu_temperature, Some(47.2));
        assert_eq!(node.battery_percentage, Some(88));
        assert!(node.codes.is_empty());

        // 2. SiPunches updates codes and last_punch immediately
        let punch_raw = SiPunchRs::new_send_last_record(1715004, 31, test_ts(), 2).raw;
        let punch = fleet
            .process_mqtt_message(MqttMessage::Punches(
                mac,
                Local::now(),
                encode_punches(&punch_raw),
            ))
            .unwrap()
            .unwrap();
        assert!(matches!(
            cache.process_event(|m| fleet.node_info(m), punch),
            Some(YarocEvent::SiPunches(_))
        ));
        let node = cache.get("000000001234").unwrap();
        assert_eq!(node.codes, vec![31]);
        assert!(node.last_punch.is_some());

        // 3. Cellular Disconnected emits CellularLog(Disconnected) and immediately updates cache
        let disc = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac,
                Local::now(),
                encode_disconnect_status("spe01"),
            ))
            .unwrap()
            .unwrap();
        let Some(YarocEvent::CellularLog(disc_payload)) =
            cache.process_event(|m| fleet.node_info(m), disc)
        else {
            panic!("Expected CellularLog on disconnect");
        };
        assert_eq!(
            disc_payload.signal_info,
            Some(CellularSignalInfo::Disconnected)
        );
        assert_eq!(
            cache.get("000000001234").unwrap().signal_info,
            SignalInfo::Cellular {
                info: CellularSignalInfo::Disconnected
            }
        );

        // NodeInfos immediately after explicit cellular disconnect only emits NodeInfos
        assert!(matches!(
            cache.process_event(
                |m| fleet.node_info(m),
                EventRs::NodeInfos(fleet.node_infos()),
            ),
            Some(YarocEvent::NodeInfos(_))
        ));

        // 4. NodeInfos snapshot refreshes cached entries (e.g. after timeout)
        fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac,
                Local::now(),
                encode_mch_status(-85, 150, 50.5),
            ))
            .unwrap();
        cache.process_event(
            |m| fleet.node_info(m),
            EventRs::NodeInfos(fleet.node_infos()),
        );
        let node = cache.get("000000001234").unwrap();
        assert_eq!(node.signal_info, expected_lte);
        assert_eq!(node.cpu_temperature, Some(50.5));
    }

    #[tokio::test]
    async fn test_process_event_distinguishes_duplicate_node_names_by_mac() {
        let mac1 = MacAddress::try_from("111111111111").unwrap();
        let mac2 = MacAddress::try_from("222222222222").unwrap();
        let mut fleet = FleetState::new(vec![]);
        let cache = NodeCache::default();

        // Two unmapped MACs both resolve to "Unknown"
        for (mac, rsrp, snr_cb, temp) in [(mac1, -85, 150, 41.0), (mac2, -125, -50, 52.0)] {
            let ev = fleet
                .process_mqtt_message(MqttMessage::CellularStatus(
                    mac,
                    Local::now(),
                    encode_mch_status(rsrp, snr_cb, temp),
                ))
                .unwrap()
                .unwrap();
            cache.process_event(|m| fleet.node_info(m), ev);
        }

        let node1 = cache.get("111111111111").unwrap();
        assert_eq!(node1.name, "Unknown");
        assert_eq!(node1.cpu_temperature, Some(41.0));
        assert!(matches!(
            node1.signal_info,
            SignalInfo::Cellular {
                info: CellularSignalInfo::Cell {
                    signal_strength: SignalStrength::Excellent,
                    ..
                }
            }
        ));

        let node2 = cache.get("222222222222").unwrap();
        assert_eq!(node2.name, "Unknown");
        assert_eq!(node2.cpu_temperature, Some(52.0));
        assert!(matches!(
            node2.signal_info,
            SignalInfo::Cellular {
                info: CellularSignalInfo::Cell {
                    signal_strength: SignalStrength::Weak,
                    ..
                }
            }
        ));
    }

    #[test]
    fn test_meshtastic_timeout_emits_disconnected_meshtastic_log_once() {
        let mac = MacAddress::Meshtastic(0xdead_beef);
        let cache = NodeCache::default();
        let lora = LoraSignalInfoRs::new(-100, 2.0, 0).unwrap();
        let connected = node_info(
            "msh01",
            SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(lora.clone())),
        );
        let disconnected = node_info(
            "msh01",
            SignalInfoRs::Meshtastic(MeshtasticStateRs::Disconnected),
        );

        // 1. Initial Meshtastic packet populates cache as connected
        let initial = cache.process_event(
            |_| Some(connected.clone()),
            EventRs::MeshtasticLog(msh_log("msh01", mac, Some(lora)), Box::new(msh_envelope())),
        );
        assert!(matches!(initial, Some(YarocEvent::MeshtasticLog(_))));

        // 2. NodeTimedOut emits MeshtasticLog(Disconnected) and updates cache immediately
        let timeout_event = cache
            .process_event(
                |_| Some(disconnected.clone()),
                EventRs::NodeTimedOut {
                    mac_address: mac,
                    name: "msh01".to_string(),
                },
            )
            .expect("Expected MeshtasticLog on timeout");
        let YarocEvent::MeshtasticLog(ref timeout_log) = timeout_event else {
            panic!("Expected MeshtasticLog on timeout");
        };
        assert_eq!(timeout_log.mac_address, "deadbeef");
        assert_eq!(timeout_log.text, "msh01 timed out");
        assert_eq!(timeout_log.signal_info, MeshtasticSignalInfo::Disconnected);
        assert_eq!(timeout_log.channel, None);
        assert_eq!(timeout_log.gateway_id, None);
        let timeout_json = serde_json::to_value(&timeout_event).unwrap();
        let timeout_obj = timeout_json["payload"].as_object().unwrap();
        assert_eq!(
            timeout_obj["signalInfo"],
            serde_json::json!({ "kind": "Disconnected" })
        );
        assert!(!timeout_obj.contains_key("channel"));
        assert!(!timeout_obj.contains_key("gatewayId"));
        assert_eq!(
            cache.get("deadbeef").unwrap().signal_info,
            SignalInfo::Meshtastic {
                info: MeshtasticSignalInfo::Disconnected
            }
        );

        // 3. Subsequent NodeInfos while still disconnected only emits NodeInfos
        assert!(matches!(
            cache.process_event(
                |_| Some(disconnected.clone()),
                EventRs::NodeInfos(vec![disconnected.clone()]),
            ),
            Some(YarocEvent::NodeInfos(_))
        ));
    }

    #[test]
    fn test_cellular_timeout_emits_disconnected_cellular_log_once() {
        let mac = MacAddress::default();
        let cache = NodeCache::default();
        let connected = node_info(
            "spe01",
            SignalInfoRs::Cellular(CellularStateRs::Cell(lte_signal(-85, 120))),
        );
        let disconnected = node_info(
            "spe01",
            SignalInfoRs::Cellular(CellularStateRs::Disconnected),
        );

        // 1. Cellular node connects and is cached as connected
        let initial = cache.process_event(
            |_| Some(connected.clone()),
            mch_event("spe01", mac, MiniCallHome::default()),
        );
        assert!(matches!(initial, Some(YarocEvent::CellularLog(_))));

        // 2. NodeTimedOut emits CellularLog(Disconnected) and updates cache immediately
        let timeout_event = cache
            .process_event(
                |_| Some(disconnected.clone()),
                EventRs::NodeTimedOut {
                    mac_address: mac,
                    name: "spe01".to_string(),
                },
            )
            .expect("Expected CellularLog on timeout");
        let YarocEvent::CellularLog(ref timeout_log) = timeout_event else {
            panic!("Expected CellularLog timeout event");
        };
        assert_eq!(timeout_log.mac_address, "000000001234");
        assert_eq!(timeout_log.text, "spe01 timed out");
        assert_eq!(
            timeout_log.signal_info,
            Some(CellularSignalInfo::Disconnected)
        );
        assert_eq!(timeout_log.battery_percentage, None);
        let timeout_json = serde_json::to_value(&timeout_event).unwrap();
        let timeout_obj = timeout_json["payload"].as_object().unwrap();
        assert_eq!(
            timeout_obj["signalInfo"],
            serde_json::json!({ "kind": "Disconnected" })
        );
        assert!(!timeout_obj.contains_key("batteryPercentage"));
        assert_eq!(
            cache.get("000000001234").unwrap().signal_info,
            SignalInfo::Cellular {
                info: CellularSignalInfo::Disconnected
            }
        );

        // 3. Subsequent NodeInfos while still disconnected only emits NodeInfos
        assert!(matches!(
            cache.process_event(
                |_| Some(disconnected.clone()),
                EventRs::NodeInfos(vec![disconnected.clone()]),
            ),
            Some(YarocEvent::NodeInfos(_))
        ));
    }

    #[test]
    fn test_empty_meshtastic_punches_updates_cache_from_envelope() {
        let mac = MacAddress::Meshtastic(0xdead_beef);
        let cache = NodeCache::default();
        let envelope = ServiceEnvelope {
            packet: Some(MeshPacket {
                from: 0xdead_beef,
                ..Default::default()
            }),
            ..msh_envelope()
        };
        let lora = LoraSignalInfoRs::new(-100, 2.0, 0).unwrap();

        let event = cache.process_event(
            |m| {
                (m == mac).then(|| {
                    node_info(
                        "msh01",
                        SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(lora.clone())),
                    )
                })
            },
            EventRs::SiPunchesMeshtastic(vec![], envelope),
        );

        assert!(matches!(event, Some(YarocEvent::SiPunches(p)) if p.is_empty()));
        let cached = cache.get("deadbeef").expect(
            "empty SiPunchesMeshtastic should populate NodeCache from envelope.packet.from",
        );
        assert_eq!(cached.name, "msh01");
        assert_eq!(
            cached.signal_info,
            SignalInfo::Meshtastic {
                info: MeshtasticSignalInfo::Lora {
                    signal_strength: SignalStrength::Excellent,
                    rssi_dbm: -100,
                    snr: 2.0,
                    hop_count: 0,
                }
            }
        );
    }

    #[test]
    fn test_node_cache_get_all_returns_nodes_sorted_by_name() {
        let mac_a = MacAddress::Full(0x1111_1111_1111);
        let mac_b = MacAddress::Meshtastic(0xdead_beef);
        let cache = NodeCache::default();

        assert!(cache.get_all().is_empty());

        let msh_node = node_info(
            "z_msh",
            SignalInfoRs::Meshtastic(MeshtasticStateRs::OverWire),
        );
        let cell_node = node_info(
            "a_cell",
            SignalInfoRs::Cellular(CellularStateRs::Cell(lte_signal(-85, 120))),
        );

        let envelope = ServiceEnvelope {
            packet: Some(MeshPacket {
                from: 0xdead_beef,
                ..Default::default()
            }),
            ..msh_envelope()
        };
        cache.process_event(
            |m| (m == mac_b).then(|| msh_node.clone()),
            EventRs::SiPunchesMeshtastic(vec![], envelope),
        );

        cache.process_event(
            |m| (m == mac_a).then(|| cell_node.clone()),
            mch_event("a_cell", mac_a, MiniCallHome::default()),
        );

        let all = cache.get_all();
        let names: Vec<&str> = all.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["a_cell", "z_msh"]);
    }
}
