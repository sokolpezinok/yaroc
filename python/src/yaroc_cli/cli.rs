use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(version)]
pub struct Args {
    /// Serial port (auto-detected if omitted)
    #[arg(short, long)]
    pub port: Option<String>,

    #[arg(long)]
    pub debug: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum Command {
    /// Export configuration from flash in TOML format
    ExportConfig,

    /// Erase internal flash storage
    #[command(alias = "erase")]
    EraseFlash,

    /// Configure modem and device settings
    #[command(alias = "config")]
    Configure {
        /// Path to configuration file (default: searches ./nrf52840.toml, then platform config directory)
        #[arg(short, long)]
        config: Option<PathBuf>,
    },

    /// Dump device logs
    #[command(name = "dump-logs", alias = "dump")]
    DumpLogs {
        #[command(subcommand)]
        log_type: LogType,
    },

    /// Show node identity, connection status, signal quality, and device health
    #[command(alias = "info")]
    NodeInfo,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum LogType {
    /// Dump MiniCallHome logs
    Mch {
        #[arg(long)]
        gpx: Option<PathBuf>,
    },
    /// Dump modem logs
    #[command(alias = "at-logs")]
    Modem,
    /// Dump punch logs
    #[command(alias = "punch")]
    Punches,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_args_parsing_erase_flash() {
        let args_erase = Args::parse_from(["test_bin", "--port", "/dev/ttyACM0", "erase-flash"]);
        assert_eq!(args_erase.port.as_deref(), Some("/dev/ttyACM0"));
        assert_eq!(args_erase.command, Command::EraseFlash);
    }

    #[test]
    fn test_args_parsing_configure() {
        let args_config = Args::parse_from([
            "test_bin",
            "--port",
            "/dev/ttyACM0",
            "configure",
            "--config",
            "my_config.toml",
        ]);
        assert_eq!(args_config.port.as_deref(), Some("/dev/ttyACM0"));
        assert_eq!(
            args_config.command,
            Command::Configure {
                config: Some(PathBuf::from("my_config.toml"))
            }
        );

        let args_config_default =
            Args::parse_from(["test_bin", "--port", "/dev/ttyACM0", "configure"]);
        assert_eq!(
            args_config_default.command,
            Command::Configure { config: None }
        );
    }

    #[test]
    fn test_args_parsing_dump_logs() {
        let args_dump_mch = Args::parse_from([
            "test_bin",
            "--port",
            "/dev/ttyACM0",
            "dump-logs",
            "mch",
            "--gpx",
            "track.gpx",
        ]);
        assert_eq!(
            args_dump_mch.command,
            Command::DumpLogs {
                log_type: LogType::Mch {
                    gpx: Some(PathBuf::from("track.gpx"))
                }
            }
        );

        let args_dump_punches =
            Args::parse_from(["test_bin", "--port", "/dev/ttyACM0", "dump-logs", "punches"]);
        assert_eq!(
            args_dump_punches.command,
            Command::DumpLogs {
                log_type: LogType::Punches
            }
        );

        let args_dump_punch_alias =
            Args::parse_from(["test_bin", "--port", "/dev/ttyACM0", "dump-logs", "punch"]);
        assert_eq!(
            args_dump_punch_alias.command,
            Command::DumpLogs {
                log_type: LogType::Punches
            }
        );
    }

    #[test]
    fn test_args_parsing_dump_config() {
        let args_dump_config =
            Args::parse_from(["test_bin", "--port", "/dev/ttyACM0", "export-config"]);
        assert_eq!(args_dump_config.port.as_deref(), Some("/dev/ttyACM0"));
        assert_eq!(args_dump_config.command, Command::ExportConfig);
    }

    #[test]
    fn test_args_parsing_node_info() {
        let args = Args::parse_from(["test_bin", "-p", "/dev/ttyACM0", "node-info"]);
        assert_eq!(args.port.as_deref(), Some("/dev/ttyACM0"));
        assert_eq!(args.command, Command::NodeInfo);

        let args_alias = Args::parse_from(["test_bin", "-p", "/dev/ttyACM0", "info"]);
        assert_eq!(args_alias.port.as_deref(), Some("/dev/ttyACM0"));
        assert_eq!(args_alias.command, Command::NodeInfo);
    }

    #[test]
    fn test_args_parsing_aliases() {
        let args_config = Args::parse_from(["test_bin", "-p", "/dev/ttyACM0", "config"]);
        assert_eq!(args_config.command, Command::Configure { config: None });

        let args_dump = Args::parse_from(["test_bin", "-p", "/dev/ttyACM0", "dump", "punches"]);
        assert_eq!(
            args_dump.command,
            Command::DumpLogs {
                log_type: LogType::Punches
            }
        );
    }

    #[test]
    fn test_args_version_flag() {
        let err = Args::try_parse_from(["test_bin", "--version"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayVersion);
    }

    #[test]
    fn test_args_parsing_without_port() {
        let args = Args::parse_from(["test_bin", "node-info"]);
        assert_eq!(args.port, None);
        assert_eq!(args.command, Command::NodeInfo);
    }
}
