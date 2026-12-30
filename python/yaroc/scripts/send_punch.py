import logging
import socket
import sys

from ..rs import HostInfo
from ..utils.cli import load_config_or_exit, parse_daemon_args
from ..utils.container import (
    create_clients,
    create_message_handler,
    setup_logging,
    validate_config,
)
from ..utils.forwarder import Forwarder
from ..utils.sys_info import eth_mac_addr, run_asyncio


async def main_loop(config_path: str | None = None):
    loaded_path, config = load_config_or_exit("send-punch.toml", config_path)

    if "mac_address" not in config:
        config["mac_address"] = eth_mac_addr()

    client_config = config.get("client", {})

    def is_client_enabled(client_name: str) -> bool:
        client = client_config.get(client_name, {})
        return isinstance(client, dict) and client.get("enable", False)

    if is_client_enabled("mqtt") or is_client_enabled("sim7020") or is_client_enabled("roc"):
        if config["mac_address"] is None:
            print(
                "Error: MAC address is required for MQTT, SIM7020, and ROC clients",
                file=sys.stderr,
            )
            sys.exit(1)
    elif config["mac_address"] is None:
        # Irrelevant setting that will be ignored.
        # TODO: refactor Client class so that this hack is not needed
        config["mac_address"] = "000000000000"

    hostname = socket.gethostname()
    config["hostname"] = hostname

    setup_logging(config.get("log_level"))
    logging.info(f"Loaded config from {loaded_path}")
    validate_config(config, mode="send-punch")
    logging.info(f"Starting SendPunch for {hostname}/{config['mac_address']}")

    client_group = await create_clients(config)
    if client_group.len() == 0:
        logging.warning("No clients enabled, will listen to punches but nothing will be sent")
    host_info = HostInfo.new(hostname, config["mac_address"])
    mch_interval = config.get("call_home_interval", 30)
    handler = create_message_handler(config.get("punch_source"), config.get("meshtastic"))

    forwarder = Forwarder(host_info, client_group, handler, mch_interval=mch_interval)
    await forwarder.loop()


def main():
    args = parse_daemon_args(
        "send-punch",
        "YAROC punch sender daemon for online controls",
        "send-punch.toml",
    )
    run_asyncio(main_loop(args.config))
