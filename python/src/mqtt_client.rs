use std::time::Duration;

use either::Either;
use log::error;
use pyo3::exceptions::PyConnectionError;
use pyo3::prelude::*;

use yaroc_host::mqtt::{MqttClient as MqttClientRs, MqttConfig as MqttConfigRs};

use crate::message_handler::{MeshtasticPunches, MqttConfig};
use crate::punch::SiPunchLog;
use crate::status::MeshtasticLog;

/// An MQTT client implemented in Rust using `rumqttc` with persistent sessions and automatic
/// reconnects.
#[pyclass(module = "yaroc.rs", frozen)]
#[derive(Clone)]
pub struct MqttClient {
    inner: MqttClientRs,
}

#[pymethods]
impl MqttClient {
    #[new]
    #[pyo3(signature = (hostname, mac_addr, config = None, reconnect_delay_ms = 5000))]
    pub fn new(
        hostname: String,
        mac_addr: String,
        config: Option<MqttConfig>,
        reconnect_delay_ms: u64,
    ) -> Self {
        let config_rs: MqttConfigRs = config.map(Into::into).unwrap_or_default();
        Self {
            inner: MqttClientRs::new(
                &hostname,
                &mac_addr,
                config_rs,
                Duration::from_millis(reconnect_delay_ms),
            ),
        }
    }

    pub fn name(&self) -> &str {
        self.inner.name()
    }

    pub async fn r#loop(&self) -> PyResult<()> {
        let inner = self.inner.clone();
        crate::python::run_on_tokio(async move {
            inner.run_loop().await;
            Ok(())
        })
        .await
    }

    pub async fn send_punch(&self, punch_log: SiPunchLog) -> PyResult<()> {
        let inner = self.inner.clone();
        let raw = punch_log.punch.raw;
        let mac_addr = punch_log.host_info.mac_address_str();
        crate::python::run_on_tokio(async move {
            inner
                .publish_punch(&raw, &mac_addr)
                .await
                .map_err(|e| PyConnectionError::new_err(format!("Punch not sent: {e}")))
        })
        .await
    }

    pub async fn send_punch_noexcept(&self, punch_log: SiPunchLog) -> PyResult<bool> {
        match self.send_punch(punch_log).await {
            Ok(()) => Ok(true),
            Err(e) => {
                error!("{} failed: {e}", self.inner.name());
                Ok(false)
            }
        }
    }

    pub async fn send_status(&self, status: Py<PyAny>, mac_addr: String) -> PyResult<()> {
        let payload: Vec<u8> =
            Python::attach(|py| status.bind(py).call_method0("SerializeToString")?.extract())?;
        let inner = self.inner.clone();
        crate::python::run_on_tokio(async move {
            inner
                .publish_status(payload, &mac_addr)
                .await
                .map_err(|e| PyConnectionError::new_err(format!("MiniCallHome not sent: {e}")))
        })
        .await
    }

    pub async fn send_status_noexcept(
        &self,
        status: Py<PyAny>,
        mac_addr: String,
    ) -> PyResult<bool> {
        match self.send_status(status, mac_addr).await {
            Ok(()) => Ok(true),
            Err(e) => {
                error!("{} failed: {e}", self.inner.name());
                Ok(false)
            }
        }
    }

    pub async fn send_meshtastic(
        &self,
        msg: Either<MeshtasticLog, MeshtasticPunches>,
    ) -> PyResult<()> {
        let inner = self.inner.clone();
        crate::python::run_on_tokio(async move {
            match msg {
                Either::Left(log) => inner
                    .publish_meshtastic_log(log.mqtt_topic(), log.service_envelope())
                    .await
                    .map_err(|e| {
                        PyConnectionError::new_err(format!("MeshtasticLog not sent: {e}"))
                    }),
                Either::Right(punches) => inner
                    .publish_meshtastic_punches(punches.mqtt_topic(), punches.service_envelope())
                    .await
                    .map_err(|e| {
                        PyConnectionError::new_err(format!("MeshtasticPunches not sent: {e}"))
                    }),
            }
        })
        .await
    }

    pub async fn send_meshtastic_noexcept(
        &self,
        msg: Either<MeshtasticLog, MeshtasticPunches>,
    ) -> PyResult<bool> {
        match self.send_meshtastic(msg).await {
            Ok(()) => Ok(true),
            Err(e) => {
                error!("{} failed: {e}", self.inner.name());
                Ok(false)
            }
        }
    }
}
