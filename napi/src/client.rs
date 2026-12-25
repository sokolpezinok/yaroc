use log::error;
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

    #[napi]
    pub fn start(
        &mut self,
        #[napi(ts_arg_type = "(err: Error | null, event: YarocEvent) => void")] callback: Function<
            '_,
            serde_json::Value,
            (),
        >,
    ) -> Result<()> {
        let tsfn: ThreadsafeFunction<Result<serde_json::Value>, (), serde_json::Value> = callback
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
            let dns = match parse_dns_entries(dns) {
                Ok(parsed_dns) => parsed_dns,
                Err(err) => {
                    error!("{err}");
                    let napi_err = napi::Error::from_reason(err);
                    tsfn.call(Ok(Err(napi_err)), ThreadsafeFunctionCallMode::Blocking);
                    return;
                }
            };

            let mqtt_configs = mqtt_configs.into_iter().map(MqttConfigRs::from).collect::<Vec<_>>();

            let mut builder =
                MessageHandlerBuilder::new().with_dns(dns).with_mqtt_configs(mqtt_configs);

            if let Some(secs) = cellular_timeout_secs {
                builder = builder.with_cellular_timeout(Duration::from_secs(u64::from(secs)));
            }
            if let Some(secs) = meshtastic_timeout_secs {
                builder = builder.with_meshtastic_timeout(Duration::from_secs(u64::from(secs)));
            }

            if let Some(ref tz_str) = timezone {
                match parse_timezone(tz_str) {
                    Ok(parsed_tz) => {
                        builder = builder.with_timezone(parsed_tz);
                    }
                    Err(err) => {
                        error!("{err}");
                        let napi_err = napi::Error::from_reason(err);
                        tsfn.call(Ok(Err(napi_err)), ThreadsafeFunctionCallMode::Blocking);
                        return;
                    }
                }
            }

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
                            Err(err) => {
                                error!("{err}");
                                let napi_err = napi::Error::from_reason(err.to_string());
                                tsfn.call(Ok(Err(napi_err)), ThreadsafeFunctionCallMode::Blocking);
                            }
                        }
                    }
                })
                .await;
        });

        Ok(())
    }

    #[napi]
    pub fn get_node_info(&self, mac_address: String) -> Option<NodeInfo> {
        self.node_cache.get(&mac_address)
    }

    #[napi]
    pub fn stop(&mut self) {
        self.cancel_token.cancel();
    }
}

fn handle_event(
    handler: &MessageHandler,
    event: EventRs,
    node_cache: &NodeCache,
    tsfn: &ThreadsafeFunction<Result<serde_json::Value>, (), serde_json::Value>,
) {
    for js_event in node_cache.process_event(|mac| handler.node_info(mac), event) {
        match serde_json::to_value(&js_event) {
            Ok(js_val) => {
                // TODO: emit Vec<SiPunchLog> as multiple events
                tsfn.call(Ok(Ok(js_val)), ThreadsafeFunctionCallMode::Blocking);
            }
            Err(err) => error!("Failed to serialize YarocEvent: {err}"),
        }
    }
}
