use napi_derive::napi;
use serde::{Deserialize, Serialize};
use yaroc_common::punch::{SiPunch as SiPunchRs, SiPunchMode as SiPunchModeRs};
use yaroc_receiver::logs::SiPunchLog as SiPunchLogRs;

use crate::status::{HostInfo, LoraSignalInfo};

/// Operating mode of a SportIdent station.
#[napi(string_enum)]
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub enum SiPunchMode {
    Unknown,
    SiacSpecial,
    Control,
    Start,
    Finish,
    Readout,
    ClearOld,
    Clear,
    Check,
    Printout,
    StartTrig,
    FinishTrig,
    BcControl,
    BcStart,
    BcFinish,
    BcReadout,
}

impl From<SiPunchModeRs> for SiPunchMode {
    fn from(mode: SiPunchModeRs) -> Self {
        match mode {
            SiPunchModeRs::Unknown => Self::Unknown,
            SiPunchModeRs::SiacSpecial => Self::SiacSpecial,
            SiPunchModeRs::Control => Self::Control,
            SiPunchModeRs::Start => Self::Start,
            SiPunchModeRs::Finish => Self::Finish,
            SiPunchModeRs::Readout => Self::Readout,
            SiPunchModeRs::ClearOld => Self::ClearOld,
            SiPunchModeRs::Clear => Self::Clear,
            SiPunchModeRs::Check => Self::Check,
            SiPunchModeRs::Printout => Self::Printout,
            SiPunchModeRs::StartTrig => Self::StartTrig,
            SiPunchModeRs::FinishTrig => Self::FinishTrig,
            SiPunchModeRs::BcControl => Self::BcControl,
            SiPunchModeRs::BcStart => Self::BcStart,
            SiPunchModeRs::BcFinish => Self::BcFinish,
            SiPunchModeRs::BcReadout => Self::BcReadout,
        }
    }
}

/// A single SportIdent punch record.
#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SiPunch {
    pub card: u32,
    pub code: u32,
    /// Punch timestamp formatted as RFC 3339.
    pub time: String,
    pub mode: SiPunchMode,
}

impl From<&SiPunchRs> for SiPunch {
    fn from(punch: &SiPunchRs) -> Self {
        Self {
            card: punch.card,
            code: u32::from(punch.code),
            time: punch.time.to_rfc3339(),
            mode: SiPunchMode::from(punch.mode),
        }
    }
}

/// A SportIdent punch paired with receiving host metadata and delivery latency.
#[napi(object)]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SiPunchLog {
    pub punch: SiPunch,
    pub latency_ms: f64,
    pub host_info: HostInfo,
    /// LoRa signal metrics when the punch arrived over Meshtastic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_info: Option<LoraSignalInfo>,
}

impl From<SiPunchLogRs> for SiPunchLog {
    fn from(log: SiPunchLogRs) -> Self {
        Self {
            punch: SiPunch::from(&log.punch),
            latency_ms: log.latency.num_milliseconds() as f64,
            host_info: HostInfo::from(log.host_info),
            signal_info: log.rssi_snr.as_ref().map(LoraSignalInfo::from),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yaroc_receiver::meshtastic::LoraSignalInfo as LoraSignalInfoRs;
    use yaroc_receiver::system_info::{HostInfo as HostInfoRs, MacAddress};

    #[test]
    fn test_si_punch_mode_conversions_and_serialization() {
        for (rs_mode, expected_str) in [
            (SiPunchModeRs::Unknown, "Unknown"),
            (SiPunchModeRs::SiacSpecial, "SiacSpecial"),
            (SiPunchModeRs::Control, "Control"),
            (SiPunchModeRs::Start, "Start"),
            (SiPunchModeRs::Finish, "Finish"),
            (SiPunchModeRs::Readout, "Readout"),
            (SiPunchModeRs::ClearOld, "ClearOld"),
            (SiPunchModeRs::Clear, "Clear"),
            (SiPunchModeRs::Check, "Check"),
            (SiPunchModeRs::Printout, "Printout"),
            (SiPunchModeRs::StartTrig, "StartTrig"),
            (SiPunchModeRs::FinishTrig, "FinishTrig"),
            (SiPunchModeRs::BcControl, "BcControl"),
            (SiPunchModeRs::BcStart, "BcStart"),
            (SiPunchModeRs::BcFinish, "BcFinish"),
            (SiPunchModeRs::BcReadout, "BcReadout"),
        ] {
            let mode = SiPunchMode::from(rs_mode);
            assert_eq!(
                serde_json::to_value(mode).unwrap(),
                serde_json::json!(expected_str)
            );
        }
    }

    #[test]
    fn test_si_punch_log_omits_unset_and_serializes_populated_radio_metrics() {
        let ts = chrono::DateTime::parse_from_rfc3339("2026-06-19T10:00:00+02:00").unwrap();
        let host_info = HostInfoRs::new("spe01", MacAddress::default());
        let punch = SiPunchRs::new_send_last_record(1715004, 31, ts, SiPunchModeRs::Control);

        let without_radio = SiPunchLog::from(SiPunchLogRs {
            punch: punch.clone(),
            latency: chrono::Duration::milliseconds(250),
            host_info: host_info.clone(),
            rssi_snr: None,
        });
        let omitted_json = serde_json::to_value(&without_radio).unwrap();
        let omitted_obj = omitted_json.as_object().unwrap();
        assert!(!omitted_obj.contains_key("signalInfo"));

        let with_radio = SiPunchLog::from(SiPunchLogRs {
            punch,
            latency: chrono::Duration::milliseconds(250),
            host_info,
            rssi_snr: Some(LoraSignalInfoRs::new(-108, -2.5, 2).unwrap()),
        });
        let radio_json = serde_json::to_value(&with_radio).unwrap();
        assert_eq!(
            radio_json["signalInfo"],
            serde_json::json!({
                "signalStrength": 3,
                "rssiDbm": -108,
                "snr": -2.5,
                "hopCount": 2
            })
        );
        assert_eq!(radio_json["hostInfo"]["name"], serde_json::json!("spe01"));
        assert_eq!(radio_json["punch"]["mode"], serde_json::json!("Control"));
    }
}
