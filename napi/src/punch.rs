use napi_derive::napi;
use serde::{Deserialize, Serialize};
use yaroc_common::punch::SiPunch as SiPunchRs;
use yaroc_receiver::logs::SiPunchLog as SiPunchLogRs;

use crate::status::HostInfo;

#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SiPunch {
    pub card: u32,
    pub code: u32,
    pub time: String,
    pub mode: u32,
}

impl From<&SiPunchRs> for SiPunch {
    fn from(punch: &SiPunchRs) -> Self {
        Self {
            card: punch.card,
            code: u32::from(punch.code),
            time: punch.time.to_rfc3339(),
            mode: u32::from(punch.mode),
        }
    }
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

impl From<SiPunchLogRs> for SiPunchLog {
    fn from(log: SiPunchLogRs) -> Self {
        let rssi_dbm = log.rssi_snr.as_ref().map(|r| i32::from(r.rssi_dbm));
        let snr = log.rssi_snr.as_ref().map(|r| f64::from(r.snr));
        let hop_count = log.rssi_snr.as_ref().map(|r| u32::from(r.hop_count));

        Self {
            punch: SiPunch::from(&log.punch),
            latency_ms: log.latency.num_milliseconds() as f64,
            host_info: HostInfo::from(log.host_info),
            rssi_dbm,
            snr,
            hop_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yaroc_receiver::logs::SiPunchLog as SiPunchLogRs;
    use yaroc_receiver::meshtastic::RssiSnr;
    use yaroc_receiver::system_info::{HostInfo as HostInfoRs, MacAddress};

    #[test]
    fn test_si_punch_log_omits_unset_and_serializes_populated_radio_metrics() {
        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let host_info = HostInfoRs {
            name: "spe01".to_string(),
            mac_address: MacAddress::try_from("1234567890ab").unwrap(),
        };
        let punch = SiPunchRs::new_send_last_record(1715004, 31, ts, 2);

        let without_radio = SiPunchLog::from(SiPunchLogRs {
            punch: punch.clone(),
            latency: chrono::Duration::milliseconds(250),
            host_info: host_info.clone(),
            rssi_snr: None,
        });
        let omitted_json = serde_json::to_value(&without_radio).unwrap();
        let omitted_obj = omitted_json.as_object().unwrap();
        assert!(!omitted_obj.contains_key("rssiDbm"));
        assert!(!omitted_obj.contains_key("snr"));
        assert!(!omitted_obj.contains_key("hopCount"));

        let with_radio = SiPunchLog::from(SiPunchLogRs {
            punch,
            latency: chrono::Duration::milliseconds(250),
            host_info,
            rssi_snr: Some(RssiSnr::new(-108, -2.5, 2).unwrap()),
        });
        let radio_json = serde_json::to_value(&with_radio).unwrap();
        assert_eq!(radio_json["rssiDbm"], serde_json::json!(-108));
        assert_eq!(radio_json["snr"], serde_json::json!(-2.5));
        assert_eq!(radio_json["hopCount"], serde_json::json!(2));
        assert_eq!(radio_json["hostInfo"]["name"], serde_json::json!("spe01"));
    }
}
