use chrono::FixedOffset;
use meshtastic::Message as _;
use meshtastic::protobufs::ServiceEnvelope;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

use yaroc_receiver::meshtastic::MESHTASTIC_MQTT_PREFIX;
use yaroc_receiver::message_handler::{
    FakePunchConfig, MessageHandler as MessageHandlerRs,
    MessageHandlerBuilder as MessageHandlerBuilderRs, SportIdentConfig, UsbSerialConfig,
};
use yaroc_receiver::mqtt::MqttConfig as MqttConfigRs;
use yaroc_receiver::state::Event as EventRs;
use yaroc_receiver::system_info::MacAddress;

use crate::punch::{SiPunch, SiPunchLog};
use crate::serial_client::PyUsbSerialFactory;
use crate::status::{CellularLog, MeshtasticLog, NodeInfo};

#[pyclass(module = "yaroc.rs", frozen, from_py_object)]
#[derive(Clone)]
pub struct MeshtasticPunches {
    #[pyo3(get)]
    pub punch_logs: Vec<SiPunchLog>,
    service_envelope: ServiceEnvelope,
}

#[pymethods]
impl MeshtasticPunches {
    #[getter]
    pub fn service_envelope(&self) -> Vec<u8> {
        self.service_envelope.encode_to_vec()
    }

    #[getter]
    pub fn mqtt_topic(&self) -> String {
        format!(
            "{}serial/{}",
            MESHTASTIC_MQTT_PREFIX, self.service_envelope.gateway_id
        )
    }
}

/// Events that can be processed by the Python application.
#[pyclass(module = "yaroc.rs")]
pub enum Event {
    CellularLog(CellularLog),
    SiPunchLogs(Vec<SiPunchLog>),
    MeshtasticPunches(MeshtasticPunches),
    SiPunch(SiPunch),
    MeshtasticLog(MeshtasticLog),
    NodeConnected { mac_address: String, name: String },
    NodeDisconnected { mac_address: String, name: String },
    NodeTimedOut { mac_address: String, name: String },
    DeviceEvnt { added: bool, device: String },
}

impl Event {
    fn from_rs(message: EventRs) -> Self {
        match message {
            EventRs::CellularLog(cellular_log) => Event::CellularLog(cellular_log.into()),
            EventRs::SiPunches(si_punch_logs) => {
                Event::SiPunchLogs(si_punch_logs.into_iter().map(SiPunchLog::from).collect())
            }
            EventRs::SiPunchesMeshtastic(si_punch_logs, service_envelope) => {
                Event::MeshtasticPunches(MeshtasticPunches {
                    punch_logs: si_punch_logs.into_iter().map(SiPunchLog::from).collect(),
                    service_envelope,
                })
            }
            EventRs::SiPunch(si_punch) => Event::SiPunch(si_punch.into()),
            EventRs::MeshtasticLog(meshtastic_log, service_envelope) => {
                Event::MeshtasticLog(MeshtasticLog::new(meshtastic_log, service_envelope))
            }
            EventRs::NodeConnected { mac_address, name } => Event::NodeConnected {
                mac_address: mac_address.to_string(),
                name,
            },
            EventRs::NodeDisconnected { mac_address, name } => Event::NodeDisconnected {
                mac_address: mac_address.to_string(),
                name,
            },
            EventRs::NodeTimedOut { mac_address, name } => Event::NodeTimedOut {
                mac_address: mac_address.to_string(),
                name,
            },
            EventRs::DeviceEvent { added, device } => Event::DeviceEvnt { added, device },
        }
    }
}

/// Configuration for the MQTT client.
#[pyclass(module = "yaroc.rs", get_all, set_all, from_py_object)]
#[derive(Clone)]
pub struct MqttConfig {
    url: String,
    port: u16,
    credentials: Option<(String, String)>,
    keep_alive: Duration,
    meshtastic_channel: Option<String>,
}

#[pymethods]
impl MqttConfig {
    /// Creates a default MQTT configuration.
    #[new]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Default for MqttConfig {
    fn default() -> Self {
        MqttConfigRs::default().into()
    }
}

impl From<MqttConfigRs> for MqttConfig {
    fn from(config: MqttConfigRs) -> Self {
        Self {
            url: config.url,
            port: config.port,
            credentials: config.credentials,
            keep_alive: config.keep_alive,
            meshtastic_channel: config.meshtastic_channel,
        }
    }
}

impl From<MqttConfig> for MqttConfigRs {
    fn from(config: MqttConfig) -> Self {
        Self {
            url: config.url,
            port: config.port,
            credentials: config.credentials,
            keep_alive: config.keep_alive,
            meshtastic_channel: config.meshtastic_channel,
        }
    }
}

/// Central handler for aggregating and dispatching messages.
///
/// Handles communication between various sources (Serial, Meshtastic) and sinks (MQTT).
#[pyclass(module = "yaroc.rs", frozen)]
pub struct MessageHandler {
    inner: Arc<Mutex<MessageHandlerRs>>,
    cached_node_infos: Arc<std::sync::Mutex<Vec<NodeInfo>>>,
}

#[pymethods]
impl MessageHandler {
    /// Waits for the next event from the message handler.
    pub async fn next_event(&self) -> PyResult<Event> {
        let inner = self.inner.clone();
        let cached_node_infos = self.cached_node_infos.clone();
        crate::python::run_on_tokio(async move {
            let mut handler = inner.lock().await;
            let message = handler
                .next_event()
                .await
                .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
            let event = Event::from_rs(message);
            if !matches!(
                event,
                Event::SiPunch(_)
                    | Event::DeviceEvnt { .. }
                    | Event::NodeConnected { .. }
                    | Event::NodeDisconnected { .. }
            ) {
                let snapshot: Vec<NodeInfo> =
                    handler.node_infos().into_iter().map(From::from).collect();
                if let Ok(mut guard) = cached_node_infos.lock() {
                    *guard = snapshot;
                }
            }
            Ok(event)
        })
        .await
    }

    /// Returns the latest cached `NodeInfo` list for all tracked nodes without blocking `next_event`.
    pub fn node_infos(&self) -> Vec<NodeInfo> {
        self.cached_node_infos.lock().map(|guard| guard.clone()).unwrap_or_default()
    }
}

/// A builder to construct `MessageHandler` and `UsbSerialManager`.
#[pyclass(module = "yaroc.rs")]
pub struct MessageHandlerBuilder {
    dns: Vec<(String, MacAddress)>,
    mqtt_configs: Vec<MqttConfig>,
    meshtastic_timeout: Duration,
    enable_meshtastic: bool,
    enable_sportident: bool,
    sportident_factory: Option<Py<PyUsbSerialFactory>>,
    meshtastic_tcp: Option<String>,
    fake_punch_config: Option<FakePunchConfig>,
    timezone: Option<FixedOffset>,
}

#[pymethods]
impl MessageHandlerBuilder {
    #[new]
    pub fn new() -> Self {
        Self {
            dns: Vec::new(),
            mqtt_configs: Vec::new(),
            meshtastic_timeout: Duration::from_secs(600),
            enable_meshtastic: false,
            enable_sportident: false,
            sportident_factory: None,
            meshtastic_tcp: None,
            fake_punch_config: None,
            timezone: None,
        }
    }

    pub fn with_dns(
        mut self_: PyRefMut<'_, Self>,
        dns: Vec<(String, String)>,
    ) -> PyResult<PyRefMut<'_, Self>> {
        self_.dns = dns
            .into_iter()
            .map(|(mac, name)| -> PyResult<(String, MacAddress)> {
                Ok((
                    name,
                    MacAddress::try_from(mac.as_str()).map_err(|_| {
                        PyValueError::new_err(format!("Wrong MAC address format: {mac}"))
                    })?,
                ))
            })
            .collect::<PyResult<Vec<_>>>()?;
        Ok(self_)
    }

    pub fn with_mqtt_configs(
        mut self_: PyRefMut<'_, Self>,
        mqtt_configs: Vec<MqttConfig>,
    ) -> PyRefMut<'_, Self> {
        self_.mqtt_configs = mqtt_configs;
        self_
    }

    pub fn with_meshtastic_timeout(
        mut self_: PyRefMut<'_, Self>,
        timeout: Duration,
    ) -> PyRefMut<'_, Self> {
        self_.meshtastic_timeout = timeout;
        self_
    }

    pub fn with_meshtastic(mut self_: PyRefMut<'_, Self>, enable: bool) -> PyRefMut<'_, Self> {
        self_.enable_meshtastic = enable;
        self_
    }

    pub fn with_sportident(mut self_: PyRefMut<'_, Self>, enable: bool) -> PyRefMut<'_, Self> {
        self_.enable_sportident = enable;
        self_
    }

    pub fn with_sportident_factory<'py>(
        mut self_: PyRefMut<'py, Self>,
        factory: Option<Bound<'py, PyUsbSerialFactory>>,
    ) -> PyRefMut<'py, Self> {
        self_.sportident_factory = factory.map(Bound::unbind);
        self_
    }

    pub fn with_tcp(mut self_: PyRefMut<'_, Self>, host: String) -> PyRefMut<'_, Self> {
        self_.meshtastic_tcp = Some(host);
        self_
    }

    pub fn with_fake_punch(
        mut self_: PyRefMut<'_, Self>,
        interval: Duration,
        card: u32,
        code: u16,
    ) -> PyRefMut<'_, Self> {
        let config = FakePunchConfig {
            interval,
            card,
            code,
        };
        self_.fake_punch_config = Some(config);
        self_
    }

    pub fn with_timezone(
        mut self_: PyRefMut<'_, Self>,
        timezone: FixedOffset,
    ) -> PyRefMut<'_, Self> {
        self_.timezone = Some(timezone);
        self_
    }

    pub fn build(&self, py: Python<'_>) -> MessageHandler {
        let sportident = if let Some(ref factory_py) = self.sportident_factory {
            let factory_bound = factory_py.bind(py);
            let factory = factory_bound.borrow().clone();
            SportIdentConfig::Active(Box::new(factory))
        } else if self.enable_sportident {
            SportIdentConfig::Passive
        } else {
            SportIdentConfig::None
        };
        let usb_serial_config = UsbSerialConfig {
            enable_meshtastic: self.enable_meshtastic,
            sportident,
        };

        let mut builder = MessageHandlerBuilderRs::new()
            .with_dns(self.dns.clone())
            .with_mqtt_configs(
                self.mqtt_configs.iter().map(|config| config.clone().into()).collect(),
            )
            .with_meshtastic_timeout(self.meshtastic_timeout)
            .with_usb_serial_config(usb_serial_config);

        if let Some(ref host) = self.meshtastic_tcp {
            builder = builder.with_tcp(host.clone());
        }

        if let Some(config) = &self.fake_punch_config {
            builder =
                builder.with_fake_punch(config.interval, Some(config.card), Some(config.code));
        }

        if let Some(tz) = self.timezone {
            builder = builder.with_timezone(tz);
        }

        let message_handler_rs = crate::python::get_tokio_rt().block_on(builder.into_future());
        let initial_node_infos =
            message_handler_rs.node_infos().into_iter().map(From::from).collect();
        let inner = Arc::new(Mutex::new(message_handler_rs));
        let cached_node_infos = Arc::new(std::sync::Mutex::new(initial_node_infos));
        MessageHandler {
            inner,
            cached_node_infos,
        }
    }
}
