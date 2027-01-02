mod client;
mod receiver;
#[cfg(test)]
pub(crate) mod test_broker;

use std::time::Duration;

use chrono::{DateTime, Local};
use femtopb::{Message as _, repeated};
use rumqttc::MqttOptions;
use yaroc_common::proto::{Disconnected, Punches, Status, Timestamp, status::Msg};

use crate::system_info::MacAddress;

pub use client::MqttClient;
pub use receiver::MqttReceiver;

/// Configuration options for connecting to an MQTT broker.
#[derive(Clone, Debug)]
pub struct MqttConfig {
    /// The URL/host of the MQTT broker.
    pub url: String,
    /// The port to connect to on the MQTT broker.
    pub port: u16,
    /// Optional username and password credentials.
    pub credentials: Option<(String, String)>,
    /// Keep-alive duration for the MQTT connection.
    pub keep_alive: Duration,
    /// Optional Meshtastic channel name to subscribe to.
    pub meshtastic_channel: Option<String>,
}

impl Default for MqttConfig {
    /// Returns the default MQTT configuration pointing to the EMQX public broker.
    fn default() -> Self {
        Self {
            url: "broker.emqx.io".to_owned(),
            port: 1883,
            credentials: None,
            keep_alive: Duration::from_secs(15),
            meshtastic_channel: None,
        }
    }
}

impl MqttConfig {
    /// Sets the username and password credentials for the connection.
    pub fn set_credentials(&mut self, username: &str, password: &str) {
        self.credentials = Some((username.to_owned(), password.to_owned()));
    }

    pub(crate) fn to_mqtt_options(&self, client_id: impl Into<String>) -> MqttOptions {
        let mut mqttoptions = MqttOptions::new(client_id, &self.url, self.port);
        mqttoptions.set_keep_alive(self.keep_alive);
        if let Some((username, password)) = &self.credentials {
            mqttoptions.set_credentials(username, password);
        }
        mqttoptions
    }
}

/// Represents messages received from MQTT topics.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// Cellular status update containing the sender MAC, arrival timestamp, and raw payload.
    CellularStatus(MacAddress, DateTime<Local>, Vec<u8>),
    /// Punches data containing the sender MAC, arrival timestamp, and raw payload.
    Punches(MacAddress, DateTime<Local>, Vec<u8>),
    /// Meshtastic raw serial message with arrival timestamp and raw payload.
    MeshtasticSerial(MacAddress, DateTime<Local>, Vec<u8>),
    /// Meshtastic status update containing the sender MAC, arrival timestamp, and raw payload.
    MeshtasticStatus(MacAddress, DateTime<Local>, Vec<u8>),
}

impl Message {
    /// Returns the sender/gateway MAC address of this message.
    pub fn mac_address(&self) -> MacAddress {
        match self {
            Message::CellularStatus(mac, _, _)
            | Message::Punches(mac, _, _)
            | Message::MeshtasticSerial(mac, _, _)
            | Message::MeshtasticStatus(mac, _, _) => *mac,
        }
    }
}

/// Returns the MQTT topic for punches sent by `mac_addr`.
pub fn punch_topic(mac_addr: &str) -> String {
    format!("yar/{mac_addr}/p")
}

/// Returns the MQTT topic for status updates sent by `mac_addr`.
pub fn status_topic(mac_addr: &str) -> String {
    format!("yar/{mac_addr}/status")
}

/// Returns the MQTT topic for legacy Last Will messages sent by `mac_addr`.
pub fn will_topic(mac_addr: &str) -> String {
    format!("yar/{mac_addr}/will")
}

/// Encodes a `Status` protobuf announcing `client_name` as disconnected.
pub fn encode_disconnected_status(client_name: &str) -> Vec<u8> {
    let status = Status {
        msg: Some(Msg::Disconnected(Disconnected {
            client_name,
            ..Default::default()
        })),
        ..Default::default()
    };
    let mut payload = vec![0; status.encoded_len()];
    status.encode(&mut payload.as_mut_slice()).expect("exact length buffer");
    payload
}

/// Encodes a raw SportIdent punch into a `Punches` protobuf with `sending_timestamp`.
pub fn encode_punch(raw: &[u8], millis_epoch: i64) -> Vec<u8> {
    let punches_slice = [raw];
    let msg = Punches {
        punches: repeated::Repeated::from_slice(&punches_slice),
        sending_timestamp: Some(Timestamp {
            millis_epoch: millis_epoch.max(0) as u64,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut payload = vec![0; msg.encoded_len()];
    msg.encode(&mut payload.as_mut_slice()).expect("exact length buffer");
    payload
}
