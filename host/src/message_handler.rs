use chrono::{DateTime, FixedOffset, Local};
use futures::{
    FutureExt as _, StreamExt,
    future::BoxFuture,
    stream::{BoxStream, SelectAll},
};
use log::error;
use meshtastic::protobufs::ServiceEnvelope;
use std::collections::HashSet;
use std::time::Duration;
use tokio_util::sync::DropGuard;

use crate::meshtastic::tcp;
pub use crate::si_uart::FakePunchConfig;
use crate::si_uart::SportIdentMessage;
use crate::usb_serial_manager::UsbSerialManager;
pub use crate::usb_serial_manager::{SportIdentConfig, UsbSerialConfig};
use crate::{
    mqtt::{Message, MqttConfig, MqttReceiver},
    state::{Event, FleetState, NodeInfo},
    system_info::MacAddress,
};
use yaroc_common::punch::SiPunch;

/// Orchestrates the overall message flow.
///
/// This struct is responsible for receiving messages from MQTT, SportIdent and Meshtastic devices,
/// processing them, and maintaining the state of the fleet.
pub struct MessageHandler {
    fleet_state: FleetState,
    mesh_streams: SelectAll<BoxStream<'static, ServiceEnvelope>>,
    si_streams: SelectAll<BoxStream<'static, SportIdentMessage>>,
    /// Multiplexed streams of inbound MQTT messages
    mqtt_streams: SelectAll<BoxStream<'static, crate::Result<Message>>>,
    /// MQTT receivers for forwarding local Meshtastic messages to MQTT
    mqtt_receivers: Vec<MqttReceiver>,
    usb_serial_manager: Option<UsbSerialManager>,
    _usb_drop_guard: Option<DropGuard>,
    timezone: Option<FixedOffset>,
    local_macs: HashSet<MacAddress>,
}

impl MessageHandler {
    /// Returns the current timestamp in the configured timezone, or the system local timezone.
    fn now(&self) -> DateTime<FixedOffset> {
        let now = Local::now();
        match self.timezone {
            Some(tz) => now.with_timezone(&tz),
            None => now.fixed_offset(),
        }
    }

    /// Spawns background tasks for USB serial device management if not already started.
    pub fn init(&mut self) {
        if let Some(usb_manager) = self.usb_serial_manager.take() {
            self._usb_drop_guard = Some(usb_manager.spawn());
        }
    }
    /// Process ServiceEnvelope proto
    async fn process_service_envelope(
        &mut self,
        service_envelope: ServiceEnvelope,
    ) -> crate::Result<Option<Event>> {
        let now = self.now();
        let mac_address = MacAddress::try_from(service_envelope.gateway_id.as_str())?;
        self.local_macs.insert(mac_address);
        for mqtt_receiver in &self.mqtt_receivers {
            let _ = mqtt_receiver
                .publish_meshtastic_service_envelope(service_envelope.clone())
                .await
                .inspect_err(|e| error!("Error while forwarding meshtastic packets: {}", e));
        }
        self.fleet_state.process_mesh_packet(service_envelope, mac_address, now)
    }

    /// Converts a `SportIdentMessage` into an `Event` using the handler's configured timezone.
    fn process_si_message(&self, msg: SportIdentMessage) -> Event {
        match msg {
            SportIdentMessage::RawPunch(raw_punch) => {
                let now = self.now();
                let punch = SiPunch::from_raw(raw_punch, now.date_naive(), now.offset());
                Event::SiPunch(punch)
            }
            SportIdentMessage::DeviceEvent { added, device } => {
                Event::DeviceEvent { added, device }
            }
        }
    }

    /// Returns the current `NodeInfo` summary for a single node by MAC address, if tracked.
    pub fn node_info(&self, mac_address: MacAddress) -> Option<NodeInfo> {
        self.fleet_state.node_info(mac_address)
    }

    /// Returns the current `NodeInfo` summaries for all tracked nodes.
    pub fn node_infos(&self) -> Vec<NodeInfo> {
        self.fleet_state.node_infos()
    }

    /// Returns the next processed event from the active event sources.
    ///
    /// This function asynchronously polls multiple message streams (MQTT background tasks, Meshtastic
    /// packet receiver stream, SportIdent event stream, and node connectivity/timeout events) using
    /// `tokio::select!`. It returns the first successfully decoded and processed `Event`.
    ///
    /// # Errors
    ///
    /// Returns an error if any of the underlying event parsing or state updates fail.
    pub async fn next_event(&mut self) -> crate::Result<Event> {
        self.init();
        loop {
            if let Some(event) = self.fleet_state.pop_pending_event() {
                return Ok(event);
            }
            tokio::select! {
                Some(mqtt_message) = self.mqtt_streams.next(), if !self.mqtt_streams.is_empty() => {
                    let mqtt_message = mqtt_message?;
                    // Instead of ignoring these packets, we could consider unsubscribing from
                    // these topics.
                    if self.local_macs.contains(&mqtt_message.mac_address()) {
                        continue;
                    }
                    if let Some(message) = self.fleet_state.process_mqtt_message(mqtt_message)? {
                        return Ok(message);
                    }
                }
                Some(service_envelope) = self.mesh_streams.next(), if !self.mesh_streams.is_empty() => {
                    if let Some(event) = self.process_service_envelope(service_envelope).await? {
                        return Ok(event);
                    }
                }
                Some(si_msg) = self.si_streams.next(), if !self.si_streams.is_empty() => {
                    return Ok(self.process_si_message(si_msg));
                }
                event = self.fleet_state.next_timer_event() => {
                    return Ok(event);
                }
                else => {
                    error!("Channel closed unexpectedly, this is a bug and it shouldn't happen.");
                }
            }
        }
    }
}

/// A builder to construct `MessageHandler` using the builder pattern.
pub struct MessageHandlerBuilder {
    dns: Vec<(String, MacAddress)>,
    mqtt_configs: Vec<MqttConfig>,
    cellular_timeout: Duration,
    meshtastic_timeout: Duration,
    fake_punch_config: Option<FakePunchConfig>,
    config: UsbSerialConfig,
    meshtastic_tcp: Option<String>,
    timezone: Option<FixedOffset>,
}

impl Default for MessageHandlerBuilder {
    fn default() -> Self {
        Self {
            dns: Vec::new(),
            mqtt_configs: Vec::new(),
            cellular_timeout: Duration::from_secs(120),
            meshtastic_timeout: Duration::from_secs(600),
            config: UsbSerialConfig::default(),
            meshtastic_tcp: None,
            fake_punch_config: None,
            timezone: None,
        }
    }
}

impl MessageHandlerBuilder {
    /// Creates a new `MessageHandlerBuilder` with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the DNS records for node name resolution.
    pub fn with_dns(mut self, dns: Vec<(String, MacAddress)>) -> Self {
        self.dns = dns;
        self
    }

    /// Sets the MQTT configs to subscribe to.
    pub fn with_mqtt_configs(mut self, configs: Vec<MqttConfig>) -> Self {
        self.mqtt_configs = configs;
        self
    }

    /// Sets the cellular node timeout.
    pub fn with_cellular_timeout(mut self, timeout: Duration) -> Self {
        self.cellular_timeout = timeout;
        self
    }

    /// Sets the Meshtastic node timeout.
    pub fn with_meshtastic_timeout(mut self, timeout: Duration) -> Self {
        self.meshtastic_timeout = timeout;
        self
    }

    /// Sets the USB serial configuration.
    pub fn with_usb_serial_config(mut self, config: UsbSerialConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets the Meshtastic TCP connection host.
    pub fn with_tcp(mut self, host: String) -> Self {
        self.meshtastic_tcp = Some(host);
        self
    }

    /// Sets the interval for sending fake punches (optional).
    pub fn with_fake_punch(
        mut self,
        interval: Duration,
        card: Option<u32>,
        code: Option<u16>,
    ) -> Self {
        let config = FakePunchConfig {
            interval,
            card: card.unwrap_or(46283),
            code: code.unwrap_or(47),
        };
        self.fake_punch_config = Some(config);
        self
    }

    /// Sets the timezone offset to use.
    pub fn with_timezone(mut self, timezone: FixedOffset) -> Self {
        self.timezone = Some(timezone);
        self
    }

    /// Builds the `MessageHandler`.
    pub fn build(self) -> MessageHandler {
        let macs = self.dns.iter().map(|(_, mac)| mac);
        let mut mqtt_streams = SelectAll::new();
        let mut mqtt_receivers = Vec::with_capacity(self.mqtt_configs.len());
        for config in self.mqtt_configs {
            let (receiver, stream) = MqttReceiver::new(config, macs.clone());
            mqtt_receivers.push(receiver);
            mqtt_streams.push(stream.boxed());
        }

        let (usb_serial_manager, usb_mesh_stream, usb_si_stream) =
            UsbSerialManager::from_config(self.config);

        let mut mesh_streams = SelectAll::new();
        if let Some(host) = self.meshtastic_tcp {
            mesh_streams.push(tcp::into_stream(host).boxed());
        }
        if let Some(stream) = usb_mesh_stream {
            mesh_streams.push(stream.boxed());
        }

        let mut si_streams = SelectAll::new();
        if let Some(fake_punch_config) = self.fake_punch_config {
            si_streams.push(fake_punch_config.into_stream().boxed());
        }
        if let Some(stream) = usb_si_stream {
            si_streams.push(stream.boxed());
        }

        let mut fleet_state = FleetState::new(self.dns)
            .with_cellular_timeout(self.cellular_timeout)
            .with_meshtastic_timeout(self.meshtastic_timeout);
        if let Some(timezone) = self.timezone {
            fleet_state = fleet_state.with_timezone(timezone);
        }

        MessageHandler {
            fleet_state,
            mesh_streams,
            si_streams,
            mqtt_streams,
            mqtt_receivers,
            usb_serial_manager,
            _usb_drop_guard: None,
            timezone: self.timezone,
            local_macs: HashSet::new(),
        }
    }
}

impl IntoFuture for MessageHandlerBuilder {
    type Output = MessageHandler;
    type IntoFuture = BoxFuture<'static, MessageHandler>;

    fn into_future(self) -> Self::IntoFuture {
        async move {
            let mut handler = self.build();
            handler.init();
            handler
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yaroc_common::punch::SiPunchMode;

    use chrono::{DateTime, Local};
    use futures::Stream;
    use meshtastic::protobufs::PortNum;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use tokio::time::timeout;
    use tokio_stream::wrappers::UnboundedReceiverStream;
    use yaroc_common::punch::RawPunch;

    use crate::test_utils::punches_bytes;

    type TestChannels = (
        MessageHandler,
        UnboundedSender<SportIdentMessage>,
        UnboundedSender<ServiceEnvelope>,
        UnboundedSender<crate::Result<Message>>,
    );

    impl MessageHandler {
        /// Converts an `UnboundedReceiver` into a `Stream`.
        fn rx_into_stream<T: Send + 'static>(rx: UnboundedReceiver<T>) -> impl Stream<Item = T> {
            UnboundedReceiverStream::new(rx)
        }

        /// Creates a handler tailored for testing, bypassing factories and exposing senders directly.
        pub fn new_for_test() -> TestChannels {
            let (mesh_packet_tx, mesh_packet_rx) = unbounded_channel();
            let (punch_tx, punch_rx) = unbounded_channel();
            let (mqtt_tx, mqtt_rx) = unbounded_channel();
            let mut mqtt_streams = SelectAll::new();
            mqtt_streams.push(Self::rx_into_stream(mqtt_rx).boxed());
            let mesh_streams = SelectAll::from_iter([Self::rx_into_stream(mesh_packet_rx).boxed()]);
            let si_streams = SelectAll::from_iter([Self::rx_into_stream(punch_rx).boxed()]);
            let handler = Self {
                fleet_state: FleetState::new(vec![]),
                mesh_streams,
                si_streams,
                mqtt_streams,
                mqtt_receivers: Vec::new(),
                usb_serial_manager: None,
                _usb_drop_guard: None,
                timezone: None,
                local_macs: HashSet::new(),
            };
            (handler, punch_tx, mesh_packet_tx, mqtt_tx)
        }
    }

    #[tokio::test]
    async fn test_message_handler_punch_event() {
        let (mut handler, punch_tx, _mesh_tx, _mqtt_tx) = MessageHandler::new_for_test();

        let mut raw_punch: RawPunch = [0; 20];
        raw_punch[0..3].copy_from_slice(&[1, 2, 3]);
        punch_tx.send(SportIdentMessage::RawPunch(raw_punch)).unwrap();

        let event = timeout(Duration::from_secs(1), handler.next_event())
            .await
            .expect("next_event timed out")
            .expect("next_event failed");

        match event {
            Event::SiPunch(punch) => assert_eq!(punch.raw, raw_punch),
            _ => panic!("Expected Event::SiPunch"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_fake_punch() {
        let mut handler = MessageHandlerBuilder::new()
            .with_fake_punch(Duration::from_millis(10), None, None)
            .await;

        let event = timeout(Duration::from_secs(1), handler.next_event())
            .await
            .expect("next_event timed out")
            .expect("next_event failed");

        match event {
            Event::SiPunch(punch) => {
                assert_eq!(punch.card, 46283);
                assert_eq!(punch.code, 47);
            }
            _ => panic!("Expected Event::SiPunch"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_fake_punch_custom() {
        let mut handler = MessageHandlerBuilder::new()
            .with_fake_punch(Duration::from_millis(10), Some(12345), Some(56))
            .await;

        let event = timeout(Duration::from_secs(1), handler.next_event())
            .await
            .expect("next_event timed out")
            .expect("next_event failed");

        match event {
            Event::SiPunch(punch) => {
                assert_eq!(punch.card, 12345);
                assert_eq!(punch.code, 56);
            }
            _ => panic!("Expected Event::SiPunch"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_device_event() {
        let (mut handler, punch_tx, _mesh_tx, _mqtt_tx) = MessageHandler::new_for_test();

        punch_tx
            .send(SportIdentMessage::DeviceEvent {
                added: true,
                device: "/dev/ttyUSB0".to_owned(),
            })
            .unwrap();

        let event = timeout(Duration::from_secs(1), handler.next_event())
            .await
            .expect("next_event timed out")
            .expect("next_event failed");

        match event {
            Event::DeviceEvent { added, device } => {
                assert!(added);
                assert_eq!(device, "/dev/ttyUSB0");
            }
            _ => panic!("Expected Event::DeviceEvent"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_mqtt_punch() {
        let (mut handler, _punch_tx, _mesh_tx, mqtt_tx) = MessageHandler::new_for_test();

        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control).raw;
        let buf = punches_bytes(&[&punch]);

        mqtt_tx
            .send(Ok(crate::mqtt::Message::Punches(
                MacAddress::default(),
                Local::now(),
                buf,
            )))
            .unwrap();

        let event = timeout(Duration::from_secs(1), handler.next_event())
            .await
            .expect("next_event timed out")
            .expect("next_event failed");

        match event {
            Event::SiPunches(punch_logs) => {
                assert_eq!(punch_logs.len(), 1);
                assert_eq!(punch_logs[0].punch.code, 47);
                assert_eq!(punch_logs[0].punch.card, 1715004);
            }
            _ => panic!("Expected Event::SiPunches"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_builder_timezone_mqtt_punch() {
        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+02:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control).raw;
        let buf = punches_bytes(&[&punch]);

        let tz = FixedOffset::west_opt(5 * 3600).unwrap();
        let now = DateTime::parse_from_rfc3339("2023-11-23T17:05:00+02:00")
            .unwrap()
            .with_timezone(&Local);
        let mut handler = MessageHandlerBuilder::new().with_timezone(tz).build();
        let event = handler
            .fleet_state
            .process_mqtt_message(crate::mqtt::Message::Punches(
                MacAddress::default(),
                now,
                buf,
            ))
            .expect("process_mqtt_message failed")
            .expect("expected an Event");

        match event {
            Event::SiPunches(punch_logs) => {
                assert_eq!(punch_logs.len(), 1);
                assert_eq!(
                    punch_logs[0].punch.time.to_rfc3339(),
                    "2023-11-23T10:00:03.792968750-05:00"
                );
            }
            _ => panic!("Expected Event::SiPunches"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_builder_default_timezone_preserves_local_offset() {
        let mut handler = MessageHandlerBuilder::new().build();

        for rfc3339 in ["2026-01-15T12:00:00Z", "2026-07-15T12:00:00Z"] {
            let local_now = DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&Local);
            let expected_offset = *local_now.fixed_offset().offset();
            let punch_time = DateTime::parse_from_rfc3339("2026-01-15T10:00:03.793+00:00").unwrap();
            let punch =
                SiPunch::new_send_last_record(1715004, 47, punch_time, SiPunchMode::Control).raw;
            let buf = punches_bytes(&[&punch]);

            let event = handler
                .fleet_state
                .process_mqtt_message(crate::mqtt::Message::Punches(
                    MacAddress::default(),
                    local_now,
                    buf,
                ))
                .expect("process_mqtt_message failed")
                .expect("expected an Event");

            let Event::SiPunches(punch_logs) = event else {
                panic!("Expected Event::SiPunches");
            };
            assert_eq!(punch_logs[0].punch.time.offset(), &expected_offset);
        }
    }

    #[tokio::test]
    async fn test_message_handler_encrypted_mesh_ignored() {
        let (mut handler, punch_tx, mesh_tx, _mqtt_tx) = MessageHandler::new_for_test();

        let encrypted_envelope =
            crate::test_utils::encrypted_service_envelope(0xdeadbeef, vec![1, 2, 3], "!12345678");

        // Send the encrypted envelope. It should be ignored.
        mesh_tx.send(encrypted_envelope).unwrap();

        // Send a device event right after, which should be processed.
        punch_tx
            .send(SportIdentMessage::DeviceEvent {
                added: true,
                device: "/dev/ttyUSB0".to_owned(),
            })
            .unwrap();

        // The next_event call should return the device event, skipping the encrypted packet.
        let event = timeout(Duration::from_secs(1), handler.next_event())
            .await
            .expect("next_event timed out")
            .expect("next_event failed");

        match event {
            Event::DeviceEvent { added, device } => {
                assert!(added);
                assert_eq!(device, "/dev/ttyUSB0");
            }
            _ => panic!("Expected Event::DeviceEvent"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_decrypted_mesh_packet() {
        let (mut handler, _punch_tx, mesh_tx, _mqtt_tx) = MessageHandler::new_for_test();

        let time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03+01:00").unwrap();
        let punch = SiPunch::new_send_last_record(1715004, 47, time, SiPunchMode::Control).raw;

        let envelope = crate::test_utils::decoded_service_envelope(
            0xdeadbeef,
            PortNum::SerialApp,
            punch.to_vec(),
            "!12345678",
        );

        // Send the decoded (decrypted) envelope. It should be processed successfully.
        mesh_tx.send(envelope).unwrap();

        let event = timeout(Duration::from_secs(1), handler.next_event())
            .await
            .expect("next_event timed out")
            .expect("next_event failed");

        match event {
            Event::SiPunchesMeshtastic(punches, _envelope) => {
                assert_eq!(punches.len(), 1);
                assert_eq!(punches[0].punch.code, 47);
                assert_eq!(punches[0].punch.card, 1715004);
            }
            _ => panic!("Expected Event::SiPunchesMeshtastic"),
        }
    }

    #[tokio::test]
    async fn test_message_handler_drains_transition_events_in_causal_order() {
        let (mut handler, _punch_tx, _mesh_tx, mqtt_tx) = MessageHandler::new_for_test();
        let mac = MacAddress::default();
        let mch = crate::test_utils::mini_call_home_bytes(Default::default());
        let disc = crate::test_utils::disconnected_bytes("Unknown");

        // Buffer both messages before polling so tokio::select! would see mqtt_streams ready
        mqtt_tx
            .send(Ok(crate::mqtt::Message::CellularStatus(
                mac,
                Local::now(),
                mch,
            )))
            .unwrap();
        mqtt_tx
            .send(Ok(crate::mqtt::Message::CellularStatus(
                mac,
                Local::now(),
                disc,
            )))
            .unwrap();

        let e1 = timeout(Duration::from_secs(1), handler.next_event()).await.unwrap().unwrap();
        assert!(matches!(e1, Event::CellularLog(_)));

        let e2 = timeout(Duration::from_secs(1), handler.next_event()).await.unwrap().unwrap();
        assert!(matches!(e2, Event::NodeConnected { mac_address, .. } if mac_address == mac));

        let e3 = timeout(Duration::from_secs(1), handler.next_event()).await.unwrap().unwrap();
        assert!(matches!(e3, Event::CellularLog(_)));

        let e4 = timeout(Duration::from_secs(1), handler.next_event()).await.unwrap().unwrap();
        assert!(matches!(e4, Event::NodeDisconnected { mac_address, .. } if mac_address == mac));
    }

    async fn setup_e2e_mqtt() -> (
        crate::mqtt::test_broker::FakeMqttBroker,
        crate::mqtt::MqttClient,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
        tokio::sync::mpsc::UnboundedReceiver<Event>,
        MacAddress,
    ) {
        let broker = crate::mqtt::test_broker::FakeMqttBroker::start().await;
        let mac = MacAddress::Full(0x001122334455);
        let cfg = MqttConfig {
            url: "127.0.0.1".to_owned(),
            port: broker.port,
            ..Default::default()
        };
        let mut handler = MessageHandlerBuilder::new()
            .with_dns(vec![("ctrl1".to_owned(), mac)])
            .with_mqtt_configs(vec![cfg.clone()])
            .build();
        let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
        let handler_task = tokio::spawn(async move {
            while let Ok(ev) = handler.next_event().await {
                if event_tx.send(ev).is_err() {
                    break;
                }
            }
        });

        let client =
            crate::mqtt::MqttClient::new("ctrl1", "001122334455", cfg, Duration::from_millis(10));
        let client_task = tokio::spawn({
            let client = client.clone();
            async move { client.run_loop().await }
        });

        broker.wait_for_subscriptions(3, Duration::from_secs(2)).await;
        broker.wait_for_connections(2, Duration::from_secs(2)).await;
        (broker, client, client_task, handler_task, event_rx, mac)
    }

    #[tokio::test]
    async fn test_e2e_mqtt_client_to_message_handler_punch_and_status() {
        let (_broker, client, client_task, handler_task, mut event_rx, mac) =
            setup_e2e_mqtt().await;

        let punch_time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+01:00").unwrap();
        let raw = SiPunch::new_send_last_record(1715004, 47, punch_time, SiPunchMode::Control).raw;
        client.publish_punch(&raw, "001122334455").await.unwrap();

        let e1 = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        match e1 {
            Event::SiPunches(logs) => {
                assert_eq!(logs.len(), 1);
                assert_eq!(logs[0].punch.card, 1715004);
                assert_eq!(logs[0].punch.code, 47);
            }
            other => panic!("Expected Event::SiPunches, got {other:?}"),
        }
        let e2 = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(
            e2,
            Event::NodeConnected { mac_address, name } if mac_address == mac && name == "ctrl1"
        ));

        let mch = crate::test_utils::mini_call_home_bytes(Default::default());
        client.publish_status(mch, "001122334455").await.unwrap();
        let e3 = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(e3, Event::CellularLog(_)));

        client_task.abort();
        handler_task.abort();
    }

    #[tokio::test]
    async fn test_e2e_mqtt_client_abrupt_disconnect_triggers_last_will() {
        let (_broker, client, client_task, handler_task, mut event_rx, mac) =
            setup_e2e_mqtt().await;

        let punch_time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+01:00").unwrap();
        let raw = SiPunch::new_send_last_record(1715004, 47, punch_time, SiPunchMode::Control).raw;
        client.publish_punch(&raw, "001122334455").await.unwrap();

        // Drain SiPunches + NodeConnected
        let _ = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        let connected = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(connected, Event::NodeConnected { .. }));

        // Abrupt close without DISCONNECT triggers broker Last Will
        client_task.abort();
        let _ = client_task.await;
        drop(client);

        let disc_log = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(disc_log, Event::CellularLog(_)));
        let disc_ev = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(
            disc_ev,
            Event::NodeDisconnected { mac_address, name } if mac_address == mac && name == "ctrl1"
        ));

        handler_task.abort();
    }

    #[tokio::test]
    async fn test_e2e_mqtt_client_graceful_disconnect_suppresses_last_will() {
        let (broker, client, client_task, handler_task, mut event_rx, _mac) =
            setup_e2e_mqtt().await;

        let punch_time = DateTime::parse_from_rfc3339("2023-11-23T10:00:03.793+01:00").unwrap();
        let raw = SiPunch::new_send_last_record(1715004, 47, punch_time, SiPunchMode::Control).raw;
        client.publish_punch(&raw, "001122334455").await.unwrap();

        // Drain SiPunches + NodeConnected
        let _ = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        let connected = timeout(Duration::from_secs(2), event_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(connected, Event::NodeConnected { .. }));

        // Graceful MQTT DISCONNECT suppresses the broker's Last Will
        client.disconnect().await.unwrap();
        broker.wait_for_disconnects(1, Duration::from_secs(2)).await;
        client_task.abort();
        let _ = client_task.await;
        drop(client);

        assert!(timeout(Duration::from_millis(150), event_rx.recv()).await.is_err());

        handler_task.abort();
    }
}
