use clap::Parser;
use log::{error, info};
use yaroc_receiver::message_handler::MessageHandlerBuilder;
use yaroc_receiver::mqtt::MqttConfig;
use yaroc_receiver::state::Event;
use yaroc_receiver::system_info::MacAddress;

#[derive(Parser, Debug)]
struct Args {
    #[arg(short, long, default_value = "broker.emqx.io")]
    url: String,
    #[arg(short, long)]
    dns: Vec<String>,
    #[arg(short, long)]
    msh_channel: Option<String>,
}

#[tokio::main]
async fn main() {
    env_logger::builder()
        .filter_level(log::LevelFilter::Debug)
        .filter_module("rumqttc::state", log::LevelFilter::Info)
        .format_timestamp_millis()
        .init();

    let args = Args::parse();
    let mut dns = Vec::new();
    for entry in &args.dns {
        let Some((name, mac)) = entry.split_once(',') else {
            error!("DNS record in the wrong format, it should be <name>,<MAC_address>");
            continue;
        };
        dns.push((
            name.to_owned(),
            MacAddress::try_from(mac).expect("MAC address in the wrong format"),
        ));
    }

    let mqtt_config = MqttConfig {
        url: args.url,
        meshtastic_channel: args.msh_channel.clone(),
        ..Default::default()
    };
    let mqtt_config2 = MqttConfig {
        meshtastic_channel: args.msh_channel,
        url: "broker.hivemq.com".to_owned(),
        ..Default::default()
    };
    let mut handler = MessageHandlerBuilder::new()
        .with_dns(dns)
        .with_mqtt_configs(vec![mqtt_config, mqtt_config2])
        .await;

    info!("Everything initialized, starting the loop");
    loop {
        let event = handler.next_event().await;
        match event {
            Ok(event) => match event {
                Event::CellularLog(cellular_log_message) => {
                    info!("{cellular_log_message}");
                }
                Event::SiPunches(si_punch_logs) => {
                    for punch in si_punch_logs {
                        info!("{punch}");
                    }
                }
                Event::SiPunchesMeshtastic(si_punch_logs, _) => {
                    for punch in si_punch_logs {
                        info!("Meshtastic punch: {punch}");
                    }
                }
                Event::SiPunch(punch) => {
                    info!("Local punch: {punch:?}");
                }
                Event::MeshtasticLog(log, _) => {
                    info!("{log}");
                }
                Event::NodeConnected { mac_address, name } => {
                    info!("Node connected: {name} ({mac_address})");
                }
                Event::NodeDisconnected { mac_address, name } => {
                    info!("Node disconnected: {name} ({mac_address})");
                }
                Event::NodeTimedOut { mac_address, name } => {
                    info!("Node timed out: {name} ({mac_address})");
                }
                Event::DeviceEvent { added, device } => {
                    info!("Device event: added={added}, device={device}");
                }
            },
            Err(err) => error!("{err}"),
        }
    }
}
