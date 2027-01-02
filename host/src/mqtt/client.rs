use std::sync::Arc;
use std::time::Duration;

use chrono::Local;
use log::{error, info};
use rumqttc::{AsyncClient, Event, EventLoop, LastWill, Packet, QoS};
use tokio::sync::Mutex;

use super::{MqttConfig, encode_disconnected_status, encode_punch, punch_topic, status_topic};

const CHANNEL_CAPACITY: usize = 100;

/// An MQTT publishing client with persistent sessions and automatic reconnects.
#[derive(Clone)]
pub struct MqttClient {
    name: String,
    broker_url: String,
    client: AsyncClient,
    eventloop: Arc<Mutex<EventLoop>>,
    reconnect_delay: Duration,
}

impl MqttClient {
    /// Creates a new `MqttClient` configured with a persistent session and Last Will.
    pub fn new(
        hostname: &str,
        mac_addr: &str,
        config: MqttConfig,
        reconnect_delay: Duration,
    ) -> Self {
        let name = format!("mqtt-{hostname}");
        let broker_url = config.url.clone();
        let mut opts = config.to_mqtt_options(&name);
        opts.set_clean_session(false)
            .set_inflight(CHANNEL_CAPACITY as u16)
            .set_last_will(LastWill::new(
                status_topic(mac_addr),
                encode_disconnected_status(&name),
                QoS::AtLeastOnce,
                false,
            ));

        let (client, eventloop) = AsyncClient::new(opts, CHANNEL_CAPACITY);
        Self {
            name,
            broker_url,
            client,
            eventloop: Arc::new(Mutex::new(eventloop)),
            reconnect_delay,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    async fn publish(
        &self,
        topic: String,
        payload: Vec<u8>,
        message_type: &'static str,
        qos: QoS,
    ) -> crate::Result<()> {
        self.client.publish(topic, qos, false, payload).await?;
        info!("{message_type} sent via MQTT");
        Ok(())
    }

    /// Drives the MQTT event loop forever, reconnecting after errors.
    pub async fn run_loop(&self) {
        let mut el = self.eventloop.lock().await;
        loop {
            match el.poll().await {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    info!("Connected to mqtt://{}", self.broker_url);
                }
                Ok(_) => {}
                Err(e) => {
                    error!("Connection lost to mqtt://{}: {e}", self.broker_url);
                    tokio::time::sleep(self.reconnect_delay).await;
                }
            }
        }
    }

    /// Publishes a raw SportIdent punch (QoS 1) to `yar/{mac_addr}/p`.
    pub async fn publish_punch(&self, raw: &[u8], mac_addr: &str) -> crate::Result<()> {
        let payload = encode_punch(raw, Local::now().timestamp_millis());
        self.publish(punch_topic(mac_addr), payload, "Punch", QoS::AtLeastOnce).await
    }

    /// Publishes a serialized `Status` protobuf (QoS 0) to `yar/{mac_addr}/status`.
    pub async fn publish_status(&self, payload: Vec<u8>, mac_addr: &str) -> crate::Result<()> {
        self.publish(
            status_topic(mac_addr),
            payload,
            "MiniCallHome",
            QoS::AtMostOnce,
        )
        .await
    }

    /// Publishes a Meshtastic log envelope (QoS 0) to `topic`.
    pub async fn publish_meshtastic_log(
        &self,
        topic: String,
        payload: Vec<u8>,
    ) -> crate::Result<()> {
        self.publish(topic, payload, "MeshtasticLog", QoS::AtMostOnce).await
    }

    /// Publishes a Meshtastic punches envelope (QoS 1) to `topic`.
    pub async fn publish_meshtastic_punches(
        &self,
        topic: String,
        payload: Vec<u8>,
    ) -> crate::Result<()> {
        self.publish(topic, payload, "MeshtasticPunches", QoS::AtLeastOnce).await
    }

    /// Sends a graceful MQTT `DISCONNECT` packet.
    pub async fn disconnect(&self) -> crate::Result<()> {
        self.client.disconnect().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use femtopb::Message as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{Mutex, Notify};
    use yaroc_common::proto::{Disconnected, Punches, Status, status::Msg};

    use super::*;
    use crate::mqtt::{encode_disconnected_status, encode_punch};

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct CapturedConnect {
        clean_session: bool,
        client_id: String,
        will: Option<(String, Vec<u8>, u8)>,
        username: Option<String>,
        password: Option<Vec<u8>>,
    }

    #[derive(Default)]
    struct BrokerState {
        connections: AtomicUsize,
        connected_notify: Notify,
        publishes: Mutex<Vec<(String, Vec<u8>, u8)>>,
        publish_notify: Notify,
        connects: Mutex<Vec<CapturedConnect>>,
        sessions: Mutex<HashSet<String>>,
        drop_next_before_connack: AtomicBool,
        blackhole_first_conn: AtomicBool,
        drop_notify: Notify,
    }

    struct FakeMqttBroker {
        port: u16,
        state: Arc<BrokerState>,
        task: tokio::task::JoinHandle<()>,
    }

    impl FakeMqttBroker {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let state = Arc::new(BrokerState::default());
            let task_state = state.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let conn_state = task_state.clone();
                    tokio::spawn(async move {
                        handle_client(stream, conn_state).await;
                    });
                }
            });
            Self { port, state, task }
        }

        fn drop_all_connections(&self) {
            self.state.drop_notify.notify_waiters();
        }

        async fn wait_for_connections(&self, min_count: usize, timeout: Duration) {
            tokio::time::timeout(timeout, async {
                loop {
                    let notified = self.state.connected_notify.notified();
                    if self.state.connections.load(Ordering::SeqCst) >= min_count {
                        return;
                    }
                    notified.await;
                }
            })
            .await
            .unwrap();
        }

        async fn wait_for_publishes(&self, min_count: usize, timeout: Duration) {
            tokio::time::timeout(timeout, async {
                loop {
                    let notified = self.state.publish_notify.notified();
                    if self.state.publishes.lock().await.len() >= min_count {
                        return;
                    }
                    notified.await;
                }
            })
            .await
            .unwrap();
        }
    }

    impl Drop for FakeMqttBroker {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn read_remaining_length(stream: &mut TcpStream) -> std::io::Result<usize> {
        let mut multiplier = 1usize;
        let mut value = 0usize;
        loop {
            let mut b = [0u8; 1];
            stream.read_exact(&mut b).await?;
            value += ((b[0] & 0x7F) as usize) * multiplier;
            if (b[0] & 0x80) == 0 {
                return Ok(value);
            }
            multiplier *= 128;
        }
    }

    fn read_mqtt_bytes(buf: &[u8], offset: &mut usize) -> Vec<u8> {
        let len = u16::from_be_bytes([buf[*offset], buf[*offset + 1]]) as usize;
        *offset += 2;
        let data = buf[*offset..*offset + len].to_vec();
        *offset += len;
        data
    }

    fn parse_connect(body: &[u8]) -> CapturedConnect {
        let mut offset = 0;
        let _proto_name = read_mqtt_bytes(body, &mut offset);
        let _proto_level = body[offset];
        offset += 1;
        let connect_flags = body[offset];
        offset += 1;
        let _keep_alive = u16::from_be_bytes([body[offset], body[offset + 1]]);
        offset += 2;

        let clean_session = (connect_flags & 0x02) != 0;
        let has_will = (connect_flags & 0x04) != 0;
        let will_qos = (connect_flags >> 3) & 0x03;
        let has_password = (connect_flags & 0x40) != 0;
        let has_username = (connect_flags & 0x80) != 0;

        let client_id = String::from_utf8(read_mqtt_bytes(body, &mut offset)).unwrap();
        let will = if has_will {
            let topic = String::from_utf8(read_mqtt_bytes(body, &mut offset)).unwrap();
            let payload = read_mqtt_bytes(body, &mut offset);
            Some((topic, payload, will_qos))
        } else {
            None
        };
        let username = if has_username {
            Some(String::from_utf8(read_mqtt_bytes(body, &mut offset)).unwrap())
        } else {
            None
        };
        let password = if has_password {
            Some(read_mqtt_bytes(body, &mut offset))
        } else {
            None
        };

        CapturedConnect {
            clean_session,
            client_id,
            will,
            username,
            password,
        }
    }

    async fn handle_client(mut stream: TcpStream, state: Arc<BrokerState>) {
        let mut conn_id: Option<usize> = None;
        loop {
            let mut header = [0u8; 1];
            tokio::select! {
                _ = state.drop_notify.notified() => break,
                res = stream.read_exact(&mut header) => {
                    if res.is_err() {
                        break;
                    }
                }
            }
            let packet_type = header[0] & 0xF0;
            let flags = header[0] & 0x0F;
            let Ok(remaining_len) = read_remaining_length(&mut stream).await else {
                break;
            };
            let mut body = vec![0u8; remaining_len];
            if stream.read_exact(&mut body).await.is_err() {
                break;
            }

            match packet_type {
                0x10 => {
                    let captured = parse_connect(&body);
                    let session_present = if captured.clean_session {
                        state.sessions.lock().await.remove(&captured.client_id);
                        0x00
                    } else if state.sessions.lock().await.insert(captured.client_id.clone()) {
                        0x00
                    } else {
                        0x01
                    };
                    state.connects.lock().await.push(captured);
                    if state.drop_next_before_connack.swap(false, Ordering::SeqCst) {
                        break;
                    }
                    if stream.write_all(&[0x20, 0x02, session_present, 0x00]).await.is_err() {
                        break;
                    }
                    let id = state.connections.fetch_add(1, Ordering::SeqCst) + 1;
                    conn_id = Some(id);
                    state.connected_notify.notify_waiters();
                }
                0x30 => {
                    if state.blackhole_first_conn.load(Ordering::SeqCst) && conn_id == Some(1) {
                        continue;
                    }
                    let qos = (flags >> 1) & 0x03;
                    let mut offset = 0;
                    let topic = String::from_utf8(read_mqtt_bytes(&body, &mut offset)).unwrap();
                    if qos > 0 {
                        let mid = &body[offset..offset + 2];
                        offset += 2;
                        if stream.write_all(&[0x40, 0x02, mid[0], mid[1]]).await.is_err() {
                            break;
                        }
                    }
                    let payload = body[offset..].to_vec();
                    state.publishes.lock().await.push((topic, payload, qos));
                    state.publish_notify.notify_waiters();
                }
                0xC0 => {
                    if state.blackhole_first_conn.load(Ordering::SeqCst) && conn_id == Some(1) {
                        continue;
                    }
                    if stream.write_all(&[0xD0, 0x00]).await.is_err() {
                        break;
                    }
                }
                0xE0 => break,
                _ => {}
            }
        }
    }

    fn test_config(port: u16) -> MqttConfig {
        MqttConfig {
            url: "127.0.0.1".to_owned(),
            port,
            credentials: None,
            keep_alive: Duration::from_secs(20),
            meshtastic_channel: None,
        }
    }

    #[test]
    fn test_encode_disconnected_status_roundtrip() {
        let encoded = encode_disconnected_status("mqtt-ctrl1");
        let decoded = Status::decode(encoded.as_slice()).unwrap();
        assert!(matches!(
            decoded.msg,
            Some(Msg::Disconnected(Disconnected {
                client_name: "mqtt-ctrl1",
                ..
            }))
        ));
    }

    #[test]
    fn test_encode_punch_roundtrip() {
        let raw = [0x02u8; 20];
        let millis = 1_767_225_600_123i64;
        let encoded = encode_punch(&raw, millis);
        let decoded = Punches::decode(encoded.as_slice()).unwrap();
        let decoded_punches: Vec<&[u8]> = decoded.punches.iter().map(Result::unwrap).collect();
        assert_eq!(decoded_punches, vec![raw.as_slice()]);
        assert_eq!(
            decoded.sending_timestamp.unwrap().millis_epoch,
            millis as u64
        );
    }

    #[tokio::test]
    async fn test_connect_registers_last_will_and_credentials() {
        let broker = FakeMqttBroker::start().await;
        let mut cfg = test_config(broker.port);
        cfg.set_credentials("alice", "secret");
        let client = MqttClient::new("ctrl1", "001122334455", cfg, Duration::from_millis(10));
        let loop_task = tokio::spawn({
            let client = client.clone();
            async move { client.run_loop().await }
        });

        broker.wait_for_connections(1, Duration::from_secs(2)).await;
        let connects = broker.state.connects.lock().await;
        assert_eq!(connects.len(), 1);
        let conn = &connects[0];
        assert!(!conn.clean_session);
        assert_eq!(conn.client_id, "mqtt-ctrl1");
        assert_eq!(conn.username.as_deref(), Some("alice"));
        assert_eq!(conn.password.as_deref(), Some(b"secret".as_slice()));
        let (will_topic, will_payload, will_qos) = conn.will.as_ref().unwrap();
        assert_eq!(will_topic, "yar/001122334455/status");
        assert_eq!(*will_qos, 1);
        let decoded_will = Status::decode(will_payload.as_slice()).unwrap();
        assert!(matches!(
            decoded_will.msg,
            Some(Msg::Disconnected(Disconnected {
                client_name: "mqtt-ctrl1",
                ..
            }))
        ));
        loop_task.abort();

        // Also verify credentials omitted when None
        let broker2 = FakeMqttBroker::start().await;
        let client2 = MqttClient::new(
            "ctrl2",
            "001122334455",
            test_config(broker2.port),
            Duration::from_millis(10),
        );
        let loop_task2 = tokio::spawn({
            let client2 = client2.clone();
            async move { client2.run_loop().await }
        });
        broker2.wait_for_connections(1, Duration::from_secs(2)).await;
        let connects2 = broker2.state.connects.lock().await;
        assert_eq!(connects2[0].username, None);
        assert_eq!(connects2[0].password, None);
        loop_task2.abort();
    }

    #[tokio::test]
    async fn test_publish_punch_status_and_meshtastic() {
        let broker = FakeMqttBroker::start().await;
        let client = MqttClient::new(
            "ctrl1",
            "001122334455",
            test_config(broker.port),
            Duration::from_millis(10),
        );
        let loop_task = tokio::spawn({
            let client = client.clone();
            async move { client.run_loop().await }
        });

        broker.wait_for_connections(1, Duration::from_secs(2)).await;

        let raw_punch = [0xAAu8; 20];
        client.publish_punch(&raw_punch, "001122334455").await.unwrap();
        client.publish_status(b"status".to_vec(), "001122334455").await.unwrap();
        client
            .publish_meshtastic_log("yar/2/e/chan/!12345678".to_owned(), b"log".to_vec())
            .await
            .unwrap();
        client
            .publish_meshtastic_punches("yar/2/e/serial/!12345678".to_owned(), b"msh".to_vec())
            .await
            .unwrap();

        broker.wait_for_publishes(4, Duration::from_secs(2)).await;

        let pubs = broker.state.publishes.lock().await;
        assert_eq!(pubs[0].0, "yar/001122334455/p");
        assert_eq!(pubs[0].2, 1);
        let decoded = Punches::decode(pubs[0].1.as_slice()).unwrap();
        let decoded_punches: Vec<&[u8]> = decoded.punches.iter().map(Result::unwrap).collect();
        assert_eq!(decoded_punches, vec![raw_punch.as_slice()]);

        assert_eq!(
            pubs[1],
            ("yar/001122334455/status".to_owned(), b"status".to_vec(), 0)
        );
        assert_eq!(
            pubs[2],
            ("yar/2/e/chan/!12345678".to_owned(), b"log".to_vec(), 0)
        );
        assert_eq!(
            pubs[3],
            ("yar/2/e/serial/!12345678".to_owned(), b"msh".to_vec(), 1)
        );
        loop_task.abort();
    }

    #[tokio::test]
    async fn test_reconnects_after_broker_disconnect() {
        let broker = FakeMqttBroker::start().await;
        let client = MqttClient::new(
            "invariant",
            "001122334455",
            test_config(broker.port),
            Duration::from_millis(10),
        );
        let loop_task = tokio::spawn({
            let client = client.clone();
            async move { client.run_loop().await }
        });

        broker.wait_for_connections(1, Duration::from_secs(2)).await;
        assert_eq!(broker.state.connections.load(Ordering::SeqCst), 1);

        client.publish_punch(&[1u8; 20], "001122334455").await.unwrap();
        broker.wait_for_publishes(1, Duration::from_secs(2)).await;

        broker.drop_all_connections();
        broker.wait_for_connections(2, Duration::from_secs(2)).await;
        assert_eq!(broker.state.connections.load(Ordering::SeqCst), 2);

        client.publish_punch(&[2u8; 20], "001122334455").await.unwrap();
        broker.wait_for_publishes(2, Duration::from_secs(2)).await;
        loop_task.abort();
    }

    #[tokio::test]
    async fn test_reconnects_after_drop_before_connack() {
        let broker = FakeMqttBroker::start().await;
        let client = MqttClient::new(
            "invariant",
            "001122334455",
            test_config(broker.port),
            Duration::from_millis(10),
        );
        let loop_task = tokio::spawn({
            let client = client.clone();
            async move { client.run_loop().await }
        });

        broker.wait_for_connections(1, Duration::from_secs(2)).await;
        assert_eq!(broker.state.connections.load(Ordering::SeqCst), 1);

        broker.state.drop_next_before_connack.store(true, Ordering::SeqCst);
        broker.drop_all_connections();
        broker.wait_for_connections(2, Duration::from_secs(2)).await;
        assert_eq!(broker.state.connections.load(Ordering::SeqCst), 2);

        client.publish_punch(&[3u8; 20], "001122334455").await.unwrap();
        broker.wait_for_publishes(1, Duration::from_secs(2)).await;
        assert_eq!(broker.state.publishes.lock().await.len(), 1);
        loop_task.abort();
    }

    #[tokio::test]
    async fn test_reconnects_and_retransmits_after_stalled_connection() {
        let broker = FakeMqttBroker::start().await;
        let mut cfg = test_config(broker.port);
        cfg.keep_alive = Duration::from_secs(1);
        let client = MqttClient::new("invariant", "001122334455", cfg, Duration::from_millis(10));
        let loop_task = tokio::spawn({
            let client = client.clone();
            async move { client.run_loop().await }
        });

        broker.wait_for_connections(1, Duration::from_secs(2)).await;
        assert_eq!(broker.state.connections.load(Ordering::SeqCst), 1);

        broker.state.blackhole_first_conn.store(true, Ordering::SeqCst);
        client.publish_punch(&[4u8; 20], "001122334455").await.unwrap();

        broker.wait_for_connections(2, Duration::from_secs(5)).await;
        assert_eq!(broker.state.connections.load(Ordering::SeqCst), 2);

        broker.wait_for_publishes(1, Duration::from_secs(2)).await;
        assert_eq!(broker.state.publishes.lock().await.len(), 1);
        loop_task.abort();
    }
}
