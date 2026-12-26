use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use yaroc_receiver::logs::CellularLogMessage;
use yaroc_receiver::state::{Event as EventRs, NodeInfo as NodeInfoRs};
use yaroc_receiver::system_info::MacAddress;

use crate::punch::{SiPunch, SiPunchLog};
use crate::status::{
    CellularLogPayload, CellularSignalInfo, MeshtasticLogPayload, MeshtasticSignalInfo, NodeInfo,
};

#[derive(Serialize, Clone)]
#[serde(tag = "type", content = "payload")]
pub enum YarocEvent {
    CellularLog(CellularLogPayload),
    SiPunches(Vec<SiPunchLog>),
    SiPunch(SiPunch),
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
        EventRs::SiPunch(si_punch) => Some(YarocEvent::SiPunch(SiPunch::from(&si_punch))),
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
        EventRs::DeviceEvent { .. } => None,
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

    pub(crate) fn process_event(
        &self,
        lookup_node: impl Fn(MacAddress) -> Option<NodeInfoRs>,
        event: EventRs,
    ) -> Vec<YarocEvent> {
        let updated_mac = event_mac_address(&event);
        let is_node_infos = matches!(event, EventRs::NodeInfos(_));
        let js_event = convert_event(event);
        let mut events = Vec::new();

        if let Ok(mut guard) = self.nodes.lock() {
            if is_node_infos {
                let mut timed_out = Vec::new();
                for (&mac, entry) in guard.iter_mut() {
                    if let Some(node) = lookup_node(mac) {
                        let was_connected = !entry.signal_info.is_disconnected();
                        let updated = NodeInfo::from(node);
                        if was_connected && updated.signal_info.is_disconnected() {
                            timed_out.push((mac, mac.to_string(), updated.name.clone()));
                        }
                        *entry = updated;
                    }
                }
                timed_out.sort_by(|a, b| a.1.cmp(&b.1));
                for (mac, mac_address, name) in timed_out {
                    if mac.is_meshtastic() {
                        events.push(YarocEvent::MeshtasticLog(MeshtasticLogPayload {
                            mac_address,
                            text: format!("{name} timed out"),
                            signal_info: MeshtasticSignalInfo::Disconnected,
                            channel: None,
                            gateway_id: None,
                        }));
                    } else {
                        events.push(YarocEvent::CellularLog(CellularLogPayload {
                            mac_address,
                            text: format!("{name} timed out"),
                            signal_info: Some(CellularSignalInfo::Disconnected),
                            battery_percentage: None,
                        }));
                    }
                }
            } else if let Some(mac) = updated_mac
                && let Some(node) = lookup_node(mac)
            {
                guard.insert(mac, NodeInfo::from(node));
            }
        }

        if let Some(js_event) = js_event {
            events.push(js_event);
        }

        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{NetworkType, SignalInfo, SignalStrength};
    use yaroc_common::punch::SiPunch as SiPunchRs;
    use yaroc_common::status::{
        CellNetworkType as CellNetworkTypeRs, CellSignalInfo as CellSignalInfoRs, MiniCallHome,
    };
    use yaroc_receiver::logs::MiniCallHomeLog;
    use yaroc_receiver::state::{
        CellularState as CellularStateRs, MeshtasticState as MeshtasticStateRs,
        SignalInfo as SignalInfoRs,
    };
    use yaroc_receiver::system_info::HostInfo as HostInfoRs;

    #[test]
    fn test_convert_event_cellular_log() {
        let host_info = HostInfoRs {
            name: "TestNode".to_string(),
            mac_address: MacAddress::try_from("1234567890ab").unwrap(),
        };

        // Case 1: MCH CellularLog
        let mch = MiniCallHome {
            signal_info: Some(CellSignalInfoRs {
                network_type: CellNetworkTypeRs::Lte,
                rsrp_dbm: -85,
                snr_cb: 120, // 12.0 dB
                cellid: None,
            }),
            batt_mv: Some(4038),
            ..Default::default()
        };

        let cell_log_msg = CellularLogMessage::MCH(MiniCallHomeLog {
            mini_call_home: mch,
            host_info: host_info.clone(),
            latency: chrono::Duration::zero(),
        });

        let event = EventRs::CellularLog(cell_log_msg);
        let js_event = convert_event(event).unwrap();

        if let YarocEvent::CellularLog(payload) = &js_event {
            assert_eq!(payload.mac_address, "1234567890ab");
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
            let cell_json = serde_json::to_value(&js_event).unwrap();
            assert_eq!(
                cell_json["payload"]["signalInfo"],
                serde_json::json!({
                    "kind": "Cell",
                    "signalStrength": 3,
                    "networkType": "Lte",
                    "rsrpDbm": -85,
                    "snr": 12.0
                })
            );
        } else {
            panic!("Expected CellularLog event");
        }

        // Case 2: Disconnected CellularLog emits SignalInfo::Disconnected and omits optional metrics
        let cell_log_disconnected = CellularLogMessage::Disconnected {
            host_info: host_info.clone(),
            client: "test_client".to_string(),
        };
        let js_event_disc = convert_event(EventRs::CellularLog(cell_log_disconnected)).unwrap();
        let disc_json = serde_json::to_value(&js_event_disc).unwrap();
        let disc_obj = disc_json["payload"].as_object().unwrap();
        assert_eq!(disc_obj["macAddress"], serde_json::json!("1234567890ab"));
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
            host_info,
            device_port: "/dev/ttyUSB0".to_string(),
            added: true,
        };
        assert!(convert_event(EventRs::CellularLog(dev_event)).is_none());
    }

    #[test]
    fn test_convert_event_node_infos() {
        use yaroc_receiver::meshtastic::LoraSignalInfo as LoraSignalInfoRs;

        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let js_event = convert_event(EventRs::NodeInfos(vec![
            NodeInfoRs {
                name: "cell01".to_string(),
                signal_info: SignalInfoRs::Cellular(CellularStateRs::Cell(CellSignalInfoRs {
                    network_type: CellNetworkTypeRs::Lte,
                    rsrp_dbm: -85,
                    snr_cb: 150,
                    cellid: None,
                })),
                battery_percentage: Some(88),
                cpu_temperature: Some(47.2),
                codes: vec![31],
                last_update: Some(ts),
                last_punch: None,
            },
            NodeInfoRs {
                name: "msh01".to_string(),
                signal_info: SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(
                    LoraSignalInfoRs::new(-110, -2.5, 1).unwrap(),
                )),
                battery_percentage: Some(75),
                cpu_temperature: None,
                codes: vec![],
                last_update: Some(ts),
                last_punch: None,
            },
            NodeInfoRs {
                name: "disc01".to_string(),
                signal_info: SignalInfoRs::Cellular(CellularStateRs::Disconnected),
                battery_percentage: None,
                cpu_temperature: None,
                codes: vec![],
                last_update: None,
                last_punch: None,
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
        let host_info = HostInfoRs {
            name: "TestNode".to_string(),
            mac_address: MacAddress::try_from("1234567890ab").unwrap(),
        };
        let js_event = convert_event(EventRs::CellularLog(CellularLogMessage::MCH(
            MiniCallHomeLog {
                mini_call_home: MiniCallHome::default(),
                host_info,
                latency: chrono::Duration::zero(),
            },
        )))
        .unwrap();

        let json = serde_json::to_value(&js_event).unwrap();
        let payload = json["payload"].as_object().unwrap();
        assert!(!payload.contains_key("signalInfo"));
        assert!(!payload.contains_key("batteryPercentage"));
    }

    #[test]
    fn test_convert_event_meshtastic_log() {
        use meshtastic::protobufs::ServiceEnvelope;
        use yaroc_receiver::meshtastic::{
            LoraSignalInfo as LoraSignalInfoRs, MeshtasticLog, MshMetrics,
        };

        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let msh_log = MeshtasticLog {
            metrics: MshMetrics::Battery {
                voltage: 4.05,
                percent: 87,
            },
            host_info: HostInfoRs {
                name: "msh01".to_string(),
                mac_address: MacAddress::Meshtastic(0xdead_beef),
            },
            rssi_snr: None,
            timestamp: ts,
            latency: chrono::Duration::zero(),
        };
        let envelope = ServiceEnvelope {
            channel_id: "LongFast".to_string(),
            gateway_id: "!11223344".to_string(),
            packet: None,
        };

        let js_event = convert_event(EventRs::MeshtasticLog(
            msh_log.clone(),
            Box::new(envelope.clone()),
        ))
        .unwrap();
        let YarocEvent::MeshtasticLog(payload) = &js_event else {
            panic!("Expected MeshtasticLog event");
        };
        assert_eq!(payload.mac_address, "deadbeef");
        assert_eq!(payload.signal_info, MeshtasticSignalInfo::OverWire);
        assert_eq!(payload.channel.as_deref(), Some("LongFast"));
        assert_eq!(payload.gateway_id.as_deref(), Some("!11223344"));
        let wired_json = serde_json::to_value(&js_event).unwrap();
        assert_eq!(
            wired_json["payload"]["signalInfo"],
            serde_json::json!({ "kind": "OverWire" })
        );

        let lora_log = MeshtasticLog {
            rssi_snr: Some(LoraSignalInfoRs::new(-110, -2.5, 1).unwrap()),
            ..msh_log
        };
        let lora_event =
            convert_event(EventRs::MeshtasticLog(lora_log, Box::new(envelope))).unwrap();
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
        let lora_json = serde_json::to_value(&lora_event).unwrap();
        assert_eq!(
            lora_json["payload"]["signalInfo"],
            serde_json::json!({
                "kind": "Lora",
                "signalStrength": 3,
                "rssiDbm": -110,
                "snr": -2.5,
                "hopCount": 1
            })
        );
    }

    fn encode_mch_status(rsrp_dbm: i32, snr_cb: i32, cpu_temperature: f32) -> Vec<u8> {
        use femtopb::{EnumValue, Message as _};
        use yaroc_common::proto::{
            CellNetworkType as ProtoCellNetworkType, MiniCallHome as MiniCallHomeProto, Status,
            status::Msg,
        };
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
        use femtopb::Message as _;
        use yaroc_common::proto::{Disconnected, Status, status::Msg};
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
        use femtopb::{Message as _, Repeated};
        use yaroc_common::proto::Punches;
        let punches_slice: &[&[u8]] = &[punch_bytes];
        let punches = Punches {
            punches: Repeated::from_slice(punches_slice),
            ..Default::default()
        };
        let mut buf = vec![0u8; punches.encoded_len()];
        punches.encode(&mut buf.as_mut_slice()).unwrap();
        buf
    }

    #[tokio::test]
    async fn test_process_event_updates_cache_incrementally_and_on_disconnect() {
        use chrono::Local;
        use yaroc_receiver::mqtt::Message as MqttMessage;
        use yaroc_receiver::state::FleetState;

        let mac = MacAddress::try_from("1234567890ab").unwrap();
        let mut fleet = FleetState::new(vec![("spe01".to_string(), mac)]);
        let cache = NodeCache::default();
        assert!(cache.get("1234567890ab").is_none());
        assert!(cache.get("invalid").is_none());

        // 1. MiniCallHome updates node info immediately
        let mch_event = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac,
                Local::now(),
                encode_mch_status(-85, 150, 47.2),
            ))
            .unwrap()
            .unwrap();
        let js_events = cache.process_event(|m| fleet.node_info(m), mch_event);
        assert!(matches!(js_events.as_slice(), [YarocEvent::CellularLog(_)]));

        let node = cache.get("1234567890ab").unwrap();
        assert_eq!(node.name, "spe01");
        assert_eq!(
            node.signal_info,
            SignalInfo::Cellular {
                info: CellularSignalInfo::Cell {
                    signal_strength: SignalStrength::Excellent,
                    network_type: Some(NetworkType::Lte),
                    rsrp_dbm: -85,
                    snr: 15.0,
                },
            }
        );
        assert_eq!(node.cpu_temperature, Some(47.2));
        assert_eq!(node.battery_percentage, Some(88));
        assert!(node.codes.is_empty());

        // 2. SiPunches updates codes and last_punch immediately
        let punch_time = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let punch_raw = SiPunchRs::new_send_last_record(1715004, 31, punch_time, 2).raw;
        let punch_event = fleet
            .process_mqtt_message(MqttMessage::Punches(
                mac,
                Local::now(),
                encode_punches(&punch_raw),
            ))
            .unwrap()
            .unwrap();
        let js_punch_events = cache.process_event(|m| fleet.node_info(m), punch_event);
        assert!(matches!(
            js_punch_events.as_slice(),
            [YarocEvent::SiPunches(_)]
        ));

        let node = cache.get("1234567890ab").unwrap();
        assert_eq!(node.codes, vec![31]);
        assert!(node.last_punch.is_some());

        // 3. Cellular Disconnected emits CellularLog(Disconnected) and immediately updates cache
        let disc_event = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac,
                Local::now(),
                encode_disconnect_status("spe01"),
            ))
            .unwrap()
            .unwrap();
        let js_disc_events = cache.process_event(|m| fleet.node_info(m), disc_event);
        assert_eq!(js_disc_events.len(), 1);
        let YarocEvent::CellularLog(disc_payload) = &js_disc_events[0] else {
            panic!("Expected CellularLog on disconnect");
        };
        assert_eq!(
            disc_payload.signal_info,
            Some(CellularSignalInfo::Disconnected)
        );

        let node = cache.get("1234567890ab").unwrap();
        assert_eq!(
            node.signal_info,
            SignalInfo::Cellular {
                info: CellularSignalInfo::Disconnected
            }
        );

        // NodeInfos immediately after explicit cellular disconnect does NOT re-emit CellularLog
        let post_disc_events = cache.process_event(
            |m| fleet.node_info(m),
            EventRs::NodeInfos(fleet.node_infos()),
        );
        assert!(matches!(
            post_disc_events.as_slice(),
            [YarocEvent::NodeInfos(_)]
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
        let node = cache.get("1234567890ab").unwrap();
        assert_eq!(
            node.signal_info,
            SignalInfo::Cellular {
                info: CellularSignalInfo::Cell {
                    signal_strength: SignalStrength::Excellent,
                    network_type: Some(NetworkType::Lte),
                    rsrp_dbm: -85,
                    snr: 15.0,
                },
            }
        );
        assert_eq!(node.cpu_temperature, Some(50.5));
    }

    #[tokio::test]
    async fn test_process_event_distinguishes_duplicate_node_names_by_mac() {
        use chrono::Local;
        use yaroc_receiver::mqtt::Message as MqttMessage;
        use yaroc_receiver::state::FleetState;

        let mac1 = MacAddress::try_from("111111111111").unwrap();
        let mac2 = MacAddress::try_from("222222222222").unwrap();
        let mut fleet = FleetState::new(vec![]);
        let cache = NodeCache::default();

        // Two unmapped MACs both resolve to "Unknown"
        let event1 = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac1,
                Local::now(),
                encode_mch_status(-85, 150, 41.0),
            ))
            .unwrap()
            .unwrap();
        cache.process_event(|m| fleet.node_info(m), event1);

        let event2 = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac2,
                Local::now(),
                encode_mch_status(-125, -50, 52.0),
            ))
            .unwrap()
            .unwrap();
        cache.process_event(|m| fleet.node_info(m), event2);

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
        use meshtastic::protobufs::ServiceEnvelope;
        use yaroc_receiver::meshtastic::{
            LoraSignalInfo as LoraSignalInfoRs, MeshtasticLog, MshMetrics,
        };

        let mac = MacAddress::Meshtastic(0xdead_beef);
        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let cache = NodeCache::default();

        let connected_node = || NodeInfoRs {
            name: "msh01".to_string(),
            signal_info: SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(
                LoraSignalInfoRs::new(-100, 2.0, 0).unwrap(),
            )),
            battery_percentage: Some(80),
            cpu_temperature: None,
            codes: vec![],
            last_update: Some(ts),
            last_punch: None,
        };
        let disconnected_node = || NodeInfoRs {
            signal_info: SignalInfoRs::Meshtastic(MeshtasticStateRs::Disconnected),
            ..connected_node()
        };

        // 1. Initial Meshtastic packet populates cache as connected
        let msh_log = MeshtasticLog {
            metrics: MshMetrics::Battery {
                voltage: 4.0,
                percent: 80,
            },
            host_info: HostInfoRs {
                name: "msh01".to_string(),
                mac_address: mac,
            },
            rssi_snr: Some(LoraSignalInfoRs::new(-100, 2.0, 0).unwrap()),
            timestamp: ts,
            latency: chrono::Duration::zero(),
        };
        let envelope = ServiceEnvelope {
            channel_id: "LongFast".to_string(),
            gateway_id: "!11223344".to_string(),
            packet: None,
        };
        let initial = cache.process_event(
            |_| Some(connected_node()),
            EventRs::MeshtasticLog(msh_log, Box::new(envelope)),
        );
        assert!(matches!(initial.as_slice(), [YarocEvent::MeshtasticLog(_)]));

        // 2. Timeout triggers NodeInfos -> emits MeshtasticLog(Disconnected) + NodeInfos
        let timeout_events = cache.process_event(
            |_| Some(disconnected_node()),
            EventRs::NodeInfos(vec![disconnected_node()]),
        );
        assert_eq!(timeout_events.len(), 2);
        let YarocEvent::MeshtasticLog(timeout_log) = &timeout_events[0] else {
            panic!("Expected MeshtasticLog before NodeInfos on timeout");
        };
        assert_eq!(timeout_log.mac_address, "deadbeef");
        assert_eq!(timeout_log.text, "msh01 timed out");
        assert_eq!(timeout_log.signal_info, MeshtasticSignalInfo::Disconnected);
        assert_eq!(timeout_log.channel, None);
        assert_eq!(timeout_log.gateway_id, None);
        let timeout_json = serde_json::to_value(&timeout_events[0]).unwrap();
        let timeout_obj = timeout_json["payload"].as_object().unwrap();
        assert_eq!(
            timeout_obj["signalInfo"],
            serde_json::json!({ "kind": "Disconnected" })
        );
        assert!(!timeout_obj.contains_key("channel"));
        assert!(!timeout_obj.contains_key("gatewayId"));
        assert!(matches!(timeout_events[1], YarocEvent::NodeInfos(_)));

        // 3. Subsequent periodic NodeInfos while still disconnected does NOT re-emit MeshtasticLog
        let repeat_events = cache.process_event(
            |_| Some(disconnected_node()),
            EventRs::NodeInfos(vec![disconnected_node()]),
        );
        assert!(matches!(
            repeat_events.as_slice(),
            [YarocEvent::NodeInfos(_)]
        ));
    }

    #[test]
    fn test_cellular_timeout_emits_disconnected_cellular_log_once() {
        let mac = MacAddress::try_from("1234567890ab").unwrap();
        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let cache = NodeCache::default();

        let cell_mch = CellularLogMessage::MCH(MiniCallHomeLog {
            mini_call_home: MiniCallHome::default(),
            host_info: HostInfoRs {
                name: "spe01".to_string(),
                mac_address: mac,
            },
            latency: chrono::Duration::zero(),
        });
        let connected_node = NodeInfoRs {
            name: "spe01".to_string(),
            signal_info: SignalInfoRs::Cellular(CellularStateRs::Cell(CellSignalInfoRs {
                network_type: CellNetworkTypeRs::Lte,
                rsrp_dbm: -85,
                snr_cb: 120,
                cellid: None,
            })),
            battery_percentage: Some(88),
            cpu_temperature: None,
            codes: vec![],
            last_update: Some(ts),
            last_punch: None,
        };

        // 1. Cellular node connects and is cached as connected
        let initial_events = cache.process_event(
            |_| Some(connected_node.clone()),
            EventRs::CellularLog(cell_mch),
        );
        assert!(matches!(
            initial_events.as_slice(),
            [YarocEvent::CellularLog(_)]
        ));

        let disconnected_node = || NodeInfoRs {
            name: "spe01".to_string(),
            signal_info: SignalInfoRs::Cellular(CellularStateRs::Disconnected),
            battery_percentage: None,
            cpu_temperature: None,
            codes: vec![],
            last_update: Some(ts),
            last_punch: None,
        };

        // 2. NodeInfos snapshot after cellular timeout emits CellularLog(Disconnected) then NodeInfos
        let timeout_events = cache.process_event(
            |_| Some(disconnected_node()),
            EventRs::NodeInfos(vec![disconnected_node()]),
        );
        assert_eq!(timeout_events.len(), 2);
        let YarocEvent::CellularLog(timeout_log) = &timeout_events[0] else {
            panic!("Expected CellularLog timeout event before NodeInfos");
        };
        assert_eq!(timeout_log.mac_address, "1234567890ab");
        assert_eq!(timeout_log.text, "spe01 timed out");
        assert_eq!(
            timeout_log.signal_info,
            Some(CellularSignalInfo::Disconnected)
        );
        assert_eq!(timeout_log.battery_percentage, None);
        let timeout_json = serde_json::to_value(&timeout_events[0]).unwrap();
        let timeout_obj = timeout_json["payload"].as_object().unwrap();
        assert_eq!(
            timeout_obj["signalInfo"],
            serde_json::json!({ "kind": "Disconnected" })
        );
        assert!(!timeout_obj.contains_key("batteryPercentage"));
        assert!(matches!(timeout_events[1], YarocEvent::NodeInfos(_)));

        // 3. Subsequent periodic NodeInfos while still disconnected does NOT re-emit CellularLog
        let repeat_events = cache.process_event(
            |_| Some(disconnected_node()),
            EventRs::NodeInfos(vec![disconnected_node()]),
        );
        assert!(matches!(
            repeat_events.as_slice(),
            [YarocEvent::NodeInfos(_)]
        ));
    }

    #[test]
    fn test_multiple_timeouts_sorted_for_meshtastic_and_cellular() {
        use meshtastic::protobufs::ServiceEnvelope;
        use yaroc_receiver::meshtastic::{
            LoraSignalInfo as LoraSignalInfoRs, MeshtasticLog, MshMetrics,
        };

        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let msh_hi = MacAddress::Meshtastic(0xfeed_beef);
        let msh_lo = MacAddress::Meshtastic(0x1111_2222);
        let cell_mac = MacAddress::try_from("1234567890ab").unwrap();
        let cache = NodeCache::default();

        let envelope = ServiceEnvelope {
            channel_id: "LongFast".to_string(),
            gateway_id: "!11223344".to_string(),
            packet: None,
        };
        for (mac, name) in [(msh_hi, "msh-hi"), (msh_lo, "msh-lo")] {
            let log = MeshtasticLog {
                metrics: MshMetrics::Battery {
                    voltage: 4.0,
                    percent: 80,
                },
                host_info: HostInfoRs {
                    name: name.to_string(),
                    mac_address: mac,
                },
                rssi_snr: Some(LoraSignalInfoRs::new(-100, 2.0, 0).unwrap()),
                timestamp: ts,
                latency: chrono::Duration::zero(),
            };
            cache.process_event(
                |_| {
                    Some(NodeInfoRs {
                        name: name.to_string(),
                        signal_info: SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(
                            LoraSignalInfoRs::new(-100, 2.0, 0).unwrap(),
                        )),
                        battery_percentage: Some(80),
                        cpu_temperature: None,
                        codes: vec![],
                        last_update: Some(ts),
                        last_punch: None,
                    })
                },
                EventRs::MeshtasticLog(log, Box::new(envelope.clone())),
            );
        }

        let cell_mch = CellularLogMessage::MCH(MiniCallHomeLog {
            mini_call_home: MiniCallHome::default(),
            host_info: HostInfoRs {
                name: "spe01".to_string(),
                mac_address: cell_mac,
            },
            latency: chrono::Duration::zero(),
        });
        cache.process_event(
            |_| {
                Some(NodeInfoRs {
                    name: "spe01".to_string(),
                    signal_info: SignalInfoRs::Cellular(CellularStateRs::Cell(CellSignalInfoRs {
                        network_type: CellNetworkTypeRs::Lte,
                        rsrp_dbm: -85,
                        snr_cb: 120,
                        cellid: None,
                    })),
                    battery_percentage: Some(88),
                    cpu_temperature: None,
                    codes: vec![],
                    last_update: Some(ts),
                    last_punch: None,
                })
            },
            EventRs::CellularLog(cell_mch),
        );

        let disc_msh_node = |name: &str| NodeInfoRs {
            name: name.to_string(),
            signal_info: SignalInfoRs::Meshtastic(MeshtasticStateRs::Disconnected),
            battery_percentage: None,
            cpu_temperature: None,
            codes: vec![],
            last_update: Some(ts),
            last_punch: None,
        };
        let disc_cell_node = |name: &str| NodeInfoRs {
            name: name.to_string(),
            signal_info: SignalInfoRs::Cellular(CellularStateRs::Disconnected),
            battery_percentage: None,
            cpu_temperature: None,
            codes: vec![],
            last_update: Some(ts),
            last_punch: None,
        };
        let events = cache.process_event(
            |mac| match mac {
                m if m == msh_hi => Some(disc_msh_node("msh-hi")),
                m if m == msh_lo => Some(disc_msh_node("msh-lo")),
                m if m == cell_mac => Some(disc_cell_node("spe01")),
                _ => None,
            },
            EventRs::NodeInfos(vec![
                disc_msh_node("msh-hi"),
                disc_msh_node("msh-lo"),
                disc_cell_node("spe01"),
            ]),
        );

        assert_eq!(events.len(), 4);
        let [
            YarocEvent::MeshtasticLog(first),
            YarocEvent::CellularLog(second),
            YarocEvent::MeshtasticLog(third),
            YarocEvent::NodeInfos(_),
        ] = events.as_slice()
        else {
            panic!(
                "Expected sorted MeshtasticLog and CellularLog timeout events followed by NodeInfos"
            );
        };
        assert_eq!(first.mac_address, "11112222");
        assert_eq!(first.text, "msh-lo timed out");
        assert_eq!(second.mac_address, "1234567890ab");
        assert_eq!(second.text, "spe01 timed out");
        assert_eq!(second.signal_info, Some(CellularSignalInfo::Disconnected));
        assert_eq!(third.mac_address, "feedbeef");
        assert_eq!(third.text, "msh-hi timed out");
    }

    #[test]
    fn test_empty_meshtastic_punches_updates_cache_from_envelope() {
        use meshtastic::protobufs::{MeshPacket, ServiceEnvelope};
        use yaroc_receiver::meshtastic::LoraSignalInfo as LoraSignalInfoRs;

        let mac = MacAddress::Meshtastic(0xdead_beef);
        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let cache = NodeCache::default();

        let envelope = ServiceEnvelope {
            channel_id: "LongFast".to_string(),
            gateway_id: "!11223344".to_string(),
            packet: Some(MeshPacket {
                from: 0xdead_beef,
                ..Default::default()
            }),
        };

        let events = cache.process_event(
            |m| {
                (m == mac).then(|| NodeInfoRs {
                    name: "msh01".to_string(),
                    signal_info: SignalInfoRs::Meshtastic(MeshtasticStateRs::LoRa(
                        LoraSignalInfoRs::new(-100, 2.0, 0).unwrap(),
                    )),
                    battery_percentage: Some(80),
                    cpu_temperature: None,
                    codes: vec![],
                    last_update: Some(ts),
                    last_punch: None,
                })
            },
            EventRs::SiPunchesMeshtastic(vec![], envelope),
        );

        assert!(matches!(events.as_slice(), [YarocEvent::SiPunches(p)] if p.is_empty()));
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
}
