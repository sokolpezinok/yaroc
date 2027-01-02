import logging
import sys
from asyncio import Task
from datetime import timedelta
from typing import Any, Dict, Literal

from ..clients.client import Client, ClientGroup
from ..clients.mop import MopClient
from ..clients.mqtt import BROKER_PORT, BROKER_URL, SIM7020MqttClient
from ..clients.roc import RocClient
from ..clients.sirap import SirapClient
from ..rs import MessageHandler, MessageHandlerBuilder, MqttClient, MqttConfig, SerialClient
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

# Known config schemas: None marks a leaf or freeform user map whose keys are not checked.
_CLIENT_SCHEMAS: dict[str, dict[str, Any] | None] = {
    "serial": {"enable": None, "port": None, "retry": None, "watch_si_usb": None},
    "roc": {"enable": None, "override": None},
    "sirap": {"enable": None, "ip": None, "port": None},
    "mop": {"enable": None, "api_key": None, "mop_xml": None},
    "mqtt": {
        "enable": None,
        "broker_url": None,
        "broker_port": None,
        "username": None,
        "password": None,
    },
    "sim7020": {
        "enable": None,
        "port": None,
        "apn": None,
        "bands": None,
        "broker_url": None,
        "broker_port": None,
    },
}

_YAROCD_SCHEMA: dict[str, Any] = {
    "log_level": None,
    "display": {"model": None, "busy_pin": None, "ignore": None},
    "mqtt": {"broker_url": None, "broker_port": None, "username": None, "password": None},
    "mac-addresses": None,
    "meshtastic": {"watch_usb": None, "tcp": None, "timeout": None, "main_channel": None},
    "client": {k: _CLIENT_SCHEMAS[k] for k in ("serial", "roc", "sirap", "mop")},
}

_SEND_PUNCH_SCHEMA: dict[str, Any] = {
    "log_level": None,
    "mac_address": None,
    "hostname": None,
    "call_home_interval": None,
    "punch_source": {
        "usb": {"enable": None},
        "fake": {"enable": None, "interval": None, "card": None, "code": None},
    },
    "meshtastic": {"watch_usb": None, "tcp": None, "mac-addresses": None},
    "client": _CLIENT_SCHEMAS,
}


def _warn_unknown_keys(data: Any, schema: dict[str, Any], prefix: str = "") -> None:
    if not isinstance(data, dict):
        return
    for key, value in data.items():
        full_key = f"{prefix}.{key}" if prefix else key
        if key not in schema:
            logging.warning(f"Unknown configuration key '{full_key}' (ignored)")
            continue
        subschema = schema[key]
        if subschema is None:
            continue
        if isinstance(value, dict):
            _warn_unknown_keys(value, subschema, full_key)
        elif isinstance(value, list):
            for idx, item in enumerate(value):
                if isinstance(item, dict):
                    _warn_unknown_keys(item, subschema, f"{full_key}[{idx}]")


def validate_config(
    config: Dict[str, Any],
    mode: Literal["yarocd", "send-punch"] | None = None,
) -> None:
    """Validate config fields for yarocd and send-punch, exiting on missing required fields."""
    if mode == "yarocd":
        _warn_unknown_keys(config, _YAROCD_SCHEMA)
    elif mode == "send-punch":
        _warn_unknown_keys(config, _SEND_PUNCH_SCHEMA)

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

    mqtt_client = client_config.get("mqtt", {})
    if isinstance(mqtt_client, dict) and mqtt_client.get("enable", False):
        if mqtt_client.get("password") is not None and mqtt_client.get("username") is None:
            errors.append(
                "Missing required field 'client.mqtt.username' "
                "(required when client.mqtt.password is set)"
            )
        elif mqtt_client.get("username") is not None and mqtt_client.get("password") is None:
            errors.append(
                "Missing required field 'client.mqtt.password' "
                "(required when client.mqtt.username is set)"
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
            mqtt_config = MqttConfig()
            mqtt_config.url = mqtt_cfg.get("broker_url", BROKER_URL)
            mqtt_config.port = mqtt_cfg.get("broker_port", BROKER_PORT)
            username = mqtt_cfg.get("username")
            password = mqtt_cfg.get("password")
            if username is not None and password is not None:
                mqtt_config.credentials = (username, password)
            clients.append(MqttClient(config["hostname"], config["mac_address"], mqtt_config))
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
