use std::time::Duration;

use chrono::{DateTime, Local};
use futures::Stream;
use log::{error, info, warn};
use meshtastic::protobufs::ServiceEnvelope;
use prost::Message as _;
use rumqttc::{AsyncClient, Event, Packet, Publish, QoS};
use uuid::Uuid;

use yaroc_common::error::Error;

use crate::meshtastic::{MESHTASTIC_MQTT_PREFIX, MeshtasticLog, SERIAL_APP};
use crate::system_info::MacAddress;

use super::{
    Message, MqttConfig, encode_disconnected_status, punch_topic, status_topic, will_topic,
};

/// Builds the list of MQTT topics to subscribe to for the given MAC addresses.
fn topics<'a, I: Iterator<Item = &'a MacAddress>>(
    macs: I,
    meshtastic_channel: Option<&str>,
) -> Vec<String> {
    let mut topics = Vec::new();
    for mac in macs {
        if mac.is_full() {
            let mac_str = mac.to_string();
            topics.push(status_topic(&mac_str));
            topics.push(punch_topic(&mac_str));
            topics.push(will_topic(&mac_str));
        } else {
            topics.push(format!("yar/2/e/serial/!{mac}"));
            if let Some(meshtastic_channel) = meshtastic_channel {
                topics.push(format!("yar/2/e/{meshtastic_channel}/!{mac}"));
            }
        }
    }
    topics
}

/// An MQTT receiver that handles subscriptions and listens for incoming messages.
#[derive(Clone)]
pub struct MqttReceiver {
    client: AsyncClient,
}

/// Internal state for processing MQTT events in the incoming message stream.
struct MqttStreamHandler {
    client: AsyncClient,
    topics: Vec<String>,
    url: String,
    #[cfg(test)]
    /// An optional fixed timestamp to override `Local::now()` for deterministic testing.
    test_now: Option<DateTime<Local>>,
}

impl MqttStreamHandler {
    /// Processes rumqttc::Event.
    async fn process_mqtt_event(
        &mut self,
        event: rumqttc::Event,
    ) -> Option<crate::Result<Message>> {
        let now = {
            #[cfg(test)]
            {
                self.test_now.unwrap_or_else(Local::now)
            }
            #[cfg(not(test))]
            {
                Local::now()
            }
        };
        match event {
            Event::Incoming(Packet::Publish(Publish { payload, topic, .. })) => {
                return Some(MqttReceiver::process_incoming(now, &topic, &payload));
            }
            Event::Incoming(Packet::Disconnect) => {
                warn!("MQTT Disconnected");
            }
            Event::Incoming(Packet::ConnAck(_)) => {
                info!("Connected to MQTT server {}", self.url);
                for topic in &self.topics {
                    self.client.subscribe(topic, QoS::AtMostOnce).await.unwrap();
                }
            }
            _ => {} // Ignored
        }
        None
    }
}

impl MqttReceiver {
    /// Creates a new `MqttReceiver` instance and an incoming message stream by connecting to the
    /// broker specified in `config` and subscribing to topics corresponding to the provided MAC addresses.
    pub fn new<'a, I: Iterator<Item = &'a MacAddress>>(
        config: MqttConfig,
        macs: I,
    ) -> (
        Self,
        impl Stream<Item = crate::Result<Message>> + Send + 'static,
    ) {
        Self::new_with_reconnect_delay(config, macs, Duration::from_secs(5))
    }

    pub(crate) fn new_with_reconnect_delay<'a, I: Iterator<Item = &'a MacAddress>>(
        config: MqttConfig,
        macs: I,
        reconnect_delay: Duration,
    ) -> (
        Self,
        impl Stream<Item = crate::Result<Message>> + Send + 'static,
    ) {
        let client_id = format!("yaroc-{}", Uuid::new_v4());
        let mqttoptions = config.to_mqtt_options(client_id);

        let (client, event_loop) = AsyncClient::new(mqttoptions, 128);
        let topics = topics(macs, config.meshtastic_channel.as_deref());

        let receiver = Self {
            client: client.clone(),
        };

        let stream_handler = MqttStreamHandler {
            client,
            url: config.url,
            topics,
            #[cfg(test)]
            test_now: None,
        };
        let stream = futures::stream::unfold(
            (event_loop, stream_handler),
            move |(mut event_loop, mut handler)| async move {
                loop {
                    let Ok(event) = event_loop.poll().await else {
                        error!("MQTT Connection error");
                        // TODO: consider also exponential backoff up to the "keep alive" value.
                        tokio::time::sleep(reconnect_delay).await;
                        continue;
                    };
                    if let Some(msg) = handler.process_mqtt_event(event).await {
                        return Some((msg, (event_loop, handler)));
                    }
                }
            },
        );

        (receiver, stream)
    }

    /// Parses a cellular MQTT topic (`"yar/<mac>/<subtopic>"`) into its MAC address and subtopic.
    fn parse_cell_topic(topic: &str) -> crate::Result<(MacAddress, &str)> {
        let rest = topic.strip_prefix("yar/").ok_or(Error::ParseError)?;
        let (mac_str, subtopic) = rest.split_once('/').ok_or(Error::ParseError)?;
        match MacAddress::try_from(mac_str)? {
            mac @ MacAddress::Full(_) if !mac_str.starts_with('!') => Ok((mac, subtopic)),
            _ => Err(Error::ParseError.into()),
        }
    }

    /// Extracts the cellular MAC address from the topic name.
    #[cfg(test)]
    fn extract_cell_mac(topic: &str) -> crate::Result<MacAddress> {
        Self::parse_cell_topic(topic).map(|(mac, _)| mac)
    }

    /// Extracts the Meshtastic node MAC address from the topic name.
    fn extract_msh_mac(topic: &str) -> crate::Result<MacAddress> {
        let (_, mac_str) = topic.rsplit_once("/!").ok_or(Error::ParseError)?;
        match MacAddress::try_from(mac_str)? {
            mac @ MacAddress::Meshtastic(_) => Ok(mac),
            MacAddress::Full(_) => Err(Error::ParseError.into()),
        }
    }

    /// Processes an incoming MQTT message payload and topic, converting it into a structured `Message`.
    fn process_incoming(
        now: DateTime<Local>,
        topic: &str,
        payload: &[u8],
    ) -> crate::Result<Message> {
        if let Some(topic) = topic.strip_prefix(MESHTASTIC_MQTT_PREFIX) {
            let recv_mac_address = Self::extract_msh_mac(topic)?;
            if matches!(topic.split_once('/'), Some(("serial", _))) {
                Ok(Message::MeshtasticSerial(
                    recv_mac_address,
                    now,
                    payload.into(),
                ))
            } else {
                Ok(Message::MeshtasticStatus(
                    recv_mac_address,
                    now,
                    payload.into(),
                ))
            }
        } else {
            let (mac_address, subtopic) = Self::parse_cell_topic(topic)?;
            match subtopic {
                "status" => Ok(Message::CellularStatus(mac_address, now, payload.into())),
                "p" => Ok(Message::Punches(mac_address, now, payload.into())),
                "will" => {
                    let client_name = str::from_utf8(payload).map_err(|_| Error::ParseError)?;
                    let payload = encode_disconnected_status(client_name);
                    Ok(Message::CellularStatus(mac_address, now, payload))
                }
                _ => Err(Error::ValueError.into()),
            }
        }
    }

    /// Publish meshtastic service envelope protobuf.
    pub async fn publish_meshtastic_service_envelope(
        &self,
        service_envelope: ServiceEnvelope,
    ) -> crate::Result<()> {
        let channel = if let Some(packet) = &service_envelope.packet
            && MeshtasticLog::get_mesh_packet_portnum(packet).is_ok_and(|p| p == SERIAL_APP)
        {
            "serial"
        } else {
            &service_envelope.channel_id
        };
        let topic = format!(
            "{MESHTASTIC_MQTT_PREFIX}{channel}/{}",
            service_envelope.gateway_id
        );
        let payload = service_envelope.encode_to_vec();
        self.client.publish(topic, QoS::AtMostOnce, false, payload).await?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use rumqttc::MqttOptions;

    #[test]
    fn test_topics() {
        let macs = [
            MacAddress::Meshtastic(0x12345678),
            MacAddress::Full(0xdeadbeef9876),
        ];
        assert_eq!(
            topics(macs.iter(), Some("cha")),
            vec![
                "yar/2/e/serial/!12345678",
                "yar/2/e/cha/!12345678",
                "yar/deadbeef9876/status",
                "yar/deadbeef9876/p",
                "yar/deadbeef9876/will",
            ]
        );
    }

    #[test]
    fn test_topics_without_msh() {
        let macs = [MacAddress::Meshtastic(0x12345678)];
        assert_eq!(topics(macs.iter(), None), vec!["yar/2/e/serial/!12345678"]);
    }

    #[test]
    fn test_extract_cell_mac() {
        let mac_address = MqttReceiver::extract_cell_mac("yar/deadbeef9876/p").unwrap();
        assert_eq!("deadbeef9876", format!("{mac_address}"));
        assert!(MqttReceiver::extract_cell_mac("yar/deadbeef987").is_err());
        assert!(MqttReceiver::extract_cell_mac("yar/12345678/p").is_err());
        assert!(MqttReceiver::extract_cell_mac("other/deadbeef9876/p").is_err());
    }

    #[test]
    fn test_extract_msh_mac() {
        let mac_address = MqttReceiver::extract_msh_mac("cha/!12345678").unwrap();
        assert_eq!("12345678", format!("{mac_address}"));
        assert!(MqttReceiver::extract_msh_mac("cha/!1234567").is_err());
        assert!(MqttReceiver::extract_msh_mac("!12345678").is_err());
        assert!(MqttReceiver::extract_msh_mac("cha/!😀2345678").is_err());
    }

    #[test]
    fn test_process_incoming() {
        let now = Local::now();
        let msg =
            MqttReceiver::process_incoming(now, "yar/deadbeef9876/status", b"hello cell").unwrap();
        assert_eq!(
            msg,
            Message::CellularStatus(
                MacAddress::try_from("deadbeef9876").unwrap(),
                now,
                "hello cell".into()
            )
        );

        let msg =
            MqttReceiver::process_incoming(now, "yar/deadbeef9876/p", b"hello punch").unwrap();
        assert_eq!(
            msg,
            Message::Punches(
                MacAddress::try_from("deadbeef9876").unwrap(),
                now,
                "hello punch".into()
            )
        );

        let msg = MqttReceiver::process_incoming(now, "yar/2/e/serial/!12345678", b"hello serial")
            .unwrap();
        assert_eq!(
            msg,
            Message::MeshtasticSerial(
                MacAddress::try_from("12345678").unwrap(),
                now,
                "hello serial".into()
            )
        );

        let msg = MqttReceiver::process_incoming(
            now,
            "yar/2/e/some_channel/!12345678",
            b"hello meshtastic",
        )
        .unwrap();
        assert_eq!(
            msg,
            Message::MeshtasticStatus(
                MacAddress::try_from("12345678").unwrap(),
                now,
                "hello meshtastic".into()
            )
        );
    }

    #[tokio::test]
    async fn test_process_mqtt_event_publish() {
        let macs = [MacAddress::Full(0xdeadbeef9876)];
        let (client, _) = AsyncClient::new(MqttOptions::new("test", "localhost", 1883), 1);
        let exact_time = Local::now();
        let mut handler = MqttStreamHandler {
            client,
            topics: vec![],
            url: "localhost".to_string(),
            test_now: Some(exact_time),
        };

        let publish_event = Event::Incoming(Packet::Publish(Publish {
            dup: false,
            qos: QoS::AtMostOnce,
            retain: false,
            topic: "yar/deadbeef9876/status".to_string(),
            pkid: 0,
            payload: b"cellular status payload".to_vec().into(),
        }));

        let result = handler.process_mqtt_event(publish_event).await;
        assert_eq!(
            result.unwrap().unwrap(),
            Message::CellularStatus(macs[0], exact_time, b"cellular status payload".to_vec())
        );
    }

    #[tokio::test]
    async fn test_process_mqtt_event_disconnect_and_ignored() {
        let (client, _) = AsyncClient::new(MqttOptions::new("test", "localhost", 1883), 1);
        let mut handler = MqttStreamHandler {
            client,
            topics: vec![],
            url: "localhost".to_string(),
            test_now: None,
        };

        let disconnect_event = Event::Incoming(Packet::Disconnect);
        assert!(handler.process_mqtt_event(disconnect_event).await.is_none());

        let ping_event = Event::Incoming(Packet::PingResp);
        assert!(handler.process_mqtt_event(ping_event).await.is_none());
    }

    #[tokio::test]
    async fn test_publish_meshtastic_service_envelope() {
        use futures::StreamExt as _;
        use std::pin::pin;

        use crate::mqtt::test_broker::FakeMqttBroker;

        let broker = FakeMqttBroker::start().await;
        let cfg = MqttConfig {
            url: "127.0.0.1".to_owned(),
            port: broker.port,
            ..Default::default()
        };
        let (receiver, stream) =
            MqttReceiver::new_with_reconnect_delay(cfg, [].iter(), Duration::from_millis(10));
        let stream_task = tokio::spawn(async move {
            let mut stream = pin!(stream);
            while stream.next().await.is_some() {}
        });

        broker.wait_for_connections(1, Duration::from_secs(2)).await;

        let envelope = ServiceEnvelope {
            packet: None,
            channel_id: "test_chan".to_string(),
            gateway_id: "!12345678".to_string(),
        };
        let expected_bytes = envelope.encode_to_vec();
        receiver.publish_meshtastic_service_envelope(envelope).await.unwrap();

        broker.wait_for_publishes(1, Duration::from_secs(2)).await;
        let pubs = broker.state.publishes.lock().await;
        assert_eq!(
            pubs[0],
            ("yar/2/e/test_chan/!12345678".to_owned(), expected_bytes, 0)
        );
        stream_task.abort();
    }

    #[tokio::test]
    async fn test_receiver_subscribes_and_receives_messages_over_tcp() {
        use futures::StreamExt as _;
        use std::pin::pin;

        use crate::mqtt::test_broker::FakeMqttBroker;

        let broker = FakeMqttBroker::start().await;
        let cfg = MqttConfig {
            url: "127.0.0.1".to_owned(),
            port: broker.port,
            meshtastic_channel: Some("cha".to_owned()),
            ..Default::default()
        };
        let macs = [
            MacAddress::Full(0xdeadbeef9876),
            MacAddress::Meshtastic(0x12345678),
        ];
        let (_receiver, stream) =
            MqttReceiver::new_with_reconnect_delay(cfg, macs.iter(), Duration::from_millis(10));
        let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel();
        let stream_task = tokio::spawn(async move {
            let mut stream = pin!(stream);
            while let Some(item) = stream.next().await {
                let _ = msg_tx.send(item);
            }
        });

        broker.wait_for_subscriptions(5, Duration::from_secs(2)).await;
        assert_eq!(
            broker.subscriptions().await,
            vec![
                "yar/deadbeef9876/status",
                "yar/deadbeef9876/p",
                "yar/deadbeef9876/will",
                "yar/2/e/serial/!12345678",
                "yar/2/e/cha/!12345678",
            ]
        );

        broker.publish("yar/deadbeef9876/p", b"punch").await;
        broker.publish("yar/2/e/serial/!12345678", b"msh").await;

        let msg1 = tokio::time::timeout(Duration::from_secs(2), msg_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            msg1,
            Message::Punches(mac, _, payload) if mac == macs[0] && payload == b"punch"
        ));

        let msg2 = tokio::time::timeout(Duration::from_secs(2), msg_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            msg2,
            Message::MeshtasticSerial(mac, _, payload) if mac == macs[1] && payload == b"msh"
        ));

        stream_task.abort();
    }

    #[tokio::test]
    async fn test_receiver_resubscribes_after_broker_disconnect() {
        use futures::StreamExt as _;
        use std::pin::pin;

        use crate::mqtt::test_broker::FakeMqttBroker;

        let broker = FakeMqttBroker::start().await;
        let cfg = MqttConfig {
            url: "127.0.0.1".to_owned(),
            port: broker.port,
            ..Default::default()
        };
        let mac = MacAddress::Full(0xdeadbeef9876);
        let (_receiver, stream) =
            MqttReceiver::new_with_reconnect_delay(cfg, [mac].iter(), Duration::from_millis(10));

        let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel();
        let stream_task = tokio::spawn(async move {
            let mut stream = pin!(stream);
            while let Some(item) = stream.next().await {
                let _ = msg_tx.send(item);
            }
        });

        broker.wait_for_subscriptions(3, Duration::from_secs(2)).await;
        broker.drop_all_connections();
        broker.wait_for_connections(2, Duration::from_secs(2)).await;
        broker.wait_for_subscriptions(6, Duration::from_secs(2)).await;

        broker.publish("yar/deadbeef9876/status", b"alive").await;
        let msg = tokio::time::timeout(Duration::from_secs(2), msg_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            msg,
            Message::CellularStatus(m, _, payload) if m == mac && payload == b"alive"
        ));

        stream_task.abort();
    }
}
