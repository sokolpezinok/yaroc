//! CLI entrypoints and top-level command execution for interacting with YAROC devices over USB.

pub mod cli;
pub mod client;
pub mod logs;
pub mod transport;

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use clap::Parser as _;
use log::{error, info};
use pyo3::prelude::*;
use serialport::{SerialPortInfo, SerialPortType};

pub use cli::{Args, Command, LogType};
pub use client::UsbDeviceClient;
use logs::{dump_logged_at_response_logs, write_mch_logs_to_csv, write_punch_logs_to_csv};
pub use transport::SetTimeout;

use crate::config::Config;
use yaroc_common::status::{SignalStrength, voltage_to_percent};
use yaroc_common::usb::{NodeConnectionState, NodeInfo};

/// Known USB (VID, PID) pairs for YAROC nRF52840 devices.
pub const YAROC_USB_VID_PIDS: &[(u16, u16)] = &[(0xc0de, 0xcafe)];

const SIGNAL_STICKS: [&str; 5] = ["▁▁▁▁", "▂▁▁▁", "▂▄▁▁", "▂▄▆▁", "▂▄▆█"];

/// Formats a duration in seconds as a compact human-readable uptime string.
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    let seconds = secs % 60;

    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    parts.push(format!("{seconds}s"));
    parts.join(" ")
}

/// Formats a signed tenth-unit integer (e.g., centibels or deci-degrees) with one decimal place.
fn format_deci(val: i16) -> String {
    let sign = if val < 0 { "-" } else { "" };
    let abs = val.unsigned_abs();
    format!("{sign}{}.{}", abs / 10, abs % 10)
}

fn format_connection_state(state: NodeConnectionState) -> &'static str {
    match state {
        NodeConnectionState::Disconnected => "Disconnected",
        NodeConnectionState::ConnectingCellular => "Connecting cellular",
        NodeConnectionState::CellularRegistrationFailed => "Cellular registration failed",
        NodeConnectionState::ConnectingMqtt => "Connecting MQTT",
        NodeConnectionState::TcpError => "TCP error",
        NodeConnectionState::ConnectError => "MQTT connect error",
        NodeConnectionState::MqttConnected => "MQTT connected",
    }
}

/// Formats a [`NodeInfo`] snapshot for human-readable terminal display.
pub fn format_node_info(info: &NodeInfo) -> String {
    use std::fmt::Write as _;

    let cellular_connected = !matches!(
        info.connection_state,
        NodeConnectionState::Disconnected
            | NodeConnectionState::ConnectingCellular
            | NodeConnectionState::CellularRegistrationFailed
    );

    let signal_line = match &info.signal_info {
        Some(signal) => {
            let strength = if cellular_connected {
                signal.signal_strength()
            } else {
                SignalStrength::Disconnected
            };
            let sticks = SIGNAL_STICKS[strength as usize];
            let snr = format_deci(signal.snr_cb);
            let cell = match signal.cellid {
                Some(id) => format!(", cell {id:X}"),
                None => String::new(),
            };
            format!(
                "{sticks} {strength} ({}, RSRP {} dBm, SNR {snr} dB{cell})",
                signal.network_type, signal.rsrp_dbm
            )
        }
        None => format!(
            "{} Disconnected",
            SIGNAL_STICKS[SignalStrength::Disconnected as usize]
        ),
    };

    let modem_fw = info.modem_firmware.as_ref().map_or("N/A", |s| s.as_str());
    let battery = match info.batt_mv {
        Some(mv) => format!(
            "{}.{:02} V ({}%)",
            mv / 1000,
            (mv % 1000) / 10,
            voltage_to_percent(mv)
        ),
        None => "N/A".to_string(),
    };
    let cpu_temp = match info.cpu_temperature_dc {
        Some(dc) => format!("{} °C", format_deci(dc)),
        None => "N/A".to_string(),
    };
    let uptime = format_uptime(info.uptime_secs);

    let mut out = String::new();
    let _ = writeln!(out, "MAC Address:      {}", info.mac_address);
    let _ = writeln!(out, "YAROC Firmware:   {}", info.firmware_version);
    let _ = writeln!(out, "Modem Firmware:   {modem_fw}");
    let _ = writeln!(
        out,
        "Connection:       {}",
        format_connection_state(info.connection_state)
    );
    let _ = writeln!(out, "Signal:           {signal_line}");
    let _ = writeln!(out, "Battery:          {battery}");
    let _ = writeln!(out, "CPU Temperature:  {cpu_temp}");
    let _ = writeln!(out, "Uptime:           {uptime}");
    out
}

/// Reads and parses a TOML configuration file and applies it to the connected device.
fn configure<S: Read + Write + SetTimeout>(
    config: Option<&Path>,
    client: &mut UsbDeviceClient<S>,
) -> Result<(), String> {
    let config_path = match config {
        Some(explicit) => explicit.to_path_buf(),
        None => crate::config::find_config_file(Path::new("nrf52840.toml")),
    };
    let config_str = std::fs::read_to_string(&config_path)
        .map_err(|e| format!("Unable to read config file {}: {e}", config_path.display()))?;
    let parsed_config: Config = toml::from_str(&config_str)
        .map_err(|e| format!("Unable to parse config file {}: {e}", config_path.display()))?;
    client.apply_config(parsed_config)
}

/// Executes a parsed CLI [`Command`] against a connected [`UsbDeviceClient`], writing any
/// command output (such as exported TOML configuration or CSV logs) to `out`.
pub fn execute_command<S, W>(
    client: &mut UsbDeviceClient<S>,
    command: Command,
    protocol_version: u32,
    out: &mut W,
) -> Result<(), String>
where
    S: Read + Write + SetTimeout,
    W: Write,
{
    match command {
        Command::ExportConfig => {
            let config = client.export_config()?;
            let toml_str = toml::to_string_pretty(&config)
                .map_err(|e| format!("Failed to serialize config to TOML: {e}"))?;
            write!(out, "{toml_str}")
                .map_err(|e| format!("Failed to write exported config: {e}"))?;
            Ok(())
        }
        Command::EraseFlash => {
            client.erase_flash()?;
            info!("Flash erase successful");
            Ok(())
        }
        Command::Configure { config } => configure(config.as_deref(), client),
        Command::DumpLogs { log_type } => match log_type {
            LogType::Mch { gpx } => {
                let responses = client
                    .stream_mch_logs()
                    .map_err(|e| format!("Failed to get MiniCallHome logs: {e}"))?;
                info!("Awaiting logs from the device");
                if let Some(ref gpx_path) = gpx {
                    let responses = responses
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| format!("Failed to get MiniCallHome logs: {e}"))?;
                    crate::gnss_geotag::geotag_mch_responses(gpx_path, &responses, out)
                        .map_err(|e| format!("Failed to geotag MiniCallHome logs: {e}"))
                } else {
                    write_mch_logs_to_csv(responses, out)
                        .map_err(|e| format!("Failed to write MiniCallHome logs to stdout: {e}"))
                }
            }
            LogType::Modem => {
                let responses = client
                    .stream_modem_logs()
                    .map_err(|e| format!("Failed to get LoggedAtResponse logs: {e}"))?;
                info!("Awaiting logs from the device");
                dump_logged_at_response_logs(responses)
            }
            LogType::Punches => {
                let responses = client
                    .stream_punch_logs()
                    .map_err(|e| format!("Failed to get punch logs: {e}"))?;
                info!("Awaiting logs from the device");
                write_punch_logs_to_csv(responses, out)
                    .map_err(|e| format!("Failed to write punch logs to stdout: {e}"))
            }
        },
        Command::NodeInfo => {
            if protocol_version < 1 {
                return Err(format!(
                    "Device uses USB protocol v{protocol_version}; 'node-info' requires protocol v1 or newer"
                ));
            }
            let info = client.get_node_info()?;
            write!(out, "{}", format_node_info(&info))
                .map_err(|e| format!("Failed to write node info: {e}"))?;
            Ok(())
        }
    }
}

/// Resolves the candidate serial port(s) for a YAROC device.
///
/// When `requested` is `Some`, uses that port directly. Otherwise filters `ports` by
/// [`YAROC_USB_VID_PIDS`], deduplicates macOS `/dev/tty.*` vs `/dev/cu.*` pairs, selects
/// the primary CDC-ACM command interface (`0`/`1`) when interface numbers are available,
/// and falls back to probing up to two ports of a single device when interface numbers
/// are unavailable.
pub fn resolve_port_candidates(
    requested: Option<&str>,
    ports: &[SerialPortInfo],
) -> Result<Vec<String>, String> {
    if let Some(port) = requested {
        return Ok(vec![port.to_owned()]);
    }

    let mut matching: Vec<_> = ports
        .iter()
        .filter_map(|p| match &p.port_type {
            SerialPortType::UsbPort(usb) if YAROC_USB_VID_PIDS.contains(&(usb.vid, usb.pid)) => {
                Some((
                    p.port_name.clone(),
                    usb.interface,
                    usb.serial_number.as_deref(),
                ))
            }
            _ => None,
        })
        .collect();

    if matching.is_empty() {
        let available: Vec<&str> = ports.iter().map(|p| p.port_name.as_str()).collect();
        let available_str = if available.is_empty() {
            "none".to_owned()
        } else {
            available.join(", ")
        };
        return Err(format!(
            "No YAROC device found over USB (available serial ports: {available_str}). \
             Check the USB connection/permissions or specify a port with --port <PORT>."
        ));
    }

    // macOS enumerates both /dev/cu.<name> (callout) and /dev/tty.<name> (dialin) per interface;
    // prefer /dev/cu.* when both are present so one Link.One isn't miscounted as multiple devices.
    let cu_names: BTreeSet<String> = matching
        .iter()
        .filter_map(|(name, _, _)| name.strip_prefix("/dev/cu.").map(str::to_owned))
        .collect();
    matching.retain(|(name, _, _)| {
        name.strip_prefix("/dev/tty.").is_none_or(|suffix| !cu_names.contains(suffix))
    });

    let has_interface_info = matching.iter().any(|(_, iface, _)| iface.is_some());
    if has_interface_info {
        // First CDC-ACM function (command port) occupies interfaces 0 (control) and 1 (data);
        // the second CDC-ACM function (USB logger) occupies interfaces 2 and 3.
        let mut cmd_ports: Vec<String> = matching
            .iter()
            .filter(|(_, iface, _)| matches!(iface, Some(0 | 1)))
            .map(|(name, _, _)| name.clone())
            .collect();
        cmd_ports.sort();
        if cmd_ports.len() == 1 {
            return Ok(cmd_ports);
        }
        if cmd_ports.len() > 1 {
            return Err(format!(
                "Multiple YAROC devices found ({}). Specify which port to use with --port <PORT>.",
                cmd_ports.join(", ")
            ));
        }
    }

    let distinct_serials: BTreeSet<&str> = matching.iter().filter_map(|(_, _, sn)| *sn).collect();
    let mut port_names: Vec<String> = matching.into_iter().map(|(name, _, _)| name).collect();
    port_names.sort();

    if distinct_serials.len() > 1 || port_names.len() > 2 {
        return Err(format!(
            "Multiple YAROC devices found ({}). Specify which port to use with --port <PORT>.",
            port_names.join(", ")
        ));
    }

    Ok(port_names)
}

/// Connects to the first candidate serial port that completes the YAROC USB handshake
/// and executes `command`, writing output to `out`.
pub fn run_cli<S, W, F>(
    candidates: &[String],
    command: Command,
    mut open_port: F,
    out: &mut W,
) -> Result<(), String>
where
    S: Read + Write + SetTimeout,
    W: Write,
    F: FnMut(&str) -> Result<S, String>,
{
    if candidates.is_empty() {
        return Err("No candidate serial ports provided".to_owned());
    }
    let mut errors = Vec::new();
    for port in candidates {
        info!("Opening serial port {port}");
        let serial = match open_port(port) {
            Ok(s) => s,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let mut client = UsbDeviceClient::new(serial);
        match client.handshake() {
            Ok(protocol_version) => {
                info!("Connected to YAROC device on {port} (protocol v{protocol_version})");
                return execute_command(&mut client, command, protocol_version, out);
            }
            Err(e) => {
                errors.push(format!(
                    "USB handshake failed on {port}, you probably selected the wrong device: {e}"
                ));
            }
        }
    }
    Err(errors.join("; "))
}

/// Python entrypoint for the `yaroc` CLI tool.
#[pyfunction]
pub fn yaroc_cli() {
    let args = Args::parse_from(std::env::args().skip(1));
    let _ = Python::attach(|py| {
        let logging = py.import("logging")?;
        let kwargs = pyo3::types::PyDict::new(py);
        let level = if args.debug { "DEBUG" } else { "INFO" };
        kwargs.set_item("level", logging.getattr(level)?)?;
        // Same as in container.py
        kwargs.set_item(
            "format",
            "%(asctime)s.%(msecs)03d - %(levelname)s - %(message)s",
        )?;
        kwargs.set_item("datefmt", "%H:%M:%S")?;
        logging.call_method("basicConfig", (), Some(&kwargs))?;
        PyResult::Ok(())
    });

    let candidates = match args.port.as_deref() {
        Some(port) => vec![port.to_owned()],
        None => {
            let ports = match serialport::available_ports() {
                Ok(ports) => ports,
                Err(e) => {
                    error!(
                        "Unable to enumerate serial ports: {e}. Specify one with --port <PORT>."
                    );
                    std::process::exit(1);
                }
            };
            match resolve_port_candidates(None, &ports) {
                Ok(c) => c,
                Err(err) => {
                    error!("{err}");
                    std::process::exit(1);
                }
            }
        }
    };

    let mut stdout = std::io::stdout();
    if let Err(err) = run_cli(
        &candidates,
        args.command,
        |port| {
            tokio_serial::new(port, 112800)
                .timeout(Duration::from_millis(1500))
                .open_native()
                .map_err(|e| format!("Unable to open serial port {port}: {e}"))
        },
        &mut stdout,
    ) {
        error!("{err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use femtopb::Message as _;
    use heapless::String as HString;
    use postcard::to_stdvec;
    use yaroc_common::bg77::modem_manager::{ModemConfig, RAT};
    use yaroc_common::proto::{
        CellNetworkType as ProtoCellNetworkType, MiniCallHome as MiniCallHomeProto, Timestamp,
    };
    use yaroc_common::send_punch::{DeviceConfig, UartRxPin};
    use yaroc_common::usb::UsbResponse;

    use super::logs::MchCsvRow;
    use super::transport::test_utils::MockSerialStream;
    use super::*;

    fn encode_responses(responses: &[UsbResponse]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for resp in responses {
            bytes.extend_from_slice(&to_stdvec(resp).unwrap());
        }
        bytes
    }

    #[test]
    fn test_execute_command_export_config() {
        let device = DeviceConfig {
            minicallhome_interval: embassy_time::Duration::from_secs(45),
            srr_rx_pin: UartRxPin::Sda,
            ..Default::default()
        };
        let modem = ModemConfig {
            apn: HString::try_from("internet.iot").unwrap(),
            rat: RAT::NbIot,
            ..Default::default()
        };
        let stream = MockSerialStream::new(encode_responses(&[UsbResponse::Config(
            Some(device),
            Some(modem),
            None,
        )]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        execute_command(&mut client, Command::ExportConfig, 1, &mut out).unwrap();

        let toml_out = String::from_utf8(out).unwrap();
        assert!(toml_out.contains("minicallhome_interval = 45"));
        assert!(toml_out.contains("srr_rx_pin = \"sda\""));
        assert!(toml_out.contains("apn = \"internet.iot\""));
    }

    #[test]
    fn test_execute_command_erase_flash() {
        let stream = MockSerialStream::new(encode_responses(&[UsbResponse::Ok]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        execute_command(&mut client, Command::EraseFlash, 1, &mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn test_execute_command_configure_from_file() {
        let temp_path = std::env::temp_dir().join("yaroc_cli_test_configure.toml");
        std::fs::write(
            &temp_path,
            r#"
            minicallhome_interval = 40
            srr_rx_pin = "sda"
            [modem]
            apn = "test.apn"
            rat = "LTE-M"
            "#,
        )
        .unwrap();

        let stream = MockSerialStream::new(encode_responses(&[UsbResponse::Ok, UsbResponse::Ok]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        let res = execute_command(
            &mut client,
            Command::Configure {
                config: Some(temp_path.clone()),
            },
            1,
            &mut out,
        );
        let _ = std::fs::remove_file(&temp_path);
        res.unwrap();
    }

    #[test]
    fn test_execute_command_configure_explicit_missing_does_not_fallback() {
        let xdg_dir = std::env::temp_dir().join("yaroc_cli_test_no_fallback_xdg");
        let yaroc_dir = xdg_dir.join("yaroc");
        std::fs::create_dir_all(&yaroc_dir).unwrap();
        let xdg_cfg = yaroc_dir.join("explicit_missing.toml");
        std::fs::write(&xdg_cfg, "[modem]\napn = \"wrong.apn\"\n").unwrap();

        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", &xdg_dir);
        }

        let missing_path = std::env::temp_dir()
            .join("yaroc_cli_nonexistent_dir")
            .join("explicit_missing.toml");
        let stream = MockSerialStream::new(encode_responses(&[UsbResponse::Ok, UsbResponse::Ok]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        let err = execute_command(
            &mut client,
            Command::Configure {
                config: Some(missing_path.clone()),
            },
            1,
            &mut out,
        )
        .unwrap_err();

        unsafe {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        let _ = std::fs::remove_dir_all(&xdg_dir);

        assert!(err.contains("explicit_missing.toml"));
    }

    #[test]
    fn test_execute_command_dump_logs_mch_csv() {
        let mch_proto = MiniCallHomeProto {
            freq: 32,
            millivolts: 3700,
            network_type: femtopb::EnumValue::Known(ProtoCellNetworkType::LteM),
            rsrp_dbm: -95,
            signal_snr_cb: 20,
            cellid: 0x1234,
            time: Some(Timestamp {
                millis_epoch: 1782512139000,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut buf = [0u8; 100];
        let mut slice = buf.as_mut_slice();
        mch_proto.encode(&mut slice).unwrap();
        let encoded_len = mch_proto.encoded_len();

        let stream = MockSerialStream::new(encode_responses(&[
            UsbResponse::MiniCallHomeLog(heapless::Vec::from_slice(&buf[..encoded_len]).unwrap()),
            UsbResponse::Ok,
        ]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        execute_command(
            &mut client,
            Command::DumpLogs {
                log_type: LogType::Mch { gpx: None },
            },
            1,
            &mut out,
        )
        .unwrap();

        let csv_out = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = csv_out.trim().lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], MchCsvRow::HEADER);
        assert!(lines[1].contains("3700"));
    }

    #[test]
    fn test_execute_command_dump_logs_modem() {
        let stream = MockSerialStream::new(encode_responses(&[UsbResponse::Ok]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        execute_command(
            &mut client,
            Command::DumpLogs {
                log_type: LogType::Modem,
            },
            1,
            &mut out,
        )
        .unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn test_execute_command_dump_logs_punches() {
        use chrono::DateTime;
        use yaroc_common::punch::{LoggedPunch, SiPunch, SiPunchMode};

        use super::logs::PunchCsvRow;

        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.792968750+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control);
        let logged = LoggedPunch::new(time.date_naive(), punch.raw);

        let stream = MockSerialStream::new(encode_responses(&[
            UsbResponse::PunchLog(logged),
            UsbResponse::Ok,
        ]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        execute_command(
            &mut client,
            Command::DumpLogs {
                log_type: LogType::Punches,
            },
            1,
            &mut out,
        )
        .unwrap();

        let csv_out = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = csv_out.trim().lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], PunchCsvRow::HEADER);
        assert!(lines[1].starts_with("1715004,47,"));
    }

    #[test]
    fn test_execute_command_node_info_connected() {
        use yaroc_common::status::{CellNetworkType, CellSignalInfo};

        let info = NodeInfo {
            mac_address: HString::try_from("a1b2c3d4e5f6").unwrap(),
            firmware_version: HString::try_from("0.2.0-beta.1").unwrap(),
            modem_firmware: Some(HString::try_from("BG77LAR02A04").unwrap()),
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
        let stream = MockSerialStream::new(encode_responses(&[UsbResponse::NodeInfo(info)]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        execute_command(&mut client, Command::NodeInfo, 1, &mut out).unwrap();

        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("MAC Address:      a1b2c3d4e5f6"));
        assert!(text.contains("YAROC Firmware:   0.2.0-beta.1"));
        assert!(text.contains("Modem Firmware:   BG77LAR02A04"));
        assert!(text.contains("Connection:       MQTT connected"));
        assert!(
            text.contains(
                "Signal:           ▂▄▆▁ Good (LTE-M, RSRP -95 dBm, SNR 3.8 dB, cell 2EF46)"
            )
        );
        assert!(text.contains("Battery:          3.92 V (73%)"));
        assert!(text.contains("CPU Temperature:  28.5 °C"));
        assert!(text.contains("Uptime:           1h 23m 45s"));
    }

    #[test]
    fn test_execute_command_node_info_disconnected_and_negative_values() {
        use yaroc_common::status::{CellNetworkType, CellSignalInfo};

        let info = NodeInfo {
            mac_address: HString::try_from("a1b2c3d4e5f6").unwrap(),
            firmware_version: HString::try_from("0.2.0-beta.1").unwrap(),
            modem_firmware: None,
            connection_state: NodeConnectionState::Disconnected,
            signal_info: Some(CellSignalInfo {
                network_type: CellNetworkType::NbIotEcl0,
                rsrp_dbm: -105,
                snr_cb: -5,
                cellid: None,
            }),
            batt_mv: None,
            cpu_temperature_dc: Some(-5),
            uptime_secs: 0,
        };
        let stream = MockSerialStream::new(encode_responses(&[UsbResponse::NodeInfo(info)]));
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        execute_command(&mut client, Command::NodeInfo, 1, &mut out).unwrap();

        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Modem Firmware:   N/A"));
        assert!(text.contains("Connection:       Disconnected"));
        assert!(text.contains("Signal:           ▁▁▁▁ Disconnected"));
        assert!(text.contains("SNR -0.5 dB"));
        assert!(text.contains("Battery:          N/A"));
        assert!(text.contains("CPU Temperature:  -0.5 °C"));
        assert!(text.contains("Uptime:           0s"));
    }

    #[test]
    fn test_execute_command_node_info_requires_protocol_v1() {
        let stream = MockSerialStream::new(Vec::new());
        let mut client = UsbDeviceClient::new(stream);
        let mut out = Vec::new();

        let err = execute_command(&mut client, Command::NodeInfo, 0, &mut out).unwrap_err();
        assert!(err.contains("requires protocol v1"));
        assert!(out.is_empty());
    }

    #[test]
    fn test_format_node_info_without_signal() {
        let info = NodeInfo {
            mac_address: HString::try_from("a1b2c3d4e5f6").unwrap(),
            firmware_version: HString::try_from("0.2.0-beta.1").unwrap(),
            modem_firmware: None,
            connection_state: NodeConnectionState::ConnectingCellular,
            signal_info: None,
            batt_mv: None,
            cpu_temperature_dc: None,
            uptime_secs: 12,
        };
        let text = format_node_info(&info);
        assert!(text.contains("Connection:       Connecting cellular"));
        assert!(text.contains("Signal:           ▁▁▁▁ Disconnected"));
        assert!(text.contains("CPU Temperature:  N/A"));
    }

    #[test]
    fn test_format_uptime() {
        assert_eq!(format_uptime(0), "0s");
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(65), "1m 5s");
        assert_eq!(format_uptime(3661), "1h 1m 1s");
        assert_eq!(format_uptime(90061), "1d 1h 1m 1s");
    }

    #[test]
    fn test_run_cli_open_port_error_returns_err() {
        let ports = vec!["/dev/ttyACM0".to_owned()];
        let mut out = Vec::new();
        let err = run_cli(
            &ports,
            Command::NodeInfo,
            |_| -> Result<MockSerialStream, String> { Err("permission denied".to_owned()) },
            &mut out,
        )
        .unwrap_err();
        assert!(err.contains("permission denied"));
    }

    #[test]
    fn test_run_cli_handshake_error_returns_err() {
        let ports = vec!["/dev/ttyACM0".to_owned()];
        let mut out = Vec::new();
        let err = run_cli(
            &ports,
            Command::NodeInfo,
            |_| Ok(MockSerialStream::new(Vec::new())),
            &mut out,
        )
        .unwrap_err();
        assert!(err.contains("USB handshake failed"));
    }

    fn make_usb_port(
        port_name: &str,
        vid: u16,
        pid: u16,
        interface: Option<u8>,
        serial_number: Option<&str>,
    ) -> serialport::SerialPortInfo {
        serialport::SerialPortInfo {
            port_name: port_name.to_owned(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid,
                pid,
                serial_number: serial_number.map(str::to_owned),
                manufacturer: None,
                product: None,
                interface,
            }),
        }
    }

    #[test]
    fn test_resolve_port_explicit_overrides_scan() {
        assert_eq!(
            resolve_port_candidates(Some("/dev/ttyUSB9"), &[]),
            Ok(vec!["/dev/ttyUSB9".to_owned()])
        );
    }

    #[test]
    fn test_resolve_port_selects_command_interface() {
        let ports = vec![
            make_usb_port("/dev/ttyACM2", 0xc0de, 0xcafe, Some(2), None),
            make_usb_port("/dev/ttyACM10", 0xc0de, 0xcafe, Some(0), None),
        ];
        assert_eq!(
            resolve_port_candidates(None, &ports),
            Ok(vec!["/dev/ttyACM10".to_owned()])
        );
    }

    #[test]
    fn test_resolve_port_macos_deduplicates_tty_and_cu() {
        let ports = vec![
            make_usb_port("/dev/cu.usbmodem101", 0xc0de, 0xcafe, Some(0), None),
            make_usb_port("/dev/tty.usbmodem101", 0xc0de, 0xcafe, Some(0), None),
            make_usb_port("/dev/cu.usbmodem103", 0xc0de, 0xcafe, Some(2), None),
            make_usb_port("/dev/tty.usbmodem103", 0xc0de, 0xcafe, Some(2), None),
        ];
        assert_eq!(
            resolve_port_candidates(None, &ports),
            Ok(vec!["/dev/cu.usbmodem101".to_owned()])
        );

        let ports_no_iface = vec![
            make_usb_port("/dev/cu.usbmodem101", 0xc0de, 0xcafe, None, None),
            make_usb_port("/dev/tty.usbmodem101", 0xc0de, 0xcafe, None, None),
            make_usb_port("/dev/cu.usbmodem103", 0xc0de, 0xcafe, None, None),
            make_usb_port("/dev/tty.usbmodem103", 0xc0de, 0xcafe, None, None),
        ];
        assert_eq!(
            resolve_port_candidates(None, &ports_no_iface),
            Ok(vec![
                "/dev/cu.usbmodem101".to_owned(),
                "/dev/cu.usbmodem103".to_owned(),
            ])
        );
    }

    #[test]
    fn test_resolve_port_single_device_same_serial_no_interface() {
        let ports = vec![
            make_usb_port("COM6", 0xc0de, 0xcafe, None, Some("ABC")),
            make_usb_port("COM5", 0xc0de, 0xcafe, None, Some("ABC")),
        ];
        assert_eq!(
            resolve_port_candidates(None, &ports),
            Ok(vec!["COM5".to_owned(), "COM6".to_owned()])
        );
    }

    #[test]
    fn test_resolve_port_multiple_devices_with_interface_errors() {
        let ports = vec![
            make_usb_port("/dev/ttyACM0", 0xc0de, 0xcafe, Some(0), None),
            make_usb_port("/dev/ttyACM1", 0xc0de, 0xcafe, Some(2), None),
            make_usb_port("/dev/ttyACM2", 0xc0de, 0xcafe, Some(0), None),
            make_usb_port("/dev/ttyACM3", 0xc0de, 0xcafe, Some(2), None),
        ];
        let err = resolve_port_candidates(None, &ports).unwrap_err();
        assert!(err.contains("/dev/ttyACM0"));
        assert!(err.contains("/dev/ttyACM2"));
        assert!(err.contains("--port"));
    }

    #[test]
    fn test_resolve_port_multiple_devices_distinct_serials_errors() {
        let ports = vec![
            make_usb_port("COM5", 0xc0de, 0xcafe, None, Some("SN1")),
            make_usb_port("COM7", 0xc0de, 0xcafe, None, Some("SN2")),
        ];
        let err = resolve_port_candidates(None, &ports).unwrap_err();
        assert!(err.contains("COM5"));
        assert!(err.contains("COM7"));
        assert!(err.contains("--port"));
    }

    #[test]
    fn test_resolve_port_none_found_lists_available() {
        let ports = vec![make_usb_port("/dev/ttyUSB0", 0x10c4, 0xea60, Some(0), None)];
        let err = resolve_port_candidates(None, &ports).unwrap_err();
        assert!(err.contains("No YAROC device found"));
        assert!(err.contains("/dev/ttyUSB0"));
        assert!(err.contains("--port"));
    }

    #[test]
    fn test_run_cli_preserves_open_port_error_across_candidates() {
        let ports = vec!["/dev/ttyACM0".to_owned(), "/dev/ttyACM1".to_owned()];
        let mut out = Vec::new();
        let err = run_cli(
            &ports,
            Command::NodeInfo,
            |port| {
                if port == "/dev/ttyACM0" {
                    Err("Unable to open serial port /dev/ttyACM0: permission denied".to_owned())
                } else {
                    Ok(MockSerialStream::new(Vec::new()))
                }
            },
            &mut out,
        )
        .unwrap_err();
        assert!(err.contains("permission denied"));
        assert!(err.contains("/dev/ttyACM0"));
    }

    #[test]
    fn test_run_cli_probes_second_candidate_after_first_fails_handshake() {
        let ports = vec!["COM5".to_owned(), "COM6".to_owned()];
        let mut out = Vec::new();
        run_cli(
            &ports,
            Command::EraseFlash,
            |port| {
                if port == "COM5" {
                    Ok(MockSerialStream::new(Vec::new()))
                } else {
                    Ok(MockSerialStream::new(encode_responses(&[
                        UsbResponse::Handshake(HString::try_from("YAROC").unwrap(), 1),
                        UsbResponse::Ok,
                    ])))
                }
            },
            &mut out,
        )
        .unwrap();
    }
}
