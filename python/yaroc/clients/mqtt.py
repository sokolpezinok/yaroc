import logging
import math
from asyncio import Lock, get_running_loop
from dataclasses import dataclass
from datetime import timedelta
from typing import Any, Dict

from ..pb.punches_pb2 import Punches
from ..pb.status_pb2 import CellNetworkType, Status
from ..rs import MeshtasticLog, MeshtasticPunches, SiPunchLog, current_timestamp_millis
from ..utils.async_serial import AsyncATCom
from ..utils.retries import BackoffBatchedRetries
from ..utils.sim7020 import DEFAULT_BANDS, SIM7020Interface
from .client import Client

DEFAULT_APN = "lpwa.vodafone.com"
BROKER_URL = "broker.emqx.io"
BROKER_PORT = 1883
CONNECT_TIMEOUT = 35


@dataclass
class Topics:
    punch: str
    status: str

    @staticmethod
    def from_mac(mac_address: str):
        return Topics(
            f"yar/{mac_address}/p",
            f"yar/{mac_address}/status",
        )


class SIM7020MqttClient(Client):
    """Class for an MQTT client using SIM7020's AT commands"""

    def __init__(
        self,
        hostname: str,
        mac_address: str,
        async_at: AsyncATCom,
        config: Dict[str, Any],
        connect_timeout: float = CONNECT_TIMEOUT,
    ):
        self.topics = Topics.from_mac(mac_address)
        self._name = f"SIM7020-{hostname}"
        bands = config.get("bands", DEFAULT_BANDS)
        self._sim7020 = SIM7020Interface(
            async_at,
            self.topics.status,
            self._name,
            connect_timeout,
            config.get("broker_url", BROKER_URL),
            config.get("broker_port", BROKER_PORT),
            config.get("apn", DEFAULT_APN),
            bands,
        )
        self._include_sending_timestamp = False
        self._retries = BackoffBatchedRetries(
            self._send_punches, False, 2.0, math.sqrt(2.0), timedelta(hours=3), batch_count=4
        )
        self._lock = Lock()

    def name(self) -> str:
        return self._name

    async def loop(self):
        async with self._lock:
            await self._sim7020.setup()
        # Sleep forever
        await get_running_loop().create_future()

    async def _send_punches(self, punches: list[bytes]) -> list[bool]:
        punches_proto = Punches()
        for punch in punches:
            punches_proto.punches.append(punch)
        if self._include_sending_timestamp:
            punches_proto.sending_timestamp.millis_epoch = current_timestamp_millis()
        async with self._lock:
            res = await self._sim7020.mqtt_send(
                self.topics.punch, punches_proto.SerializeToString(), qos=1
            )
            if isinstance(res, str):
                logging.error(f"Sending of punches failed: {res}")
                return [False] * len(punches)
            return [True] * len(punches)

    async def send_punch(
        self,
        punch_log: SiPunchLog,
    ):
        await self._retries.send(punch_log.punch.raw)

    async def send_status(self, status: Status, mac_addr: str):
        if status.WhichOneof("msg") == "mini_call_home":
            async with self._lock:
                res = await self._sim7020.get_signal_info()
                if res is not None:
                    (rsrp_dbm, cellid, snr, ecl) = res
                    mch = status.mini_call_home
                    mch.rsrp_dbm = rsrp_dbm
                    mch.signal_snr_cb = snr * 10
                    mch.cellid = cellid
                    if ecl == 0:
                        mch.network_type = CellNetworkType.NbIotEcl0  # type: ignore
                    elif ecl == 1:
                        mch.network_type = CellNetworkType.NbIotEcl1  # type: ignore
                    elif ecl == 2:
                        mch.network_type = CellNetworkType.NbIotEcl2  # type: ignore

        await self._send(self.topics.status, status.SerializeToString(), "MiniCallHome")

    async def send_meshtastic(self, msg: MeshtasticLog | MeshtasticPunches):
        if isinstance(msg, MeshtasticLog):
            await self._send(msg.mqtt_topic, msg.service_envelope, "MeshtasticLog")
        elif isinstance(msg, MeshtasticPunches):
            await self._send(msg.mqtt_topic, msg.service_envelope, "MeshtasticPunches", 1)

    async def _send(self, topic: str, message: bytes, message_type: str, qos: int = 0) -> bool:
        async with self._lock:
            res = await self._sim7020.mqtt_send(topic, message, qos)
            if isinstance(res, str):
                logging.error(f"MQTT sending of {message_type} failed: {res}")
                return False
            logging.info(f"{message_type} sent via MQTT")
            return res
