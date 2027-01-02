use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use bytes::BytesMut;
use rumqttc::mqttbytes::Error as MqttBytesError;
use rumqttc::mqttbytes::v4::{
    ConnAck, Connect, ConnectReturnCode, Packet, PubAck, Publish, SubAck, SubscribeReasonCode,
};
use rumqttc::{LastWill, QoS};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Notify, mpsc};

const MAX_PACKET_SIZE: usize = 1024 * 1024;

type SubscriberEntry = (HashSet<String>, mpsc::UnboundedSender<(String, Vec<u8>)>);

#[derive(Default)]
pub(crate) struct BrokerState {
    pub connections: AtomicUsize,
    pub connected_notify: Notify,
    pub publishes: Mutex<Vec<(String, Vec<u8>, u8)>>,
    pub publish_notify: Notify,
    pub connects: Mutex<Vec<Connect>>,
    pub sessions: Mutex<HashSet<String>>,
    pub subscriptions: Mutex<Vec<String>>,
    pub subscribe_notify: Notify,
    pub disconnects: AtomicUsize,
    pub disconnect_notify: Notify,
    subscribers: Mutex<HashMap<usize, SubscriberEntry>>,
    pub drop_next_before_connack: AtomicBool,
    pub blackhole_first_conn: AtomicBool,
    drop_notify: Notify,
}

pub(crate) struct FakeMqttBroker {
    pub port: u16,
    pub state: Arc<BrokerState>,
    task: tokio::task::JoinHandle<()>,
}

impl FakeMqttBroker {
    pub async fn start() -> Self {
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

    pub fn drop_all_connections(&self) {
        self.state.drop_notify.notify_waiters();
    }

    pub async fn wait_for_connections(&self, min_count: usize, timeout: Duration) {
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

    pub async fn wait_for_publishes(&self, min_count: usize, timeout: Duration) {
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

    pub async fn wait_for_subscriptions(&self, min_count: usize, timeout: Duration) {
        tokio::time::timeout(timeout, async {
            loop {
                let notified = self.state.subscribe_notify.notified();
                if self.state.subscriptions.lock().await.len() >= min_count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap();
    }

    pub async fn wait_for_disconnects(&self, min_count: usize, timeout: Duration) {
        tokio::time::timeout(timeout, async {
            loop {
                let notified = self.state.disconnect_notify.notified();
                if self.state.disconnects.load(Ordering::SeqCst) >= min_count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap();
    }

    pub async fn subscriptions(&self) -> Vec<String> {
        self.state.subscriptions.lock().await.clone()
    }

    pub async fn publish(&self, topic: &str, payload: &[u8]) {
        route_publish(&self.state, topic, payload).await;
    }
}

impl Drop for FakeMqttBroker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn write_packet(stream: &mut TcpStream, packet: &Packet) -> std::io::Result<()> {
    let mut buf = BytesMut::new();
    packet.write(&mut buf, MAX_PACKET_SIZE).unwrap();
    stream.write_all(&buf).await
}

async fn route_publish(state: &BrokerState, topic: &str, payload: &[u8]) {
    let subscribers = state.subscribers.lock().await;
    for (topics, tx) in subscribers.values() {
        if topics.contains(topic) {
            let _ = tx.send((topic.to_owned(), payload.to_vec()));
        }
    }
}

async fn handle_client(mut stream: TcpStream, state: Arc<BrokerState>) {
    let mut conn_id: Option<usize> = None;
    let mut last_will: Option<LastWill> = None;
    let mut graceful_disconnect = false;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(String, Vec<u8>)>();
    let mut read_buf = BytesMut::with_capacity(4096);

    'conn: loop {
        while !read_buf.is_empty() {
            match Packet::read(&mut read_buf, MAX_PACKET_SIZE) {
                Ok(packet) => match packet {
                    Packet::Connect(connect) => {
                        let session_present = if connect.clean_session {
                            state.sessions.lock().await.remove(&connect.client_id);
                            false
                        } else {
                            !state.sessions.lock().await.insert(connect.client_id.clone())
                        };
                        last_will = connect.last_will.clone();
                        state.connects.lock().await.push(connect);
                        if state.drop_next_before_connack.swap(false, Ordering::SeqCst) {
                            break 'conn;
                        }
                        let connack = Packet::ConnAck(ConnAck::new(
                            ConnectReturnCode::Success,
                            session_present,
                        ));
                        if write_packet(&mut stream, &connack).await.is_err() {
                            break 'conn;
                        }
                        let id = state.connections.fetch_add(1, Ordering::SeqCst) + 1;
                        conn_id = Some(id);
                        state.subscribers.lock().await.insert(id, (HashSet::new(), out_tx.clone()));
                        state.connected_notify.notify_waiters();
                    }
                    Packet::Publish(publish) => {
                        if state.blackhole_first_conn.load(Ordering::SeqCst) && conn_id == Some(1) {
                            continue;
                        }
                        let qos = publish.qos as u8;
                        if qos > 0 {
                            let puback = Packet::PubAck(PubAck::new(publish.pkid));
                            if write_packet(&mut stream, &puback).await.is_err() {
                                break 'conn;
                            }
                        }
                        let topic = publish.topic;
                        let payload = publish.payload.to_vec();
                        state.publishes.lock().await.push((topic.clone(), payload.clone(), qos));
                        state.publish_notify.notify_waiters();
                        route_publish(&state, &topic, &payload).await;
                    }
                    Packet::Subscribe(subscribe) => {
                        let mut return_codes = Vec::with_capacity(subscribe.filters.len());
                        {
                            let mut all_subs = state.subscriptions.lock().await;
                            let mut subscribers = state.subscribers.lock().await;
                            let mut entry = conn_id.and_then(|id| subscribers.get_mut(&id));
                            for filter in subscribe.filters {
                                all_subs.push(filter.path.clone());
                                if let Some((topics, _)) = entry.as_deref_mut() {
                                    topics.insert(filter.path);
                                }
                                return_codes.push(SubscribeReasonCode::Success(filter.qos));
                            }
                        }
                        let suback = Packet::SubAck(SubAck::new(subscribe.pkid, return_codes));
                        if write_packet(&mut stream, &suback).await.is_err() {
                            break 'conn;
                        }
                        state.subscribe_notify.notify_waiters();
                    }
                    Packet::PingReq => {
                        if state.blackhole_first_conn.load(Ordering::SeqCst) && conn_id == Some(1) {
                            continue;
                        }
                        if write_packet(&mut stream, &Packet::PingResp).await.is_err() {
                            break 'conn;
                        }
                    }
                    Packet::Disconnect => {
                        graceful_disconnect = true;
                        state.disconnects.fetch_add(1, Ordering::SeqCst);
                        state.disconnect_notify.notify_waiters();
                        break 'conn;
                    }
                    _ => {}
                },
                Err(MqttBytesError::InsufficientBytes(_)) => break,
                Err(_) => break 'conn,
            }
        }

        tokio::select! {
            _ = state.drop_notify.notified() => break,
            Some((topic, payload)) = out_rx.recv() => {
                let publish = Packet::Publish(Publish::new(topic, QoS::AtMostOnce, payload));
                if write_packet(&mut stream, &publish).await.is_err() {
                    break;
                }
            }
            res = stream.read_buf(&mut read_buf) => {
                match res {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    }

    if let Some(id) = conn_id {
        state.subscribers.lock().await.remove(&id);
        if !graceful_disconnect && let Some(will) = last_will {
            route_publish(&state, &will.topic, &will.message).await;
        }
    }
}
