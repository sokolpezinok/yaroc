use log::error;
use napi::bindgen_prelude::*;
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use yaroc_receiver::logs::CellularLogMessage;

use chrono::FixedOffset;
use yaroc_common::punch::SiPunch as SiPunchRs;
use yaroc_common::status::{
    CellNetworkType as CellNetworkTypeRs, SignalStrength as SignalStrengthRs,
};
use yaroc_receiver::message_handler::{MessageHandler, MessageHandlerBuilder};
use yaroc_receiver::mqtt::MqttConfig as MqttConfigRs;
use yaroc_receiver::state::{Event as EventRs, SignalInfo};
use yaroc_receiver::system_info::MacAddress;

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
    LoRa,
}

impl NetworkType {
    fn from_cell(value: CellNetworkTypeRs) -> Option<Self> {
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

    fn from_signal_info(signal_info: &SignalInfo) -> Option<Self> {
        match signal_info {
            SignalInfo::Cell(cell) => Self::from_cell(cell.network_type),
            SignalInfo::Meshtastic(_) => Some(Self::LoRa),
            SignalInfo::MeshtasticOverWire | SignalInfo::Unknown => None,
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

#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SiPunch {
    pub card: u32,
    pub code: u32,
    pub time: String,
    pub mode: u32,
}

#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SiPunchLog {
    pub punch: SiPunch,
    pub latency_ms: f64,
    pub host_info: HostInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rssi_dbm: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snr: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hop_count: Option<u32>,
}

#[napi(object)]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CellularLogPayload {
    pub mac_address: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_strength: Option<SignalStrength>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_type: Option<NetworkType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rsrp_dbm: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snr: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_percentage: Option<u32>,
}

#[napi(object)]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MeshtasticLogPayload {
    pub mac_address: String,
    pub text: String,
    pub signal_strength: SignalStrength,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_id: Option<String>,
}

#[napi(object)]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NodeInfo {
    pub name: String,
    pub signal_strength: SignalStrength,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_type: Option<NetworkType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_percentage: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_temperature: Option<f64>,
    pub codes: Vec<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_update: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_punch: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(tag = "type", content = "payload")]
pub enum YarocEvent {
    CellularLog(CellularLogPayload),
    SiPunches(Vec<SiPunchLog>),
    SiPunch(SiPunch),
    MeshtasticLog(MeshtasticLogPayload),
    NodeInfos(Vec<NodeInfo>),
}

#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DnsEntry {
    pub name: String,
    pub mac_address: String,
}

#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MqttConfig {
    pub url: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub keep_alive_secs: u32,
    pub meshtastic_channel: Option<String>,
}

#[napi]
pub struct MqttClient {
    dns: Vec<DnsEntry>,
    mqtt_configs: Vec<MqttConfig>,
    timezone: Option<String>,
    cancel_token: CancellationToken,
    node_infos: Arc<Mutex<HashMap<MacAddress, NodeInfo>>>,
}

#[napi]
impl MqttClient {
    #[napi(constructor)]
    pub fn new(
        dns: Vec<DnsEntry>,
        mqtt_configs: Vec<MqttConfig>,
        timezone: Option<String>,
    ) -> Self {
        Self {
            dns,
            mqtt_configs,
            timezone,
            cancel_token: CancellationToken::new(),
            node_infos: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn convert_event(event: EventRs) -> Option<YarocEvent> {
        match event {
            EventRs::CellularLog(cell_log) => match cell_log {
                CellularLogMessage::MCH(ref mch) => {
                    let signal_strength = cell_log.signal_strength().map(Into::into);
                    let network_type = mch
                        .mini_call_home
                        .signal_info
                        .and_then(|s| NetworkType::from_cell(s.network_type));
                    let rsrp =
                        mch.mini_call_home.signal_info.as_ref().map(|s| i32::from(s.rsrp_dbm));
                    let snr =
                        mch.mini_call_home.signal_info.as_ref().map(|s| f64::from(s.snr_cb) / 10.0);
                    let battery = mch.mini_call_home.batt_percents().map(u32::from);
                    Some(YarocEvent::CellularLog(CellularLogPayload {
                        mac_address: cell_log.mac_address().to_string(),
                        text: format!("{cell_log}"),
                        signal_strength,
                        network_type,
                        rsrp_dbm: rsrp,
                        snr,
                        battery_percentage: battery,
                    }))
                }
                CellularLogMessage::Disconnected { .. } => {
                    Some(YarocEvent::CellularLog(CellularLogPayload {
                        mac_address: cell_log.mac_address().to_string(),
                        text: format!("{cell_log}"),
                        signal_strength: Some(SignalStrength::Disconnected),
                        network_type: None,
                        rsrp_dbm: None,
                        snr: None,
                        battery_percentage: None,
                    }))
                }
                CellularLogMessage::DeviceEvent { .. } => None,
            },
            EventRs::SiPunches(si_punches) | EventRs::SiPunchesMeshtastic(si_punches, _) => Some(
                YarocEvent::SiPunches(si_punches.into_iter().map(to_js_punch_log).collect()),
            ),
            EventRs::SiPunch(si_punch) => Some(YarocEvent::SiPunch(to_js_punch(&si_punch))),
            EventRs::MeshtasticLog(msh_log, service_envelope) => {
                Some(YarocEvent::MeshtasticLog(MeshtasticLogPayload {
                    mac_address: msh_log.host_info.mac_address.to_string(),
                    text: format!("{msh_log}"),
                    signal_strength: msh_log.signal_strength().into(),
                    channel: Some(service_envelope.channel_id),
                    gateway_id: Some(service_envelope.gateway_id),
                }))
            }
            EventRs::NodeInfos(node_infos) => Some(YarocEvent::NodeInfos(
                node_infos.into_iter().map(to_js_node_info).collect(),
            )),
            EventRs::DeviceEvent { .. } => None,
        }
    }

    #[napi]
    pub fn start(
        &mut self,
        #[napi(ts_arg_type = "(err: Error | null, event: YarocEvent) => void")] callback: Function<
            '_,
            serde_json::Value,
            (),
        >,
    ) -> Result<()> {
        let tsfn: ThreadsafeFunction<Result<serde_json::Value>, (), serde_json::Value> = callback
            .build_threadsafe_function::<Result<serde_json::Value>>()
            .callee_handled::<true>()
            .build_callback(|ctx| ctx.value)?;

        let _ = env_logger::builder()
            .filter_level(log::LevelFilter::Debug)
            .filter_module("rumqttc::state", log::LevelFilter::Info)
            .format_timestamp_millis()
            .try_init();

        let dns = self.dns.clone();
        let mqtt_configs = self.mqtt_configs.clone();
        let cancel_token = self.cancel_token.clone();
        let timezone = self.timezone.clone();
        let node_infos = self.node_infos.clone();

        napi::bindgen_prelude::spawn(async move {
            let dns = dns
                .into_iter()
                .map(|entry| {
                    let mac_address =
                        MacAddress::try_from(entry.mac_address.as_str()).expect("Wrong MAC format");
                    (entry.name, mac_address)
                })
                .collect::<Vec<_>>();

            let mqtt_configs = mqtt_configs
                .into_iter()
                .map(|config| MqttConfigRs {
                    url: config.url,
                    port: config.port,
                    credentials: match (config.username, config.password) {
                        (Some(u), Some(p)) => Some((u, p)),
                        _ => None,
                    },
                    keep_alive: Duration::from_secs(u64::from(config.keep_alive_secs)),
                    meshtastic_channel: config.meshtastic_channel,
                })
                .collect::<Vec<_>>();

            let mut builder =
                MessageHandlerBuilder::new().with_dns(dns).with_mqtt_configs(mqtt_configs);

            if let Some(ref tz_str) = timezone {
                match parse_timezone(tz_str) {
                    Ok(parsed_tz) => {
                        builder = builder.with_timezone(parsed_tz);
                    }
                    Err(err) => {
                        error!("{err}");
                        let napi_err = napi::Error::from_reason(err);
                        tsfn.call(Ok(Err(napi_err)), ThreadsafeFunctionCallMode::Blocking);
                        return;
                    }
                }
            }

            let mut handler = builder.await;
            let init_status = serde_json::json!({
                "status": "initialized"
            });
            tsfn.call(Ok(Ok(init_status)), ThreadsafeFunctionCallMode::Blocking);

            cancel_token
                .run_until_cancelled(async move {
                    loop {
                        match handler.next_event().await {
                            Ok(event) => handle_event(&handler, event, &node_infos, &tsfn),
                            Err(err) => {
                                error!("{err}");
                                let napi_err = napi::Error::from_reason(err.to_string());
                                tsfn.call(Ok(Err(napi_err)), ThreadsafeFunctionCallMode::Blocking);
                            }
                        }
                    }
                })
                .await;
        });

        Ok(())
    }

    #[napi]
    pub fn get_node_info(&self, mac_address: String) -> Option<NodeInfo> {
        let mac = MacAddress::try_from(mac_address.as_str()).ok()?;
        self.node_infos.lock().ok()?.get(&mac).cloned()
    }

    #[napi]
    pub fn stop(&mut self) {
        self.cancel_token.cancel();
    }
}

fn event_mac_address(event: &EventRs) -> Option<MacAddress> {
    match event {
        EventRs::CellularLog(cell_log) => Some(cell_log.mac_address()),
        EventRs::MeshtasticLog(msh_log, _) => Some(msh_log.host_info.mac_address),
        EventRs::SiPunches(punches) | EventRs::SiPunchesMeshtastic(punches, _) => {
            punches.first().map(|p| p.host_info.mac_address)
        }
        EventRs::NodeInfos(_) | EventRs::SiPunch(_) | EventRs::DeviceEvent { .. } => None,
    }
}

fn process_event(
    lookup_node: impl Fn(MacAddress) -> Option<yaroc_receiver::state::NodeInfo>,
    event: EventRs,
    node_infos: &Mutex<HashMap<MacAddress, NodeInfo>>,
) -> Vec<YarocEvent> {
    let updated_mac = event_mac_address(&event);
    let is_node_infos = matches!(event, EventRs::NodeInfos(_));
    let js_event = MqttClient::convert_event(event);
    let mut events = Vec::new();

    if let Ok(mut guard) = node_infos.lock() {
        if is_node_infos {
            let mut timed_out = Vec::new();
            for (&mac, entry) in guard.iter_mut() {
                if let Some(node) = lookup_node(mac) {
                    let was_connected = entry.signal_strength != SignalStrength::Disconnected;
                    let updated = to_js_node_info(node);
                    if mac.is_meshtastic()
                        && was_connected
                        && updated.signal_strength == SignalStrength::Disconnected
                    {
                        timed_out.push((mac.to_string(), updated.name.clone()));
                    }
                    *entry = updated;
                }
            }
            timed_out.sort_by(|a, b| a.0.cmp(&b.0));
            for (mac_address, name) in timed_out {
                events.push(YarocEvent::MeshtasticLog(MeshtasticLogPayload {
                    mac_address,
                    text: format!("{name} timed out"),
                    signal_strength: SignalStrength::Disconnected,
                    channel: None,
                    gateway_id: None,
                }));
            }
        } else if let Some(mac) = updated_mac
            && let Some(node) = lookup_node(mac)
        {
            guard.insert(mac, to_js_node_info(node));
        }
    }

    if let Some(js_event) = js_event {
        events.push(js_event);
    }

    events
}

fn handle_event(
    handler: &MessageHandler,
    event: EventRs,
    node_infos: &Mutex<HashMap<MacAddress, NodeInfo>>,
    tsfn: &ThreadsafeFunction<Result<serde_json::Value>, (), serde_json::Value>,
) {
    for js_event in process_event(|mac| handler.node_info(mac), event, node_infos) {
        match serde_json::to_value(&js_event) {
            Ok(js_val) => {
                // TODO: emit Vec<SiPunchLog> as multiple events
                tsfn.call(Ok(Ok(js_val)), ThreadsafeFunctionCallMode::Blocking);
            }
            Err(err) => error!("Failed to serialize YarocEvent: {err}"),
        }
    }
}

fn to_js_punch(punch: &SiPunchRs) -> SiPunch {
    SiPunch {
        card: punch.card,
        code: u32::from(punch.code),
        time: punch.time.to_rfc3339(),
        mode: u32::from(punch.mode),
    }
}

fn to_js_punch_log(log: yaroc_receiver::logs::SiPunchLog) -> SiPunchLog {
    let rssi_dbm = log.rssi_snr.as_ref().map(|r| i32::from(r.rssi_dbm));
    let snr = log.rssi_snr.as_ref().map(|r| f64::from(r.snr));
    let hop_count = log.rssi_snr.as_ref().map(|r| u32::from(r.hop_count));

    SiPunchLog {
        punch: to_js_punch(&log.punch),
        latency_ms: log.latency.num_milliseconds() as f64,
        host_info: HostInfo {
            name: log.host_info.name,
            mac_address: log.host_info.mac_address.to_string(),
        },
        rssi_dbm,
        snr,
        hop_count,
    }
}

fn to_js_node_info(node: yaroc_receiver::state::NodeInfo) -> NodeInfo {
    let network_type = NetworkType::from_signal_info(&node.signal_info);
    let cpu_temperature = node
        .cpu_temperature
        .filter(|t| t.is_finite())
        .map(|t| (f64::from(t) * 10.0).round() / 10.0 + 0.0);
    NodeInfo {
        name: node.name,
        signal_strength: node.signal_info.signal_strength().into(),
        network_type,
        battery_percentage: node.battery_percentage.map(u32::from),
        cpu_temperature,
        codes: node.codes,
        last_update: node.last_update.map(|t| t.to_rfc3339()),
        last_punch: node.last_punch.map(|t| t.to_rfc3339()),
    }
}

fn parse_timezone(tz: &str) -> std::result::Result<FixedOffset, String> {
    if tz == "UTC" || tz == "GMT" {
        return Ok(FixedOffset::east_opt(0).unwrap());
    }

    // Try parsing ISO 8601 offset format: +HH:MM or -HH:MM
    let chars: Vec<char> = tz.chars().collect();
    if chars.len() == 6
        && (chars[0] == '+' || chars[0] == '-')
        && chars[3] == ':'
        && let (Ok(hours), Ok(minutes)) = (
            chars[1..3].iter().collect::<String>().parse::<i32>(),
            chars[4..6].iter().collect::<String>().parse::<i32>(),
        )
        && (0..24).contains(&hours)
        && (0..60).contains(&minutes)
    {
        let offset_secs = hours * 3600 + minutes * 60;
        return if chars[0] == '+' {
            FixedOffset::east_opt(offset_secs).ok_or_else(|| "Offset out of bounds".to_string())
        } else {
            FixedOffset::west_opt(offset_secs).ok_or_else(|| "Offset out of bounds".to_string())
        };
    }

    // Try parsing as integer seconds offset (e.g. 7200 for UTC+2)
    if let Ok(offset_secs) = tz.parse::<i32>() {
        return if offset_secs >= 0 {
            FixedOffset::east_opt(offset_secs).ok_or_else(|| "Offset out of bounds".to_owned())
        } else {
            FixedOffset::west_opt(-offset_secs).ok_or_else(|| "Offset out of bounds".to_owned())
        };
    }

    Err(format!(
        "Invalid timezone offset format: '{tz}'. Supported formats are '+HH:MM', '-HH:MM', '+HHMM', '-HHMM', 'UTC' and 'GMT'."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    use yaroc_common::status::{CellSignalInfo, MiniCallHome};
    use yaroc_receiver::logs::{MiniCallHomeLog, SiPunchLog as SiPunchLogRs};
    use yaroc_receiver::state::NodeInfo as NodeInfoRs;
    use yaroc_receiver::system_info::HostInfo as HostInfoRs;

    #[test]
    fn test_parse_timezone() {
        assert_eq!(
            parse_timezone("UTC").unwrap(),
            FixedOffset::east_opt(0).unwrap()
        );
        assert_eq!(
            parse_timezone("GMT").unwrap(),
            FixedOffset::east_opt(0).unwrap()
        );
        assert_eq!(
            parse_timezone("+02:00").unwrap(),
            FixedOffset::east_opt(7200).unwrap()
        );
        assert_eq!(
            parse_timezone("-05:30").unwrap(),
            FixedOffset::west_opt(19800).unwrap()
        );
        assert_eq!(
            parse_timezone("3600").unwrap(),
            FixedOffset::east_opt(3600).unwrap()
        );
        assert_eq!(
            parse_timezone("-7200").unwrap(),
            FixedOffset::west_opt(7200).unwrap()
        );
        assert!(parse_timezone("Invalid").is_err());
        assert!(parse_timezone("+2:00").is_err());
        assert!(parse_timezone("+02:0").is_err());
    }

    #[test]
    fn test_convert_event_cellular_log() {
        let host_info = HostInfoRs {
            name: "TestNode".to_string(),
            mac_address: MacAddress::try_from("1234567890ab").unwrap(),
        };

        // Case 1: MCH CellularLog
        let mch = MiniCallHome {
            signal_info: Some(CellSignalInfo {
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
        let js_event = MqttClient::convert_event(event).unwrap();

        if let YarocEvent::CellularLog(payload) = js_event {
            assert_eq!(payload.mac_address, "1234567890ab");
            assert_eq!(payload.signal_strength, Some(SignalStrength::Good));
            assert_eq!(payload.network_type, Some(NetworkType::Lte));
            assert_eq!(payload.rsrp_dbm, Some(-85));
            assert_eq!(payload.snr, Some(12.0));
            assert_eq!(payload.battery_percentage, Some(88));
        } else {
            panic!("Expected CellularLog event");
        }

        // Case 2: Disconnected CellularLog emits SignalStrength::Disconnected and omits optional metrics
        let cell_log_disconnected = CellularLogMessage::Disconnected {
            host_info: host_info.clone(),
            client: "test_client".to_string(),
        };
        let js_event_disc =
            MqttClient::convert_event(EventRs::CellularLog(cell_log_disconnected)).unwrap();
        let disc_json = serde_json::to_value(&js_event_disc).unwrap();
        let disc_obj = disc_json["payload"].as_object().unwrap();
        assert_eq!(disc_obj["macAddress"], serde_json::json!("1234567890ab"));
        assert_eq!(
            disc_obj["text"],
            serde_json::json!("TestNode disconnected client: test_client")
        );
        assert_eq!(disc_obj["signalStrength"], serde_json::json!(0));
        assert!(!disc_obj.contains_key("networkType"));
        assert!(!disc_obj.contains_key("rsrpDbm"));
        assert!(!disc_obj.contains_key("snr"));
        assert!(!disc_obj.contains_key("batteryPercentage"));

        // Case 3: DeviceEvent remains suppressed from CellularLog
        let dev_event = CellularLogMessage::DeviceEvent {
            host_info,
            device_port: "/dev/ttyUSB0".to_string(),
            added: true,
        };
        assert!(MqttClient::convert_event(EventRs::CellularLog(dev_event)).is_none());
    }

    #[test]
    fn test_convert_event_node_infos() {
        use yaroc_receiver::meshtastic::RssiSnr;

        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let js_event = MqttClient::convert_event(EventRs::NodeInfos(vec![
            NodeInfoRs {
                name: "cell01".to_string(),
                signal_info: SignalInfo::Cell(CellSignalInfo {
                    network_type: CellNetworkTypeRs::Lte,
                    rsrp_dbm: -85,
                    snr_cb: 150,
                    cellid: None,
                }),
                battery_percentage: Some(88),
                cpu_temperature: Some(47.2),
                codes: vec![31],
                last_update: Some(ts),
                last_punch: None,
            },
            NodeInfoRs {
                name: "msh01".to_string(),
                signal_info: SignalInfo::Meshtastic(RssiSnr::new(-110, -2.5, 1).unwrap()),
                battery_percentage: Some(75),
                cpu_temperature: None,
                codes: vec![],
                last_update: Some(ts),
                last_punch: None,
            },
            NodeInfoRs {
                name: "disc01".to_string(),
                signal_info: SignalInfo::Unknown,
                battery_percentage: None,
                cpu_temperature: None,
                codes: vec![],
                last_update: None,
                last_punch: None,
            },
        ]))
        .unwrap();

        let json = serde_json::to_value(&js_event).unwrap();
        assert_eq!(json["payload"][0]["signalStrength"], serde_json::json!(4));
        assert_eq!(json["payload"][0]["networkType"], serde_json::json!("Lte"));
        assert_eq!(
            json["payload"][0]["cpuTemperature"],
            serde_json::json!(47.2)
        );
        assert_eq!(json["payload"][1]["signalStrength"], serde_json::json!(3));
        assert_eq!(json["payload"][1]["networkType"], serde_json::json!("LoRa"));
        assert_eq!(json["payload"][2]["signalStrength"], serde_json::json!(0));
        let disc_obj = json["payload"][2].as_object().unwrap();
        assert!(!disc_obj.contains_key("networkType"));
        assert!(!disc_obj.contains_key("cpuTemperature"));
        assert!(!disc_obj.contains_key("batteryPercentage"));

        assert_eq!(NetworkType::from_cell(CellNetworkTypeRs::Unknown), None);
        assert_eq!(
            NetworkType::from_signal_info(&SignalInfo::MeshtasticOverWire),
            None
        );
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
        assert_eq!(
            serde_json::to_value(NetworkType::LoRa).unwrap(),
            serde_json::json!("LoRa")
        );
    }

    #[test]
    fn test_cellular_log_omits_unset_optional_fields() {
        let host_info = HostInfoRs {
            name: "TestNode".to_string(),
            mac_address: MacAddress::try_from("1234567890ab").unwrap(),
        };
        let js_event = MqttClient::convert_event(EventRs::CellularLog(CellularLogMessage::MCH(
            MiniCallHomeLog {
                mini_call_home: MiniCallHome::default(),
                host_info,
                latency: chrono::Duration::zero(),
            },
        )))
        .unwrap();

        let json = serde_json::to_value(&js_event).unwrap();
        let payload = json["payload"].as_object().unwrap();
        assert!(!payload.contains_key("signalStrength"));
        assert!(!payload.contains_key("networkType"));
        assert!(!payload.contains_key("rsrpDbm"));
        assert!(!payload.contains_key("snr"));
        assert!(!payload.contains_key("batteryPercentage"));
    }

    #[test]
    fn test_si_punch_log_omits_unset_optional_fields() {
        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let js_event = MqttClient::convert_event(EventRs::SiPunches(vec![SiPunchLogRs {
            punch: SiPunchRs::new_send_last_record(1715004, 31, ts, 2),
            latency: chrono::Duration::milliseconds(250),
            host_info: HostInfoRs {
                name: "spe01".to_string(),
                mac_address: MacAddress::try_from("1234567890ab").unwrap(),
            },
            rssi_snr: None,
        }]))
        .unwrap();

        let json = serde_json::to_value(&js_event).unwrap();
        let payload = json["payload"][0].as_object().unwrap();
        assert!(!payload.contains_key("rssiDbm"));
        assert!(!payload.contains_key("snr"));
        assert!(!payload.contains_key("hopCount"));
    }

    #[test]
    fn test_convert_event_meshtastic_log() {
        use meshtastic::protobufs::ServiceEnvelope;
        use yaroc_receiver::meshtastic::{MeshtasticLog, MshMetrics, RssiSnr};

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

        let js_event = MqttClient::convert_event(EventRs::MeshtasticLog(
            msh_log.clone(),
            Box::new(envelope.clone()),
        ))
        .unwrap();
        let YarocEvent::MeshtasticLog(payload) = js_event else {
            panic!("Expected MeshtasticLog event");
        };
        assert_eq!(payload.mac_address, "deadbeef");
        assert_eq!(payload.signal_strength, SignalStrength::Excellent);
        assert_eq!(payload.channel.as_deref(), Some("LongFast"));
        assert_eq!(payload.gateway_id.as_deref(), Some("!11223344"));

        let lora_log = MeshtasticLog {
            rssi_snr: Some(RssiSnr::new(-110, -2.5, 1).unwrap()),
            ..msh_log
        };
        let lora_event =
            MqttClient::convert_event(EventRs::MeshtasticLog(lora_log, Box::new(envelope)))
                .unwrap();
        let YarocEvent::MeshtasticLog(lora_payload) = lora_event else {
            panic!("Expected MeshtasticLog event");
        };
        assert_eq!(lora_payload.signal_strength, SignalStrength::Good);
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
        let mut fleet = FleetState::new(
            vec![("spe01".to_string(), mac)],
            Duration::from_secs(60),
            Duration::from_secs(600),
        );
        let client = MqttClient::new(vec![], vec![], None);
        assert!(client.get_node_info("1234567890ab".to_string()).is_none());
        assert!(client.get_node_info("invalid".to_string()).is_none());

        // 1. MiniCallHome updates node info immediately
        let mch_event = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac,
                Local::now(),
                encode_mch_status(-85, 150, 47.2),
            ))
            .unwrap()
            .unwrap();
        let js_events = process_event(|m| fleet.node_info(m), mch_event, &client.node_infos);
        assert!(matches!(js_events.as_slice(), [YarocEvent::CellularLog(_)]));

        let node = client.get_node_info("1234567890ab".to_string()).unwrap();
        assert_eq!(node.name, "spe01");
        assert_eq!(node.signal_strength, SignalStrength::Excellent);
        assert_eq!(node.network_type, Some(NetworkType::Lte));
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
        let js_punch_events =
            process_event(|m| fleet.node_info(m), punch_event, &client.node_infos);
        assert!(matches!(
            js_punch_events.as_slice(),
            [YarocEvent::SiPunches(_)]
        ));

        let node = client.get_node_info("1234567890ab".to_string()).unwrap();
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
        let js_disc_events = process_event(|m| fleet.node_info(m), disc_event, &client.node_infos);
        assert_eq!(js_disc_events.len(), 1);
        let YarocEvent::CellularLog(disc_payload) = &js_disc_events[0] else {
            panic!("Expected CellularLog on disconnect");
        };
        assert_eq!(
            disc_payload.signal_strength,
            Some(SignalStrength::Disconnected)
        );
        assert_eq!(disc_payload.network_type, None);

        let node = client.get_node_info("1234567890ab".to_string()).unwrap();
        assert_eq!(node.signal_strength, SignalStrength::Disconnected);
        assert_eq!(node.network_type, None);

        // 4. NodeInfos snapshot refreshes cached entries (e.g. after timeout)
        fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac,
                Local::now(),
                encode_mch_status(-85, 150, 50.5),
            ))
            .unwrap();
        process_event(
            |m| fleet.node_info(m),
            EventRs::NodeInfos(fleet.node_infos()),
            &client.node_infos,
        );
        let node = client.get_node_info("1234567890ab".to_string()).unwrap();
        assert_eq!(node.signal_strength, SignalStrength::Excellent);
        assert_eq!(node.cpu_temperature, Some(50.5));
    }

    #[tokio::test]
    async fn test_process_event_distinguishes_duplicate_node_names_by_mac() {
        use chrono::Local;
        use yaroc_receiver::mqtt::Message as MqttMessage;
        use yaroc_receiver::state::FleetState;

        let mac1 = MacAddress::try_from("111111111111").unwrap();
        let mac2 = MacAddress::try_from("222222222222").unwrap();
        let mut fleet = FleetState::new(vec![], Duration::from_secs(60), Duration::from_secs(600));
        let client = MqttClient::new(vec![], vec![], None);

        // Two unmapped MACs both resolve to "Unknown"
        let event1 = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac1,
                Local::now(),
                encode_mch_status(-85, 150, 41.0),
            ))
            .unwrap()
            .unwrap();
        process_event(|m| fleet.node_info(m), event1, &client.node_infos);

        let event2 = fleet
            .process_mqtt_message(MqttMessage::CellularStatus(
                mac2,
                Local::now(),
                encode_mch_status(-125, -50, 52.0),
            ))
            .unwrap()
            .unwrap();
        process_event(|m| fleet.node_info(m), event2, &client.node_infos);

        let node1 = client.get_node_info("111111111111".to_string()).unwrap();
        assert_eq!(node1.name, "Unknown");
        assert_eq!(node1.cpu_temperature, Some(41.0));
        assert_eq!(node1.signal_strength, SignalStrength::Excellent);

        let node2 = client.get_node_info("222222222222".to_string()).unwrap();
        assert_eq!(node2.name, "Unknown");
        assert_eq!(node2.cpu_temperature, Some(52.0));
        assert_eq!(node2.signal_strength, SignalStrength::Weak);
    }

    #[test]
    fn test_meshtastic_timeout_emits_disconnected_meshtastic_log_once() {
        use meshtastic::protobufs::ServiceEnvelope;
        use yaroc_receiver::meshtastic::{MeshtasticLog, MshMetrics, RssiSnr};

        let mac = MacAddress::Meshtastic(0xdead_beef);
        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let client = MqttClient::new(vec![], vec![], None);

        let connected_node = || NodeInfoRs {
            name: "msh01".to_string(),
            signal_info: SignalInfo::Meshtastic(RssiSnr::new(-100, 2.0, 0).unwrap()),
            battery_percentage: Some(80),
            cpu_temperature: None,
            codes: vec![],
            last_update: Some(ts),
            last_punch: None,
        };
        let disconnected_node = || NodeInfoRs {
            signal_info: SignalInfo::Unknown,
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
            rssi_snr: Some(RssiSnr::new(-100, 2.0, 0).unwrap()),
            timestamp: ts,
            latency: chrono::Duration::zero(),
        };
        let envelope = ServiceEnvelope {
            channel_id: "LongFast".to_string(),
            gateway_id: "!11223344".to_string(),
            packet: None,
        };
        let initial = process_event(
            |_| Some(connected_node()),
            EventRs::MeshtasticLog(msh_log, Box::new(envelope)),
            &client.node_infos,
        );
        assert!(matches!(initial.as_slice(), [YarocEvent::MeshtasticLog(_)]));

        // 2. Timeout triggers NodeInfos -> emits MeshtasticLog(Disconnected) + NodeInfos
        let timeout_events = process_event(
            |_| Some(disconnected_node()),
            EventRs::NodeInfos(vec![disconnected_node()]),
            &client.node_infos,
        );
        assert_eq!(timeout_events.len(), 2);
        let YarocEvent::MeshtasticLog(timeout_log) = &timeout_events[0] else {
            panic!("Expected MeshtasticLog before NodeInfos on timeout");
        };
        assert_eq!(timeout_log.mac_address, "deadbeef");
        assert_eq!(timeout_log.text, "msh01 timed out");
        assert_eq!(timeout_log.signal_strength, SignalStrength::Disconnected);
        assert_eq!(timeout_log.channel, None);
        assert_eq!(timeout_log.gateway_id, None);
        let timeout_json = serde_json::to_value(&timeout_events[0]).unwrap();
        let timeout_obj = timeout_json["payload"].as_object().unwrap();
        assert!(!timeout_obj.contains_key("channel"));
        assert!(!timeout_obj.contains_key("gatewayId"));
        assert!(matches!(timeout_events[1], YarocEvent::NodeInfos(_)));

        // 3. Subsequent periodic NodeInfos while still disconnected does NOT re-emit MeshtasticLog
        let repeat_events = process_event(
            |_| Some(disconnected_node()),
            EventRs::NodeInfos(vec![disconnected_node()]),
            &client.node_infos,
        );
        assert!(matches!(
            repeat_events.as_slice(),
            [YarocEvent::NodeInfos(_)]
        ));
    }
}
