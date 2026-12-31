use std::fmt;

use chrono::{Duration, prelude::*};
use pyo3::prelude::*;
use yaroc_common::punch::{RawPunch, SiPunch as SiPunchRs, SiPunchMode};
use yaroc_receiver::logs::SiPunchLog as SiPunchLogRs;
use yaroc_receiver::meshtastic::LoraSignalInfo;

use crate::status::HostInfo;

#[derive(Debug, Clone, PartialEq)]
#[pyclass(module = "yaroc.rs", frozen, eq, get_all, from_py_object)]
pub struct SiPunch {
    pub card: u32,
    pub code: u16,
    pub time: DateTime<Local>,
    mode: u8,
    pub raw: RawPunch,
}

impl From<SiPunchRs> for SiPunch {
    fn from(punch: SiPunchRs) -> Self {
        Self {
            card: punch.card,
            code: punch.code,
            time: punch.time.into(),
            mode: u8::from(punch.mode),
            raw: punch.raw,
        }
    }
}

#[pymethods]
impl SiPunch {
    #[staticmethod]
    pub fn new(card: u32, code: u16, time: DateTime<Local>, mode: u8) -> Self {
        SiPunchRs::new_send_last_record(card, code, time.into(), SiPunchMode::from(mode)).into()
    }

    #[staticmethod]
    pub fn from_raw(raw: &[u8], now: DateTime<Local>) -> Option<Self> {
        let (punch, _rest) = SiPunchRs::from_bytes(raw, now.date_naive(), now.offset())?;
        Some(punch.into())
    }
}

#[pyclass(module = "yaroc.rs", frozen, str, from_py_object)]
#[derive(Clone)]
pub struct SiPunchLog {
    #[pyo3(get)]
    pub punch: SiPunch,
    #[pyo3(get)]
    pub latency: Duration,
    #[pyo3(get)]
    pub host_info: HostInfo,
    rssi_snr: Option<LoraSignalInfo>,
}

impl From<SiPunchLogRs> for SiPunchLog {
    fn from(punch_log: SiPunchLogRs) -> Self {
        Self {
            punch: punch_log.punch.into(),
            latency: punch_log.latency,
            host_info: punch_log.host_info.into(),
            rssi_snr: punch_log.rssi_snr,
        }
    }
}

#[pymethods]
impl SiPunchLog {
    #[staticmethod]
    pub fn new(punch: SiPunch, host_info: &HostInfo, now: DateTime<Local>) -> Self {
        Self {
            latency: now - punch.time,
            punch,
            host_info: host_info.clone(),
            rssi_snr: None,
        }
    }

    pub fn is_meshtastic(&self) -> bool {
        self.host_info.mac_address().is_meshtastic()
    }
}

impl fmt::Display for SiPunchLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} punched {} ",
            self.host_info.name(),
            self.punch.card,
            self.punch.code
        )?;
        write!(f, "at {}", self.punch.time.format("%H:%M:%S.%3f"))?;
        if let Some(rssi_snr) = &self.rssi_snr {
            write!(
                f,
                ", {}dBm {:.2}SNR ({} hops)",
                rssi_snr.rssi_dbm, rssi_snr.snr, rssi_snr.hop_count
            )?;
        }
        let millis = self.latency.num_milliseconds() as f64 / 1000.0;
        write!(f, ", latency {millis:4.2}s")
    }
}

#[cfg(test)]
mod test_punch {
    use super::*;
    use yaroc_receiver::system_info::{HostInfo, MacAddress};

    #[test]
    fn test_display() {
        let naive = NaiveDate::from_ymd_opt(2023, 11, 23)
            .unwrap()
            .and_hms_milli_opt(10, 0, 3, 793)
            .unwrap();
        let time: DateTime<Local> = naive.and_local_timezone(Local).unwrap();
        let host_info = HostInfo::new("ROC1", MacAddress::Full(0x123456789012));
        let log = SiPunchLog::new(
            SiPunch::new(46283, 47, time, 1),
            &host_info.into(),
            time + Duration::milliseconds(2831),
        );

        assert_eq!(
            format!("{log}"),
            "ROC1 46283 punched 47 at 10:00:03.793, latency 2.83s"
        );
    }
}
