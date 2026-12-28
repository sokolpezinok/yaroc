#[cfg(feature = "nrf")]
use embassy_nrf::usb::{Driver, vbus_detect::SoftwareVbusDetect};
use embassy_sync::mutex::Mutex;
#[cfg(feature = "nrf")]
use embassy_usb::class::cdc_acm::CdcAcmClass;
use femtopb::Message as _;
use heapless::{String, Vec};
use serde::{Deserialize, Serialize};

#[cfg(feature = "defmt")]
use defmt::{debug, error, info, warn};
#[cfg(not(feature = "defmt"))]
use log::{debug, error, info, warn};

use crate::RawMutex;
use crate::bg77::connection::{CONNECTION_STATE, ConnectionState};
use crate::bg77::modem::Modem;
use crate::bg77::modem_manager::ModemConfig;
use crate::error::Error;
use crate::flash::{Flash, FlashGuard, LoggedAtResponseIterator, MchIterator, PunchIterator};
use crate::mqtt::MqttConfig;
use crate::punch::LoggedPunch;
use crate::send_punch::{DeviceConfig, MODEM_FIRMWARE, SendPunch};
use crate::status::{BATTERY, CellSignalInfo, SIGNAL_INFO, TEMPERATURE};

#[cfg(feature = "nrf")]
/// Type alias for the USB driver.
pub type UsbDriver = Driver<'static, &'static SoftwareVbusDetect>;

/// Protocol version for USB handshake.
pub const PROTOCOL_VERSION: u32 = 0;

/// Wire-friendly summary of the device's cellular and MQTT connection state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NodeConnectionState {
    #[default]
    Disconnected,
    ConnectingCellular,
    CellularRegistrationFailed,
    ConnectingMqtt,
    TcpError,
    ConnectError,
    MqttConnected,
}

impl From<ConnectionState> for NodeConnectionState {
    fn from(state: ConnectionState) -> Self {
        match state {
            ConnectionState::Disconnected => Self::Disconnected,
            ConnectionState::ConnectingCellular => Self::ConnectingCellular,
            ConnectionState::CellularRegistrationFailed => Self::CellularRegistrationFailed,
            ConnectionState::ConnectingMqtt => Self::ConnectingMqtt,
            ConnectionState::TcpError(_) => Self::TcpError,
            ConnectionState::ConnectError(_) => Self::ConnectError,
            ConnectionState::MqttConnected => Self::MqttConnected,
        }
    }
}

/// Non-blocking snapshot of node identity, connectivity, signal quality, and health.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeInfo {
    pub mac_address: String<12>,
    pub firmware_version: String<24>,
    pub modem_firmware: Option<String<40>>,
    pub connection_state: NodeConnectionState,
    pub signal_info: Option<CellSignalInfo>,
    pub batt_mv: Option<u16>,
    /// CPU temperature in tenths of a degree Celsius.
    pub cpu_temperature_dc: Option<i16>,
    pub uptime_secs: u64,
}

/// Converts a temperature in degrees Celsius to tenths of a degree Celsius, returning `None`
/// for non-finite or out-of-range values.
fn temp_c_to_deci_c(temp: f32) -> Option<i16> {
    if !temp.is_finite() {
        return None;
    }
    let scaled = temp * 10.0;
    let rounded = if scaled >= 0.0 {
        scaled + 0.5
    } else {
        scaled - 0.5
    };
    if rounded < f32::from(i16::MIN) || rounded > f32::from(i16::MAX) {
        return None;
    }
    Some(rounded as i16)
}

#[derive(Debug, Serialize, Deserialize)]
/// Commands that can be sent over USB.
pub enum UsbCommand {
    /// Handshake command to identify device and protocol version.
    Handshake,
    /// Read all configs from flash.
    GetConfig,
    /// Configure the modem.
    ConfigureModem(ModemConfig),
    /// Configure MQTT settings.
    ConfigureMqtt(MqttConfig),
    /// Configure device settings (MiniCallHome interval).
    ConfigureDevice(DeviceConfig),
    /// Erase the flash memory.
    EraseFlash,
    /// Get MiniCallHome logs.
    GetMiniCallHomeLogs,
    /// Get LoggedAtResponse logs.
    GetLoggedAtResponseLogs,
    /// Get Punch logs.
    GetPunchLogs,
    /// Get a non-blocking snapshot of node identity, connection status, and health.
    GetNodeInfo,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
/// Responses sent back over USB.
#[allow(clippy::large_enum_variant)]
pub enum UsbResponse {
    /// Handshake response containing magic string and protocol version.
    Handshake(String<8>, u32),
    /// Operation successful.
    Ok,
    /// Partial success with expected next operation timeout in milliseconds.
    PartialOk(u32),
    /// Stored configuration (DeviceConfig, ModemConfig, MqttConfig).
    Config(
        Option<DeviceConfig>,
        Option<ModemConfig>,
        Option<MqttConfig>,
    ),
    /// MiniCallHome log.
    MiniCallHomeLog(Vec<u8, 54>),
    /// LoggedAtResponse log.
    LoggedAtResponseLog(Vec<u8, 384>),
    /// Punch log.
    PunchLog(LoggedPunch),
    /// Non-blocking snapshot of node identity, connection status, and health.
    NodeInfo(NodeInfo),
}

/// Abstraction over the CDC ACM class.
pub trait CdcAcm {
    /// Reads a single packet into the buffer.
    fn read_packet(&mut self, buf: &mut [u8]) -> impl Future<Output = Result<usize, Error>>;
    /// Writes a single packet from the buffer.
    fn write_packet(&mut self, buf: &[u8]) -> impl Future<Output = Result<(), Error>>;
    /// Waits until the USB cable is connected.
    fn wait_connection(&mut self) -> impl Future<Output = ()>;
}

#[cfg(feature = "nrf")]
impl CdcAcm for CdcAcmClass<'static, UsbDriver> {
    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        use embassy_usb::driver::EndpointError;
        self.read_packet(buf).await.map_err(|e| match e {
            EndpointError::BufferOverflow => panic!("Buffer overflow"),
            EndpointError::Disabled => Error::UsbDisconnected,
        })
    }

    async fn write_packet(&mut self, buf: &[u8]) -> Result<(), Error> {
        use embassy_usb::driver::EndpointError;
        self.write_packet(buf).await.map_err(|e| match e {
            EndpointError::BufferOverflow => panic!("Buffer overflow"),
            EndpointError::Disabled => Error::UsbDisconnected,
        })
    }

    // Dropped async keyword based on https://tweedegolf.nl/en/blog/235/debloat-your-async-rust/
    fn wait_connection(&mut self) -> impl Future<Output = ()> {
        self.wait_connection()
    }
}

const PACKET_LEN: usize = 64;

/// Reads packets from USB, reconstructs messages, and dispatches them to the handler.
pub struct UsbPacketReader<T> {
    buffer: [u8; PACKET_LEN * 8],
    class: T,
}

impl<T: CdcAcm> UsbPacketReader<T> {
    /// Creates a new packet reader.
    pub fn new(class: T) -> Self {
        Self {
            buffer: [0; PACKET_LEN * 8],
            class,
        }
    }

    // Dropped async keyword based on https://tweedegolf.nl/en/blog/235/debloat-your-async-rust/
    pub fn wait_connection(&mut self) -> impl Future<Output = ()> {
        self.class.wait_connection()
    }

    /// Read ACM packet
    pub async fn read(&mut self) -> Result<&[u8], Error> {
        let total_len = self.buffer.len();
        let mut remaining = self.buffer.as_mut_slice();
        loop {
            let read_len = self.class.read_packet(remaining).await?;
            match read_len {
                PACKET_LEN => {
                    remaining = &mut remaining[PACKET_LEN..];
                }
                len => {
                    let len = total_len - remaining.len() + len;
                    return Ok(&self.buffer[..len]);
                }
            }
        }
    }

    /// Write ACM packet
    pub async fn write(&mut self, buf: &[u8]) -> Result<(), Error> {
        for chunk in buf.chunks(PACKET_LEN) {
            self.class.write_packet(chunk).await?;
        }
        if buf.len().is_multiple_of(PACKET_LEN) {
            self.class.write_packet(&[]).await?;
        }
        Ok(())
    }
}

/// Reads packets from USB, handles commands, and sends responses.
pub struct SendPunchUsb<T: CdcAcm, M: Modem + 'static, F: Flash + 'static> {
    reader: UsbPacketReader<T>,
    send_punch_mutex: &'static Mutex<RawMutex, Option<SendPunch<M, F>>>,
    flash_mutex: &'static Mutex<RawMutex, Option<F>>,
    mac_address: String<12>,
    firmware_version: String<24>,
}

impl<T: CdcAcm, M: Modem + 'static, F: Flash + 'static> SendPunchUsb<T, M, F> {
    /// Creates a new `SendPunchUsbPacketReader`.
    pub fn new(
        class: T,
        send_punch_mutex: &'static Mutex<RawMutex, Option<SendPunch<M, F>>>,
        flash_mutex: &'static Mutex<RawMutex, Option<F>>,
        mac_address: String<12>,
        firmware_version: &str,
    ) -> Self {
        let end = firmware_version.floor_char_boundary(24);
        let firmware_version = String::try_from(&firmware_version[..end]).unwrap_or_default();
        Self {
            reader: UsbPacketReader::new(class),
            send_punch_mutex,
            flash_mutex,
            mac_address,
            firmware_version,
        }
    }

    /// Locks the flash mutex and returns a guard providing access to the flash instance.
    pub async fn lock_flash(&self) -> FlashGuard<'static, F> {
        let guard = self.flash_mutex.lock().await;
        FlashGuard::new(guard)
    }

    async fn write_response(&mut self, response: UsbResponse) -> Result<(), Error> {
        let response_bytes = postcard::to_vec::<_, 448>(&response)?;
        self.reader.write(response_bytes.as_slice()).await
    }

    /// Responds to a USB command.
    pub async fn respond(&mut self, command: UsbCommand) -> Result<(), Error> {
        match command {
            UsbCommand::Handshake => {
                info!("Handshake request");
                let magic = String::try_from("YAROC").map_err(|_| Error::BufferTooSmallError)?;
                self.write_response(UsbResponse::Handshake(magic, PROTOCOL_VERSION)).await?;
            }
            UsbCommand::GetConfig => {
                info!("Request to read all configs from flash");
                let mut flash = self.lock_flash().await;
                let device_config = flash.read::<DeviceConfig>().await?;
                let modem_config = flash.read::<ModemConfig>().await?;
                let mqtt_config = flash.read::<MqttConfig>().await?;
                self.write_response(UsbResponse::Config(
                    device_config,
                    modem_config,
                    mqtt_config,
                ))
                .await?;
            }
            UsbCommand::ConfigureModem(modem_config) => {
                {
                    let mut flash = self.lock_flash().await;
                    flash.write(modem_config.clone()).await?;
                }
                info!("Modem config written to flash");
                self.write_response(UsbResponse::PartialOk(155_000)).await?;
                {
                    let mut send_punch = self.send_punch_mutex.lock().await;
                    let send_punch = send_punch.as_mut().expect("SendPunch not initialized");
                    send_punch.configure_modem(modem_config).await?;
                }
                info!("Modem reconfigured");
                self.write_response(UsbResponse::Ok).await?;
            }
            UsbCommand::ConfigureMqtt(mqtt_config) => {
                {
                    let mut flash = self.lock_flash().await;
                    flash.write(mqtt_config.clone()).await?;
                }
                info!("MQTT config written to flash");
                self.write_response(UsbResponse::PartialOk(125_000)).await?;
                {
                    let mut send_punch = self.send_punch_mutex.lock().await;
                    let send_punch = send_punch.as_mut().expect("SendPunch not initialized");
                    send_punch.configure_mqtt(mqtt_config).await?;
                }
                info!("MQTT reconfigured");
                self.write_response(UsbResponse::Ok).await?;
            }
            UsbCommand::ConfigureDevice(device_config) => {
                {
                    let mut send_punch = self.send_punch_mutex.lock().await;
                    let send_punch = send_punch.as_mut().expect("SendPunch not initialized");
                    send_punch.update_device_config(device_config).await?;
                }
                // TODO: we should restart tasks to apply the settings, or restart the whole device?
                self.write_response(UsbResponse::Ok).await?;
            }
            UsbCommand::EraseFlash => {
                info!("Request to erase the flash");
                let mut flash = self.lock_flash().await;
                self.write_response(UsbResponse::PartialOk(8_000)).await?;
                flash.erase().await?;
                info!("Flash erased");
                self.write_response(UsbResponse::Ok).await?;
            }
            UsbCommand::GetMiniCallHomeLogs => {
                info!("Request to read all MiniCallHome logs");
                let mut flash = self.lock_flash().await;
                let mut iter = flash.mch_iter().await?;
                loop {
                    self.write_response(UsbResponse::PartialOk(3000)).await?;
                    let log = iter.next().await?;
                    match log {
                        None => break,
                        Some(mch_proto) => {
                            let mut buffer: Vec<u8, _> = Vec::new();
                            buffer
                                .resize(mch_proto.encoded_len(), 0)
                                .map_err(|_| Error::BufferTooSmallError)?;
                            mch_proto
                                .encode(&mut buffer.as_mut_slice())
                                .map_err(|_| Error::BufferTooSmallError)?;
                            self.write_response(UsbResponse::MiniCallHomeLog(buffer)).await?;
                        }
                    }
                }
                info!("All MiniCallHome logs read");
                self.write_response(UsbResponse::Ok).await?;
            }
            UsbCommand::GetLoggedAtResponseLogs => {
                info!("Request to read all LoggedAtResponse logs");
                let mut flash = self.lock_flash().await;
                let mut iter = flash.logged_at_response_iter().await?;
                loop {
                    self.write_response(UsbResponse::PartialOk(5000)).await?;
                    match iter.next().await {
                        Ok(Some(logged_response)) => {
                            if let Ok(serialized) = postcard::to_vec::<_, 384>(&logged_response) {
                                let mut vec_buffer = Vec::new();
                                if vec_buffer.extend_from_slice(serialized.as_slice()).is_ok() {
                                    self.write_response(UsbResponse::LoggedAtResponseLog(
                                        vec_buffer,
                                    ))
                                    .await?;
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            error!("Error reading AT response log from flash: {}", e);
                            break;
                        }
                    }
                }
                self.write_response(UsbResponse::Ok).await?;
            }
            UsbCommand::GetPunchLogs => {
                info!("Request to read all Punch logs");
                let mut flash = self.lock_flash().await;
                let mut iter = flash.punch_iter().await?;
                loop {
                    self.write_response(UsbResponse::PartialOk(3000)).await?;
                    match iter.next().await {
                        Ok(Some(punch)) => {
                            self.write_response(UsbResponse::PunchLog(punch)).await?;
                        }
                        Ok(None) => break,
                        Err(e) => {
                            error!("Error reading punch log from flash: {}", e);
                            break;
                        }
                    }
                }
                self.write_response(UsbResponse::Ok).await?;
            }
            UsbCommand::GetNodeInfo => {
                info!("Request for node info");
                let info = NodeInfo {
                    mac_address: self.mac_address.clone(),
                    firmware_version: self.firmware_version.clone(),
                    modem_firmware: MODEM_FIRMWARE.try_get(),
                    connection_state: CONNECTION_STATE.try_get().unwrap_or_default().into(),
                    signal_info: SIGNAL_INFO.try_get(),
                    batt_mv: BATTERY.try_get().map(|b| b.mv),
                    cpu_temperature_dc: TEMPERATURE.try_get().and_then(temp_c_to_deci_c),
                    uptime_secs: embassy_time::Instant::now().as_secs(),
                };
                self.write_response(UsbResponse::NodeInfo(info)).await?;
            }
        }
        Ok(())
    }

    /// Continuously reads commands from USB and handles them.
    pub async fn run(mut self) -> ! {
        loop {
            self.reader.wait_connection().await;
            info!("Connected to USB");
            loop {
                let command_result = self.reader.read().await.and_then(|data| {
                    debug!("Read {} bytes from USB", data.len());
                    postcard::from_bytes::<UsbCommand>(data).map_err(Into::into)
                });
                match command_result {
                    Ok(command) => {
                        let _ = self.respond(command).await.inspect_err(|e| {
                            error!("Error while responding to a USB command: {}", e)
                        });
                    }
                    Err(Error::UsbDisconnected) => {
                        warn!("USB disconnected");
                        break;
                    }
                    Err(e) => {
                        error!("Error while reading from USB: {}", e);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate std;
    use core::assert_matches;
    use embassy_futures::block_on;
    use postcard::{from_bytes, to_vec};
    use std::vec;
    use std::vec::Vec;

    #[derive(Default)]
    struct FakeCdcAcm {
        packets: Vec<Vec<u8>>,
    }

    impl FakeCdcAcm {
        pub fn new(packets: Vec<Vec<u8>>) -> Self {
            Self { packets }
        }
    }

    impl CdcAcm for FakeCdcAcm {
        async fn read_packet(&mut self, _buf: &mut [u8]) -> Result<usize, Error> {
            core::future::pending().await
        }

        async fn write_packet(&mut self, buf: &[u8]) -> Result<(), Error> {
            assert_eq!(self.packets[0], buf);
            self.packets.remove(0);
            Ok(())
        }

        async fn wait_connection(&mut self) {
            core::future::pending().await
        }
    }

    impl Drop for FakeCdcAcm {
        fn drop(&mut self) {
            assert!(self.packets.is_empty())
        }
    }

    #[test]
    fn test_write_small_packet() {
        let cdc = FakeCdcAcm::new(vec![vec![1u8; 10]]);
        let mut reader = UsbPacketReader::new(cdc);

        let small_data = [1u8; 10];
        block_on(reader.write(&small_data)).unwrap();
    }

    #[test]
    fn test_write_packet_chunking() {
        let cdc = FakeCdcAcm::new(vec![vec![2u8; 64], vec![2u8; 6]]);
        let mut reader = UsbPacketReader::new(cdc);

        let large_data = [2u8; 70];
        block_on(reader.write(&large_data)).unwrap();
    }

    #[test]
    fn test_write_packet_exact_chunking() {
        let cdc = FakeCdcAcm::new(vec![vec![2u8; 64], vec![2u8; 64], vec![]]);
        let mut reader = UsbPacketReader::new(cdc);

        let large_data = [2u8; 128];
        block_on(reader.write(&large_data)).unwrap();
    }

    #[test]
    fn test_erase_flash_serialization() {
        let command = UsbCommand::EraseFlash;
        let bytes = to_vec::<_, 8>(&command).unwrap();
        let decoded: UsbCommand = from_bytes(bytes.as_slice()).unwrap();
        assert_matches!(decoded, UsbCommand::EraseFlash);
    }

    #[test]
    fn test_handshake_serialization() {
        let command = UsbCommand::Handshake;
        let bytes = to_vec::<_, 8>(&command).unwrap();
        let decoded: UsbCommand = from_bytes(bytes.as_slice()).unwrap();
        assert_matches!(decoded, UsbCommand::Handshake);

        let magic = String::try_from("YAROC").unwrap();
        let response = UsbResponse::Handshake(magic, PROTOCOL_VERSION);
        let bytes = to_vec::<_, 32>(&response).unwrap();
        let decoded: UsbResponse = from_bytes(bytes.as_slice()).unwrap();
        assert_eq!(
            decoded,
            UsbResponse::Handshake(String::try_from("YAROC").unwrap(), PROTOCOL_VERSION)
        );
    }

    #[test]
    fn test_get_config_serialization() {
        let command = UsbCommand::GetConfig;
        let bytes = to_vec::<_, 8>(&command).unwrap();
        let decoded: UsbCommand = from_bytes(bytes.as_slice()).unwrap();
        assert_matches!(decoded, UsbCommand::GetConfig);

        let response = UsbResponse::Config(
            Some(DeviceConfig::default()),
            Some(ModemConfig::default()),
            Some(MqttConfig::default()),
        );
        let bytes = to_vec::<_, 576>(&response).unwrap();
        let decoded: UsbResponse = from_bytes(bytes.as_slice()).unwrap();
        assert_eq!(
            decoded,
            UsbResponse::Config(
                Some(DeviceConfig::default()),
                Some(ModemConfig::default()),
                Some(MqttConfig::default()),
            )
        );
    }

    #[test]
    fn test_partial_ok_response_serialization() {
        let response_partial = UsbResponse::PartialOk(150_000);
        let bytes = to_vec::<_, 16>(&response_partial).unwrap();
        let decoded: UsbResponse = from_bytes(bytes.as_slice()).unwrap();
        assert_eq!(decoded, UsbResponse::PartialOk(150_000));

        let response_ok = UsbResponse::Ok;
        let bytes = to_vec::<_, 16>(&response_ok).unwrap();
        let decoded: UsbResponse = from_bytes(bytes.as_slice()).unwrap();
        assert_eq!(decoded, UsbResponse::Ok);
    }

    #[test]
    fn test_punch_logs_serialization() {
        use chrono::DateTime;

        let command = UsbCommand::GetPunchLogs;
        let bytes = to_vec::<_, 8>(&command).unwrap();
        let decoded: UsbCommand = from_bytes(bytes.as_slice()).unwrap();
        assert_matches!(decoded, UsbCommand::GetPunchLogs);

        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.792968750+01:00").unwrap();
        let logged_punch = LoggedPunch::new(time, [0; 20]);
        let response = UsbResponse::PunchLog(logged_punch);
        let bytes = to_vec::<_, 64>(&response).unwrap();
        let decoded: UsbResponse = from_bytes(bytes.as_slice()).unwrap();
        assert_eq!(decoded, UsbResponse::PunchLog(logged_punch));
    }

    #[test]
    fn test_node_info_serialization() {
        use crate::status::CellNetworkType;

        let command = UsbCommand::GetNodeInfo;
        let bytes = to_vec::<_, 8>(&command).unwrap();
        let decoded: UsbCommand = from_bytes(bytes.as_slice()).unwrap();
        assert_matches!(decoded, UsbCommand::GetNodeInfo);

        let info = NodeInfo {
            mac_address: String::try_from("a1b2c3d4e5f6").unwrap(),
            firmware_version: String::try_from("0.2.0-beta.1").unwrap(),
            modem_firmware: Some(String::try_from("BG77LAR02A04_01.016.01.016").unwrap()),
            connection_state: NodeConnectionState::MqttConnected,
            signal_info: Some(CellSignalInfo {
                network_type: CellNetworkType::LteM,
                rsrp_dbm: -95,
                snr_cb: 38,
                cellid: Some(0x2EF46),
            }),
            batt_mv: Some(3920),
            cpu_temperature_dc: Some(285),
            uptime_secs: 5025,
        };
        let response = UsbResponse::NodeInfo(info);
        let bytes = to_vec::<_, 448>(&response).unwrap();
        assert!(bytes.len() <= 448);
        let decoded: UsbResponse = from_bytes(bytes.as_slice()).unwrap();
        assert_eq!(decoded, response);
    }

    #[test]
    fn test_temp_c_to_deci_c() {
        assert_eq!(temp_c_to_deci_c(28.5), Some(285));
        assert_eq!(temp_c_to_deci_c(-0.5), Some(-5));
        assert_eq!(temp_c_to_deci_c(0.0), Some(0));
        assert_eq!(temp_c_to_deci_c(f32::NAN), None);
        assert_eq!(temp_c_to_deci_c(f32::INFINITY), None);
        assert_eq!(temp_c_to_deci_c(10_000.0), None);
    }

    #[test]
    fn test_node_connection_state_conversion() {
        use crate::bg77::mqtt::{ConnectError, TcpError};

        assert_eq!(
            NodeConnectionState::from(ConnectionState::Disconnected),
            NodeConnectionState::Disconnected
        );
        assert_eq!(
            NodeConnectionState::from(ConnectionState::ConnectingCellular),
            NodeConnectionState::ConnectingCellular
        );
        assert_eq!(
            NodeConnectionState::from(ConnectionState::CellularRegistrationFailed),
            NodeConnectionState::CellularRegistrationFailed
        );
        assert_eq!(
            NodeConnectionState::from(ConnectionState::ConnectingMqtt),
            NodeConnectionState::ConnectingMqtt
        );
        assert_eq!(
            NodeConnectionState::from(ConnectionState::TcpError(TcpError::NetworkDisconnected)),
            NodeConnectionState::TcpError
        );
        assert_eq!(
            NodeConnectionState::from(ConnectionState::ConnectError(
                ConnectError::BadUsernameOrPassword
            )),
            NodeConnectionState::ConnectError
        );
        assert_eq!(
            NodeConnectionState::from(ConnectionState::MqttConnected),
            NodeConnectionState::MqttConnected
        );
    }
}
