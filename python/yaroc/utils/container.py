import logging
import sys
from asyncio import Task
from datetime import timedelta
from typing import Any, Dict

from ..clients.client import Client, ClientGroup
from ..clients.mop import MopClient
from ..clients.mqtt import MqttClient, SIM7020MqttClient
from ..clients.roc import RocClient
from ..clients.sirap import SirapClient
from ..rs import MessageHandler, MessageHandlerBuilder, SerialClient
from ..utils.async_serial import AsyncATCom


def get_log_level(log_level: str | None) -> int:
    if log_level is None or log_level == "info":
        return logging.INFO
    elif log_level == "debug":
        return logging.DEBUG
    elif log_level == "warn":
        return logging.WARNING
    elif log_level == "error":
        return logging.ERROR
    else:
        print(f"Wrong log-level setting {log_level}")
        sys.exit(1)


def setup_logging(log_level: str | None) -> None:
    logging.basicConfig(
        level=get_log_level(log_level),
        format="%(asctime)s.%(msecs)03d - %(levelname)s - %(message)s",
        datefmt="%H:%M:%S",
    )


REQUIRED_CLIENT_FIELDS: dict[str, tuple[str, ...]] = {
    "serial": ("port",),
    "sim7020": ("port",),
    "sirap": ("ip", "port"),
    "mop": ("api_key", "mop_xml"),
}


def validate_config(config: Dict[str, Any]) -> None:
    """Validate required config fields for send-punch, exiting with a readable error on failure."""
    client_config = config.get("client", {})
    errors: list[str] = []

    for client_name, required_fields in REQUIRED_CLIENT_FIELDS.items():
        client = client_config.get(client_name, {})
        if isinstance(client, dict) and client.get("enable", False):
            for field in required_fields:
                if client.get(field) is None:
                    errors.append(
                        f"Missing required field 'client.{client_name}.{field}' "
                        f"(required when client.{client_name}.enable = true)"
                    )

    if errors:
        for err in errors:
            logging.error(err)
        sys.exit(1)


def create_message_handler(
    config: Dict[str, Any] | None,
    meshtastic_config: Dict[str, Any] | None = None,
) -> MessageHandler:
    config = config or {}
    meshtastic_config = meshtastic_config or {}

    watch_usb = meshtastic_config.get("watch_usb", False)
    meshtastic_tcp = meshtastic_config.get("tcp", None)
    enable_meshtastic = watch_usb or (meshtastic_tcp is not None)
    enable_sportident = config.get("usb", {}).get("enable", True)

    mac_addresses = meshtastic_config.get("mac-addresses", {})
    dns: list[tuple[str, str]] = [
        (mac_address, name) for name, mac_address in mac_addresses.items()
    ]

    builder = (
        MessageHandlerBuilder()
        .with_dns(dns)
        .with_meshtastic(enable_meshtastic)
        .with_sportident(enable_sportident)
    )
    if meshtastic_tcp is not None:
        builder = builder.with_tcp(meshtastic_tcp)
    if config.get("fake", {}).get("enable", False):
        fake_config = config.get("fake", {})
        if "interval" not in fake_config:
            logging.warning("Fake punch interval not specified, using default of 10s")
        interval = fake_config.get("interval", 10)
        card = fake_config.get("card", 46283)
        code = fake_config.get("code", 47)
        logging.info(
            f"Enabled fake punch source with interval {interval}, card {card}, code {code}"
        )

        builder = builder.with_fake_punch(timedelta(seconds=interval), card, code)
    return builder.build()


async def create_clients(
    config: Dict[str, Any],
    mac_addresses: Dict[str, str] | None = None,
) -> ClientGroup:
    mac_addresses = mac_addresses or {}
    client_config = config.get("client", {})
    clients: list[Client] = []
    tasks: list[Task] = []
    if isinstance(client_config, dict):
        serial_cfg = client_config.get("serial", {})
        if serial_cfg.get("enable", False):
            logging.info(f"Enabled serial client at {serial_cfg['port']}")
            serial: SerialClient = await SerialClient.create(
                serial_cfg["port"], serial_cfg.get("retry", False)
            )
            clients.append(serial)
        sim7020_cfg = client_config.get("sim7020", {})
        if sim7020_cfg.get("enable", False):
            async_at = await AsyncATCom.from_port(sim7020_cfg.get("port"))
            if async_at is not None:
                clients.append(
                    SIM7020MqttClient(
                        config["hostname"],
                        config["mac_address"],
                        async_at,
                        sim7020_cfg,
                    )
                )
                logging.info(f"Enabled SIM7020 MQTT client at {sim7020_cfg['port']}")
        sirap_cfg = client_config.get("sirap", {})
        if sirap_cfg.get("enable", False):
            clients.append(SirapClient(sirap_cfg["ip"], sirap_cfg["port"]))
            logging.info("Enabled SIRAP client")
        mqtt_cfg = client_config.get("mqtt", {})
        if mqtt_cfg.get("enable", False):
            logging.info("Enabled MQTT client")
            clients.append(MqttClient(config["hostname"], config["mac_address"], mqtt_cfg))
        roc_cfg = client_config.get("roc", {})
        if roc_cfg.get("enable", False):
            logging.info("Enabled ROC client")
            override_map = roc_cfg.get("override", {})
            mac_override_map = {}
            for name, mac_address in override_map.items():
                if name not in mac_addresses:
                    logging.error(
                        f"Cannot override MAC for {name}: device not found in mac-addresses"
                    )
                    continue
                mac_override_map[mac_addresses[name]] = mac_address
            clients.append(RocClient(mac_override_map))
        mop_cfg = client_config.get("mop", {})
        if mop_cfg.get("enable", False):
            clients.append(MopClient(mop_cfg["api_key"], mop_cfg["mop_xml"]))
            logging.info("Enabled MOP client")
    return ClientGroup(clients, tasks)
