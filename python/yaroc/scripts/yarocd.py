import datetime
import logging
import socket
import sys

from ..clients.mqtt import BROKER_PORT, BROKER_URL
from ..rs import HostInfo, MessageHandlerBuilder, MqttConfig, SerialClient
from ..utils.cli import load_config_or_exit, parse_daemon_args
from ..utils.container import create_clients, setup_logging, validate_config
from ..utils.forwarder import Forwarder
from ..utils.status import StatusDrawer
from ..utils.sys_info import eth_mac_addr, run_asyncio


async def main_loop(config_path: str | None = None) -> None:
    loaded_path, config = load_config_or_exit("yarocd.toml", config_path)

    setup_logging(config.get("log_level"))
    logging.info(f"Loaded config from {loaded_path}")

    mqtt_toml = config.get("mqtt", {})
    if isinstance(mqtt_toml, dict):
        mqtt_toml_confs = [mqtt_toml]
    elif isinstance(mqtt_toml, list):
        mqtt_toml_confs = mqtt_toml
    else:
        mqtt_toml_confs = []

    mqtt_configs = []
    for mqtt_toml_conf in mqtt_toml_confs:
        mqtt_config = MqttConfig()
        mqtt_config.url = mqtt_toml_conf.get("broker_url", BROKER_URL)
        mqtt_config.port = mqtt_toml_conf.get("broker_port", BROKER_PORT)
        if "password" in mqtt_toml_conf:
            if "username" not in mqtt_toml_conf:
                logging.error(
                    "Missing required field 'mqtt.username' (required when 'mqtt.password' is set)"
                )
                sys.exit(1)
            mqtt_config.credentials = (mqtt_toml_conf["username"], mqtt_toml_conf["password"])
        mqtt_configs.append(mqtt_config)

    mac_addresses = config.get("mac-addresses", {})
    if "client" in config and isinstance(config["client"], dict):
        for disallowed in ("mqtt", "sim7020"):
            removed = config["client"].pop(disallowed, None)
            if isinstance(removed, dict) and removed.get("enable", False):
                logging.warning(
                    f"Ignoring 'client.{disallowed}' in yarocd.toml "
                    "(MQTT forwarding is disabled in yarocd to prevent loops)"
                )
    validate_config(config, mode="yarocd")
    client_group = await create_clients(config, mac_addresses)
    if client_group.len() == 0:
        logging.info("Listening without forwarding")

    dns = [(mac_address, name) for name, mac_address in mac_addresses.items()]
    meshtastic_conf = config.get("meshtastic", {})
    for mqtt_config in mqtt_configs:
        mqtt_config.meshtastic_channel = meshtastic_conf.get("main_channel", None)

    watch_si_usb = config.get("client", {}).get("serial", {}).get("watch_si_usb", False)
    sportident_factory = None
    if watch_si_usb:
        for client in client_group.clients:
            if isinstance(client, SerialClient):
                logging.info("Enabling tunneling of SportIdent devices connected via USB")
                sportident_factory = client.usb_serial_factory()

    meshtastic_serial = meshtastic_conf.get("watch_usb", False)
    meshtastic_tcp = meshtastic_conf.get("tcp", None)
    meshtastic_timeout = meshtastic_conf.get("timeout", 600)
    builder = (
        MessageHandlerBuilder()
        .with_dns(dns)
        .with_mqtt_configs(mqtt_configs)
        .with_meshtastic_timeout(datetime.timedelta(seconds=meshtastic_timeout))
        .with_meshtastic(meshtastic_serial)
        .with_sportident(sportident_factory is not None)
        .with_sportident_factory(sportident_factory)
    )

    if meshtastic_tcp is not None:
        builder = builder.with_tcp(meshtastic_tcp)

    handler = builder.build()
    hostname = socket.gethostname()
    mac_addr = eth_mac_addr() or "000000000000"
    host_info = HostInfo.new(hostname, mac_addr)
    forwarder = Forwarder(host_info, client_group, handler, StatusDrawer(config.get("display", {})))
    await forwarder.loop()


def main():
    args = parse_daemon_args(
        "yarocd",
        "YAROC receiver daemon for finish-area timing integration",
        "yarocd.toml",
    )
    run_asyncio(main_loop(args.config))
