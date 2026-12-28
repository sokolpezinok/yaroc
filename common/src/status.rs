use chrono::prelude::*;
use embassy_sync::watch::Watch;
use femtopb::EnumValue;
#[cfg(feature = "std")]
use geoutils::Location;

use crate::RawMutex;
use crate::{
    error::Error,
    proto::{self, MiniCallHome as MiniCallHomeProto, Status, Timestamp, status},
};

pub trait Temp {
    fn cpu_temperature(&mut self) -> impl Future<Output = crate::Result<f32>>;
}

pub static TEMPERATURE: Watch<RawMutex, f32, 1> = Watch::new();

#[derive(Clone, Copy)]
pub struct BatteryInfo {
    pub mv: u16,
}
pub static BATTERY: Watch<RawMutex, BatteryInfo, 1> = Watch::new();
pub static SIGNAL_INFO: Watch<RawMutex, CellSignalInfo, 1> = Watch::new();

const OCV_MV: [u16; 11] = [
    4190, 4050, 3990, 3890, 3800, 3720, 3630, 3530, 3420, 3300, 3100,
];

/// Converts battery voltage in millivolts to percentage using Meshtastic's Li-Ion OCV table.
pub fn voltage_to_percent(mv: u16) -> u8 {
    if mv >= OCV_MV[0] {
        return 100;
    }

    for i in 0..10 {
        if mv >= OCV_MV[i + 1] {
            // Interpolate from start to end.
            let end = u32::from(OCV_MV[i]);
            let start = u32::from(OCV_MV[i + 1]);
            let percentage_start = (9 - i as u32) * 10;

            let p = percentage_start + (u32::from(mv) - start) * 10 / (end - start);
            return p as u8;
        }
    }
    0
}

/// Cell network type
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CellNetworkType {
    #[default]
    Unknown,
    // NB-IoT can be on 3 different extended coverage levels (ECL): 0, 1 and 2.
    // We encode it in this enum to save a few bytes.
    /// NB-IoT ECL 0
    NbIotEcl0,
    /// NB-IoT ECL 1
    NbIotEcl1,
    /// NB-IoT ECL 2
    NbIotEcl2,
    /// LTE-M
    LteM,
    /// UMTS
    Umts,
    /// LTE
    Lte,
    /// 5G NR
    Nr5g,
}

impl core::fmt::Display for CellNetworkType {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let label = match self {
            CellNetworkType::NbIotEcl0 => "NB-IoT ECL0",
            CellNetworkType::NbIotEcl1 => "NB-IoT ECL1",
            CellNetworkType::NbIotEcl2 => "NB-IoT ECL2",
            CellNetworkType::LteM => "LTE-M",
            CellNetworkType::Umts => "UMTS",
            CellNetworkType::Lte => "LTE",
            CellNetworkType::Nr5g => "5G",
            CellNetworkType::Unknown => "Unknown",
        };
        f.write_str(label)
    }
}

impl From<proto::CellNetworkType> for CellNetworkType {
    fn from(value: proto::CellNetworkType) -> Self {
        match value {
            proto::CellNetworkType::Lte => CellNetworkType::Lte,
            proto::CellNetworkType::Umts => CellNetworkType::Umts,
            proto::CellNetworkType::LteM => CellNetworkType::LteM,
            proto::CellNetworkType::NbIotEcl0 => CellNetworkType::NbIotEcl0,
            proto::CellNetworkType::NbIotEcl1 => CellNetworkType::NbIotEcl1,
            proto::CellNetworkType::NbIotEcl2 => CellNetworkType::NbIotEcl2,
            proto::CellNetworkType::Nr5g => CellNetworkType::Nr5g,
            _ => CellNetworkType::Unknown,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CellSignalInfo {
    pub network_type: CellNetworkType,
    /// RSRP in dBm
    pub rsrp_dbm: i16,
    /// SNR in centibells (instead of decibells)
    pub snr_cb: i16,
    /// Cell ID
    pub cellid: Option<u32>,
}

/// Signal strength of the cellular connection
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SignalStrength {
    /// Disconnected
    Disconnected = 0,
    /// Weak signal
    Weak = 1,
    /// Fair signal
    Fair = 2,
    /// Good signal
    Good = 3,
    /// Excellent signal
    Excellent = 4,
}

impl core::fmt::Display for SignalStrength {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let label = match self {
            SignalStrength::Disconnected => "Disconnected",
            SignalStrength::Weak => "Weak",
            SignalStrength::Fair => "Fair",
            SignalStrength::Good => "Good",
            SignalStrength::Excellent => "Excellent",
        };
        f.write_str(label)
    }
}

impl CellSignalInfo {
    /// Formats SNR in centibells into (sign, whole, fraction) parts.
    #[cfg(any(feature = "defmt", test))]
    fn format_snr(snr_cb: i16) -> (&'static str, u16, u16) {
        let sign = if snr_cb < 0 { "-" } else { "" };
        let abs = snr_cb.unsigned_abs();
        (sign, abs / 10, abs % 10)
    }

    /// Maps RSRP (dBm) and SNR (cB) against `[Fair, Good, Excellent]` thresholds,
    /// taking the lower tier of the two metrics.
    fn rsrp_snr_strength(&self, rsrp: [i16; 3], snr: [i16; 3]) -> SignalStrength {
        if self.rsrp_dbm >= rsrp[2] && self.snr_cb >= snr[2] {
            SignalStrength::Excellent
        } else if self.rsrp_dbm >= rsrp[1] && self.snr_cb >= snr[1] {
            SignalStrength::Good
        } else if self.rsrp_dbm >= rsrp[0] && self.snr_cb >= snr[0] {
            SignalStrength::Fair
        } else {
            SignalStrength::Weak
        }
    }

    /// Returns the signal strength based on the network type and signal quality
    pub fn signal_strength(&self) -> SignalStrength {
        match self.network_type {
            CellNetworkType::NbIotEcl0 => {
                if self.rsrp_dbm >= -100 && self.snr_cb >= 100 {
                    SignalStrength::Excellent
                } else {
                    SignalStrength::Good
                }
            }
            CellNetworkType::NbIotEcl1 => SignalStrength::Fair,
            CellNetworkType::NbIotEcl2 => SignalStrength::Weak,
            CellNetworkType::LteM => self.rsrp_snr_strength([-115, -105, -95], [-50, 0, 50]),
            // Android AOSP CarrierConfigManager.sDefaults (status-bar RSRP + RSSNR thresholds)
            CellNetworkType::Lte => self.rsrp_snr_strength([-118, -108, -98], [10, 50, 130]),
            // Android AOSP CarrierConfigManager.sDefaults (status-bar SS-RSRP + SS-SINR thresholds)
            CellNetworkType::Nr5g => self.rsrp_snr_strength([-90, -80, -65], [50, 150, 300]),
            CellNetworkType::Umts => {
                if self.rsrp_dbm >= -75 {
                    SignalStrength::Excellent
                } else if self.rsrp_dbm >= -85 {
                    SignalStrength::Good
                } else if self.rsrp_dbm >= -95 {
                    SignalStrength::Fair
                } else {
                    SignalStrength::Weak
                }
            }
            CellNetworkType::Unknown => SignalStrength::Weak,
        }
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for CellSignalInfo {
    fn format(&self, fmt: defmt::Formatter) {
        defmt::write!(fmt, "RSRP {}", self.rsrp_dbm);
        let (sign, whole, frac) = Self::format_snr(self.snr_cb);
        defmt::write!(fmt, " SNR {}{}.{}", sign, whole, frac);
        defmt::write!(fmt, " {}", defmt::Display2Format(&self.network_type));
        if let Some(cellid) = self.cellid {
            defmt::write!(fmt, ", cell {:X}", cellid);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub lat: f32,
    pub lon: f32,
    pub elevation: i32,
    pub timestamp: DateTime<FixedOffset>,
}

impl Position {
    pub fn new(lat: f32, lon: f32, timestamp: DateTime<FixedOffset>) -> Self {
        Self {
            lat,
            lon,
            elevation: 0,
            timestamp,
        }
    }

    #[cfg(feature = "std")]
    pub fn distance_m(&self, other: &Position) -> crate::Result<f64> {
        let me = Location::new(self.lat, self.lon);
        let other = Location::new(other.lat, other.lon);
        Ok(me.distance_to(&other).map_err(|_| Error::ValueError)?.meters())
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct MiniCallHome {
    pub signal_info: Option<CellSignalInfo>,
    pub batt_mv: Option<u16>,
    pub cpu_temperature: Option<f32>,
    pub cpu_freq: Option<u32>,
    pub timestamp: Option<DateTime<FixedOffset>>,
    pub totaldatarx: u64,
    pub totaldatatx: u64,
}

#[cfg(feature = "defmt")]
impl defmt::Format for MiniCallHome {
    fn format(&self, fmt: defmt::Formatter) {
        if let Some(ts) = self.timestamp {
            defmt::write!(
                fmt,
                "{:02}:{:02}:{:02}: ",
                ts.hour(),
                ts.minute(),
                ts.second()
            );
        }
        defmt::write!(fmt, "{}°C, ", self.cpu_temperature.unwrap_or_default());

        if let Some(signal_info) = self.signal_info {
            defmt::write!(fmt, "{}, ", signal_info);
        }

        if let Some(mv) = self.batt_mv {
            let batt_p = voltage_to_percent(mv);
            defmt::write!(fmt, "{}.{:02}V {}%", mv / 1000, (mv % 1000) / 10, batt_p);
        }
    }
}

impl MiniCallHome {
    pub fn new(timestamp: Option<DateTime<FixedOffset>>) -> Self {
        Self {
            timestamp,
            ..Default::default()
        }
    }

    pub fn batt_percents(&self) -> Option<u8> {
        self.batt_mv.map(voltage_to_percent)
    }

    pub fn set_signal_info(&mut self, signal_info: CellSignalInfo) {
        self.signal_info = Some(signal_info);
    }

    pub fn set_battery_info(&mut self, battery_mv: u16) {
        self.batt_mv = Some(battery_mv);
    }

    pub fn set_cpu_temperature(&mut self, cpu_temperature: f32) {
        self.cpu_temperature = Some(cpu_temperature);
    }

    pub fn to_proto(self) -> Status<'static> {
        let signal_info = &self.signal_info.unwrap_or_default();
        let network_type = match signal_info.network_type {
            CellNetworkType::Lte => proto::CellNetworkType::Lte,
            CellNetworkType::Umts => proto::CellNetworkType::Umts,
            CellNetworkType::LteM => proto::CellNetworkType::LteM,
            CellNetworkType::NbIotEcl0 => proto::CellNetworkType::NbIotEcl0,
            CellNetworkType::NbIotEcl1 => proto::CellNetworkType::NbIotEcl1,
            CellNetworkType::NbIotEcl2 => proto::CellNetworkType::NbIotEcl2,
            CellNetworkType::Nr5g => proto::CellNetworkType::Nr5g,
            _ => proto::CellNetworkType::UnknownNetworkType,
        };
        Status {
            msg: Some(status::Msg::MiniCallHome(MiniCallHomeProto {
                freq: self.cpu_freq.unwrap_or(32), // 32 is the default for nrf52840
                millivolts: self.batt_mv.unwrap_or_default() as u32,
                network_type: femtopb::EnumValue::Known(network_type),
                rsrp_dbm: i32::from(signal_info.rsrp_dbm),
                signal_snr_cb: i32::from(signal_info.snr_cb),
                cellid: signal_info.cellid.unwrap_or_default(),
                time: self.timestamp.map(|timestamp| Timestamp {
                    millis_epoch: timestamp.timestamp_millis() as u64,
                    ..Default::default()
                }),
                cpu_temperature: self.cpu_temperature.unwrap_or_default(),
                totaldatarx: self.totaldatarx,
                totaldatatx: self.totaldatatx,
                ..Default::default()
            })),
            ..Default::default()
        }
    }
}

impl TryFrom<MiniCallHomeProto<'_>> for MiniCallHome {
    type Error = crate::error::Error;

    fn try_from(value: MiniCallHomeProto) -> crate::Result<Self> {
        let timestamp = value
            .time
            .and_then(|t| DateTime::from_timestamp_millis(t.millis_epoch as i64))
            .map(|t| t.into());
        let network_type = match value.network_type {
            EnumValue::Known(network_type) => network_type.into(),
            EnumValue::Unknown(_) => CellNetworkType::Unknown,
        };
        let signal_info = if value.rsrp_dbm == 0
            && value.signal_snr_cb == 0
            && network_type == CellNetworkType::Unknown
            && value.cellid == 0
        {
            None
        } else {
            Some(CellSignalInfo {
                network_type,
                rsrp_dbm: i16::try_from(value.rsrp_dbm).map_err(|_| Error::ValueError)?,
                snr_cb: i16::try_from(value.signal_snr_cb).map_err(|_| Error::ValueError)?,
                cellid: if value.cellid > 0 {
                    Some(value.cellid)
                } else {
                    None
                },
            })
        };
        let batt_mv = if value.millivolts > 0 {
            Some(u16::try_from(value.millivolts).map_err(|_| Error::ValueError)?)
        } else {
            None
        };

        let cpu_temperature = if value.cpu_temperature != 0.0 && value.cpu_temperature.is_finite() {
            Some(value.cpu_temperature)
        } else {
            None
        };

        Ok(Self {
            signal_info,
            batt_mv,
            cpu_temperature,
            cpu_freq: Some(value.freq),
            timestamp,
            totaldatarx: value.totaldatarx,
            totaldatatx: value.totaldatatx,
        })
    }
}

#[cfg(test)]
mod test {
    extern crate std;

    use super::*;
    use crate::proto::status::Msg;
    use femtopb::Message;

    #[test]
    fn test_mini_call_home_proto_conversion() {
        let mch_proto = MiniCallHomeProto {
            cpu_temperature: 47.2,
            freq: 1600,
            millivolts: 3782,
            rsrp_dbm: -93,
            signal_snr_cb: 38,
            cellid: 0x2EF46,
            network_type: EnumValue::Known(proto::CellNetworkType::LteM),
            time: Some(Timestamp {
                millis_epoch: 1_706_523_131_124, // 2024-01-29T11:12:11.124+01:00
                ..Default::default()
            }),
            ..Default::default()
        };

        let mch: MiniCallHome = mch_proto.try_into().unwrap();
        assert_eq!(mch.cpu_temperature.unwrap(), 47.2);
        assert_eq!(mch.cpu_freq.unwrap(), 1600);
        assert_eq!(mch.batt_mv.unwrap(), 3782);
        assert_eq!(mch.batt_percents().unwrap(), 57);
        assert_eq!(
            mch.signal_info.unwrap(),
            CellSignalInfo {
                network_type: CellNetworkType::LteM,
                rsrp_dbm: -93,
                snr_cb: 38,
                cellid: Some(0x2EF46)
            }
        );
        assert_eq!(
            mch.timestamp.unwrap().to_rfc3339(),
            "2024-01-29T10:12:11.124+00:00"
        );
    }

    #[test]
    fn test_mch_to_and_from_proto() {
        let mch_proto_expected = MiniCallHomeProto {
            cpu_temperature: 47.2,
            freq: 1600,
            millivolts: 3782,
            rsrp_dbm: -93,
            signal_snr_cb: 38,
            cellid: 0x2EF46,
            network_type: EnumValue::Known(proto::CellNetworkType::LteM),
            time: Some(Timestamp {
                millis_epoch: 1_706_523_131_124, // 2024-01-29T11:12:11.124+01:00
                ..Default::default()
            }),
            ..Default::default()
        };

        let mch: MiniCallHome = mch_proto_expected.clone().try_into().unwrap();
        let status_proto = mch.to_proto();
        let Msg::MiniCallHome(mch_proto) = status_proto.msg.unwrap() else {
            panic!("Wrong proto type");
        };
        assert!(mch_proto == mch_proto_expected);
    }

    #[test]
    fn test_signal_strength_ltem() {
        let mut info = CellSignalInfo {
            network_type: CellNetworkType::LteM,
            rsrp_dbm: -90,
            snr_cb: 110,
            cellid: None,
        };
        assert_eq!(info.signal_strength(), SignalStrength::Excellent);

        info.rsrp_dbm = -100;
        info.snr_cb = 60;
        assert_eq!(info.signal_strength(), SignalStrength::Good);

        info.rsrp_dbm = -110;
        info.snr_cb = 10;
        assert_eq!(info.signal_strength(), SignalStrength::Fair);

        info.rsrp_dbm = -120;
        info.snr_cb = -10;
        assert_eq!(info.signal_strength(), SignalStrength::Weak);
    }

    #[test]
    fn test_signal_strength_lte() {
        // CarrierConfigManager.sDefaults: RSRP [-118, -108, -98], RSSNR [10, 50, 130] cB
        let mk = |rsrp_dbm, snr_cb| CellSignalInfo {
            network_type: CellNetworkType::Lte,
            rsrp_dbm,
            snr_cb,
            cellid: None,
        };
        assert_eq!(mk(-98, 130).signal_strength(), SignalStrength::Excellent);
        // Asymmetric: capped by whichever of RSRP or SNR is worse
        assert_eq!(mk(-80, 129).signal_strength(), SignalStrength::Good);
        assert_eq!(mk(-99, 200).signal_strength(), SignalStrength::Good);
        assert_eq!(mk(-108, 50).signal_strength(), SignalStrength::Good);
        assert_eq!(mk(-108, 49).signal_strength(), SignalStrength::Fair);
        assert_eq!(mk(-118, 10).signal_strength(), SignalStrength::Fair);
        assert_eq!(mk(-119, 200).signal_strength(), SignalStrength::Weak);
        assert_eq!(mk(-70, 9).signal_strength(), SignalStrength::Weak);
        assert_eq!(mk(-70, 0).signal_strength(), SignalStrength::Weak);
    }

    #[test]
    fn test_signal_strength_nr5g() {
        // CarrierConfigManager.sDefaults: SS-RSRP [-90, -80, -65], SS-SINR [50, 150, 300] cB
        let mk = |rsrp_dbm, snr_cb| CellSignalInfo {
            network_type: CellNetworkType::Nr5g,
            rsrp_dbm,
            snr_cb,
            cellid: None,
        };
        assert_eq!(mk(-65, 300).signal_strength(), SignalStrength::Excellent);
        assert_eq!(mk(-60, 299).signal_strength(), SignalStrength::Good);
        assert_eq!(mk(-66, 350).signal_strength(), SignalStrength::Good);
        assert_eq!(mk(-80, 150).signal_strength(), SignalStrength::Good);
        assert_eq!(mk(-80, 149).signal_strength(), SignalStrength::Fair);
        assert_eq!(mk(-90, 50).signal_strength(), SignalStrength::Fair);
        assert_eq!(mk(-91, 350).signal_strength(), SignalStrength::Weak);
        assert_eq!(mk(-60, 0).signal_strength(), SignalStrength::Weak);
    }

    #[test]
    fn test_signal_strength_nbiot() {
        let mut info = CellSignalInfo {
            network_type: CellNetworkType::NbIotEcl0,
            rsrp_dbm: -90,
            snr_cb: 110,
            cellid: None,
        };
        assert_eq!(info.signal_strength(), SignalStrength::Excellent);

        info.rsrp_dbm = -100;
        info.snr_cb = 50;
        assert_eq!(info.signal_strength(), SignalStrength::Good);

        info.network_type = CellNetworkType::NbIotEcl1;
        assert_eq!(info.signal_strength(), SignalStrength::Fair);

        info.network_type = CellNetworkType::NbIotEcl2;
        assert_eq!(info.signal_strength(), SignalStrength::Weak);
    }

    #[test]
    fn test_voltage_to_percent() {
        assert_eq!(voltage_to_percent(4134), 96);
        assert_eq!(voltage_to_percent(4078), 92);
        assert_eq!(voltage_to_percent(3930), 74);
        assert_eq!(voltage_to_percent(3881), 69);
        assert_eq!(voltage_to_percent(3802), 60);
        assert_eq!(voltage_to_percent(3643), 41);
        assert_eq!(voltage_to_percent(3603), 37);
        assert_eq!(voltage_to_percent(3501), 27);
        assert_eq!(voltage_to_percent(3467), 24);
        assert_eq!(voltage_to_percent(4200), 100);
        assert_eq!(voltage_to_percent(3100), 0);
        assert_eq!(voltage_to_percent(3000), 0);
    }

    #[test]
    fn test_format_snr() {
        assert_eq!(CellSignalInfo::format_snr(45), ("", 4, 5));
        assert_eq!(CellSignalInfo::format_snr(7), ("", 0, 7));
        assert_eq!(CellSignalInfo::format_snr(0), ("", 0, 0));
        assert_eq!(CellSignalInfo::format_snr(-5), ("-", 0, 5));
        assert_eq!(CellSignalInfo::format_snr(-45), ("-", 4, 5));
        assert_eq!(CellSignalInfo::format_snr(-130), ("-", 13, 0));
    }

    #[test]
    fn test_signal_strength_umts() {
        let mut info = CellSignalInfo {
            network_type: CellNetworkType::Umts,
            rsrp_dbm: -75,
            snr_cb: 0,
            cellid: None,
        };
        assert_eq!(info.signal_strength(), SignalStrength::Excellent);

        info.rsrp_dbm = -76;
        assert_eq!(info.signal_strength(), SignalStrength::Good);
        info.rsrp_dbm = -85;
        assert_eq!(info.signal_strength(), SignalStrength::Good);

        info.rsrp_dbm = -86;
        assert_eq!(info.signal_strength(), SignalStrength::Fair);
        info.rsrp_dbm = -95;
        assert_eq!(info.signal_strength(), SignalStrength::Fair);

        info.rsrp_dbm = -96;
        assert_eq!(info.signal_strength(), SignalStrength::Weak);
    }

    #[test]
    fn test_signal_strength_unknown() {
        let info = CellSignalInfo {
            network_type: CellNetworkType::Unknown,
            rsrp_dbm: 0,
            snr_cb: 0,
            cellid: Some(0x30F65),
        };
        assert_eq!(info.signal_strength(), SignalStrength::Weak);
    }

    #[test]
    fn test_mch_unset_proto_fields() {
        let empty_proto = MiniCallHomeProto::default();
        let mch: MiniCallHome = empty_proto.try_into().unwrap();
        assert_eq!(mch.signal_info, None);
        assert_eq!(mch.batt_mv, None);
        assert_eq!(mch.cpu_temperature, None);

        // GSM / unknown network with real negative RSSI still populates signal_info
        let gsm_proto = MiniCallHomeProto {
            rsrp_dbm: -75,
            ..Default::default()
        };
        let gsm_mch: MiniCallHome = gsm_proto.try_into().unwrap();
        assert_eq!(
            gsm_mch.signal_info,
            Some(CellSignalInfo {
                network_type: CellNetworkType::Unknown,
                rsrp_dbm: -75,
                snr_cb: 0,
                cellid: None,
            })
        );

        // Wire round-trip preserves Nr5g
        let mut nr5g_mch = MiniCallHome::default();
        nr5g_mch.set_signal_info(CellSignalInfo {
            network_type: CellNetworkType::Nr5g,
            rsrp_dbm: -75,
            snr_cb: 160,
            cellid: None,
        });
        let status = nr5g_mch.to_proto();
        let mut buf = std::vec![0u8; status.encoded_len()];
        status.encode(&mut buf.as_mut_slice()).unwrap();
        let decoded_status = Status::decode(&buf).unwrap();
        let Msg::MiniCallHome(decoded_proto) = decoded_status.msg.unwrap() else {
            panic!("Wrong proto type");
        };
        let decoded: MiniCallHome = decoded_proto.try_into().unwrap();
        assert_eq!(decoded.signal_info, nr5g_mch.signal_info);
        assert_eq!(decoded.cpu_temperature, None);

        // Wire round-trip preserves non-zero cpu_temperature and omits NaN
        let mut temp_mch = MiniCallHome::default();
        temp_mch.set_cpu_temperature(42.5);
        let status = temp_mch.to_proto();
        let mut buf = std::vec![0u8; status.encoded_len()];
        status.encode(&mut buf.as_mut_slice()).unwrap();
        let Msg::MiniCallHome(decoded_proto) = Status::decode(&buf).unwrap().msg.unwrap() else {
            panic!("Wrong proto type");
        };
        let decoded: MiniCallHome = decoded_proto.try_into().unwrap();
        assert_eq!(decoded.cpu_temperature, Some(42.5));

        let nan_temp = MiniCallHomeProto {
            cpu_temperature: f32::NAN,
            ..Default::default()
        };
        let decoded_nan: MiniCallHome = nan_temp.try_into().unwrap();
        assert_eq!(decoded_nan.cpu_temperature, None);

        let overflow_snr = MiniCallHomeProto {
            signal_snr_cb: 40_000,
            ..Default::default()
        };
        assert!(MiniCallHome::try_from(overflow_snr).is_err());

        let overflow_batt = MiniCallHomeProto {
            millivolts: 70_000,
            ..Default::default()
        };
        assert!(MiniCallHome::try_from(overflow_batt).is_err());
    }
}
