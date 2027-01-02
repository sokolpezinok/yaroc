use chrono::Local;
use pyo3::prelude::*;
use std::sync::LazyLock;
use tokio::runtime::Runtime;

pub fn get_tokio_rt() -> &'static Runtime {
    static RT: LazyLock<Runtime> =
        LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap());
    &RT
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn run_on_tokio<F, O>(f: F) -> O
where
    F: std::future::Future<Output = O> + Send + 'static,
    O: Send + 'static,
{
    let mut guard = AbortOnDrop(get_tokio_rt().spawn(f));
    (&mut guard.0).await.unwrap()
}

#[pyclass(module = "yaroc.rs", frozen, eq, eq_int)]
#[derive(PartialEq)]
pub enum RaspberryModel {
    Unknown = 0,
    V1A = 1,
    V1B = 2,
    V1Ap = 3,
    V1Bp = 4,
    V2A = 5,
    V2B = 6,
    V3A = 7,
    V3B = 8,
    V3Ap = 9,
    V3Bp = 10,
    V4A = 11,
    V4B = 12,
    V5A = 13,
    V5B = 14,
    VZero = 15,
    VZeroW = 16,
}

#[pymethods]
impl RaspberryModel {
    #[staticmethod]
    pub fn from_string(model: &str) -> RaspberryModel {
        static RE: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new("Raspberry Pi ([1-5]) Model ([AB])").unwrap());
        if let Some(captures) = RE.captures(model) {
            let captures_vec: Vec<_> =
                captures.iter().skip(1).filter_map(|m| m.map(|matc| matc.as_str())).collect();
            match captures_vec.as_slice() {
                ["1", "A"] => RaspberryModel::V1A,
                ["1", "B"] => RaspberryModel::V1B,
                ["2", "A"] => RaspberryModel::V2A,
                ["2", "B"] => RaspberryModel::V2B,
                ["3", "A"] => RaspberryModel::V3A,
                ["3", "B"] => RaspberryModel::V3B,
                ["4", "A"] => RaspberryModel::V4A,
                ["4", "B"] => RaspberryModel::V4B,
                ["5", "A"] => RaspberryModel::V5A,
                ["5", "B"] => RaspberryModel::V5B,
                _ => RaspberryModel::Unknown,
            }
        } else {
            RaspberryModel::VZero
        }
    }
}

#[pyfunction]
pub fn current_timestamp_millis() -> i64 {
    Local::now().timestamp_millis()
}

#[pyfunction]
pub fn find_config_file(filename: std::path::PathBuf) -> String {
    crate::config::find_config_file(&filename).to_string_lossy().into_owned()
}

#[pymodule]
pub mod rs {
    use pyo3::prelude::*;

    #[pymodule_export]
    use super::{RaspberryModel, current_timestamp_millis, find_config_file};
    #[pymodule_export]
    use crate::message_handler::{
        Event, MeshtasticPunches, MessageHandler, MessageHandlerBuilder, MqttConfig,
    };
    #[pymodule_export]
    use crate::mqtt_client::MqttClient;
    #[pymodule_export]
    use crate::punch::{SiPunch, SiPunchLog};
    #[pymodule_export]
    use crate::serial_client::{PyUsbSerialFactory, SerialClient};
    #[pymodule_export]
    use crate::status::{CellularLog, HostInfo, MeshtasticLog, NodeInfo};
    #[pymodule_export]
    use crate::yaroc_cli::yaroc_cli;

    #[pymodule_init]
    fn init(m: &Bound<'_, PyModule>) -> PyResult<()> {
        pyo3_log::Logger::new(m.py(), pyo3_log::Caching::LoggersAndLevels)?
            .filter(log::LevelFilter::Trace)
            .filter_target(
                "meshtastic::connections::stream_buffer".to_owned(),
                log::LevelFilter::Info,
            )
            .install()
            .expect("Someone installed a logger before us");
        Ok(())
    }
}
