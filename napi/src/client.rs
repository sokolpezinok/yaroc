use napi::bindgen_prelude::*;
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use yaroc_receiver::message_handler::{MessageHandler, MessageHandlerBuilder};
use yaroc_receiver::mqtt::MqttConfig as MqttConfigRs;
use yaroc_receiver::state::Event as EventRs;

use crate::config::{DnsEntry, MqttConfig, parse_dns_entries, parse_timezone};
use crate::events::NodeCache;
use crate::status::NodeInfo;

type EventTsfn = ThreadsafeFunction<Result<serde_json::Value>, (), serde_json::Value>;

/// MQTT client that connects to configured brokers and streams YAROC events to JavaScript.
#[napi]
pub struct MqttClient {
    dns: Vec<DnsEntry>,
    mqtt_configs: Vec<MqttConfig>,
    timezone: Option<String>,
    cellular_timeout_secs: Option<u32>,
    meshtastic_timeout_secs: Option<u32>,
    cancel_token: CancellationToken,
    node_cache: Arc<NodeCache>,
}

#[napi]
impl MqttClient {
    /// Creates a new `MqttClient`.
    ///
    /// @param dns - DNS entries mapping node names to MAC addresses.
    /// @param mqttConfigs - MQTT broker configurations to subscribe to.
    /// @param timezone - Optional IANA timezone or fixed offset (e.g. `"Europe/Bratislava"` or `"+02:00"`).
    /// @param cellularTimeoutSecs - Cellular node timeout in seconds. Defaults to `120`.
    /// @param meshtasticTimeoutSecs - Meshtastic node timeout in seconds. Defaults to `600`.
    #[napi(constructor)]
    pub fn new(
        dns: Vec<DnsEntry>,
        mqtt_configs: Vec<MqttConfig>,
        timezone: Option<String>,
        cellular_timeout_secs: Option<u32>,
        meshtastic_timeout_secs: Option<u32>,
    ) -> Self {
        Self {
            dns,
            mqtt_configs,
            timezone,
            cellular_timeout_secs,
            meshtastic_timeout_secs,
            cancel_token: CancellationToken::new(),
            node_cache: Arc::new(NodeCache::default()),
        }
    }

    /// Starts the MQTT client and invokes `callback` for each event or error.
    ///
    /// Emits `{ status: 'initialized' }` once the underlying handler is ready.
    #[napi]
    pub fn start(
        &mut self,
        #[napi(ts_arg_type = "(err: Error | null, event: YarocEvent) => void")] callback: Function<
            '_,
            serde_json::Value,
            (),
        >,
    ) -> Result<()> {
        let tsfn: EventTsfn = callback
            .build_threadsafe_function::<Result<serde_json::Value>>()
            .callee_handled::<true>()
            .build_callback(|ctx| ctx.value)?;

        let _ = env_logger::builder()
            .filter_level(log::LevelFilter::Debug)
            .filter_module("rumqttc::state", log::LevelFilter::Info)
            .format_timestamp_millis()
            .try_init();

        let dns = self.dns.clone();
        let mqtt_configs = self.mqtt_configs.clone();
        let cancel_token = self.cancel_token.clone();
        let timezone = self.timezone.clone();
        let cellular_timeout_secs = self.cellular_timeout_secs;
        let meshtastic_timeout_secs = self.meshtastic_timeout_secs;
        let node_cache = self.node_cache.clone();

        napi::bindgen_prelude::spawn(async move {
            let builder = match build_handler(
                dns,
                mqtt_configs,
                timezone,
                cellular_timeout_secs,
                meshtastic_timeout_secs,
            ) {
                Ok(builder) => builder,
                Err(err) => {
                    emit_error(&tsfn, err);
                    return;
                }
            };

            let mut handler = builder.await;
            let init_status = serde_json::json!({
                "status": "initialized"
            });
            tsfn.call(Ok(Ok(init_status)), ThreadsafeFunctionCallMode::Blocking);

            cancel_token
                .run_until_cancelled(async move {
                    loop {
                        match handler.next_event().await {
                            Ok(event) => handle_event(&handler, event, &node_cache, &tsfn),
                            Err(err) => emit_error(&tsfn, err),
                        }
                    }
                })
                .await;
        });

        Ok(())
    }

    /// Returns the latest cached `NodeInfo` for the given MAC address, or `null` if unknown or invalid.
    ///
    /// @param macAddress - Node MAC address string.
    #[napi]
    pub fn get_node_info(&self, mac_address: String) -> Option<NodeInfo> {
        self.node_cache.get(&mac_address)
    }

    /// Returns the latest cached `NodeInfo` for all tracked nodes.
    #[napi]
    pub fn get_node_infos(&self) -> Vec<NodeInfo> {
        self.node_cache.get_all()
    }

    /// Stops the MQTT client and cancels its background event loop.
    #[napi]
    pub fn stop(&mut self) {
        self.cancel_token.cancel();
    }
}

fn emit_error(tsfn: &EventTsfn, err: impl std::fmt::Display) {
    let napi_err = napi::Error::from_reason(err.to_string());
    tsfn.call(Ok(Err(napi_err)), ThreadsafeFunctionCallMode::Blocking);
}

fn build_handler(
    dns: Vec<DnsEntry>,
    mqtt_configs: Vec<MqttConfig>,
    timezone: Option<String>,
    cellular_timeout_secs: Option<u32>,
    meshtastic_timeout_secs: Option<u32>,
) -> std::result::Result<MessageHandlerBuilder, String> {
    let dns = parse_dns_entries(dns)?;
    let mqtt_configs = mqtt_configs.into_iter().map(MqttConfigRs::from).collect::<Vec<_>>();

    let mut builder = MessageHandlerBuilder::new().with_dns(dns).with_mqtt_configs(mqtt_configs);
    if let Some(secs) = cellular_timeout_secs {
        builder = builder.with_cellular_timeout(Duration::from_secs(u64::from(secs)));
    }
    if let Some(secs) = meshtastic_timeout_secs {
        builder = builder.with_meshtastic_timeout(Duration::from_secs(u64::from(secs)));
    }
    if let Some(tz_str) = timezone {
        builder = builder.with_timezone(parse_timezone(&tz_str)?);
    }
    Ok(builder)
}

fn handle_event(
    handler: &MessageHandler,
    event: EventRs,
    node_cache: &NodeCache,
    tsfn: &EventTsfn,
) {
    if let Some(js_event) = node_cache.process_event(|mac| handler.node_info(mac), event) {
        match serde_json::to_value(&js_event) {
            Ok(js_val) => {
                // TODO: emit Vec<SiPunchLog> as multiple events
                tsfn.call(Ok(Ok(js_val)), ThreadsafeFunctionCallMode::Blocking);
            }
            Err(err) => emit_error(tsfn, format!("Failed to serialize YarocEvent: {err}")),
        }
    }
}
