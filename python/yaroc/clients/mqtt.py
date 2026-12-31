import logging
import math
from asyncio import Handle, Lock, get_running_loop, sleep
from dataclasses import dataclass
from datetime import timedelta
from typing import Any, Dict

from aiomqtt import Client as AioMqttClient
from aiomqtt import MqttCodeError, MqttError
from aiomqtt.client import Will

from ..pb.punches_pb2 import Punches
from ..pb.status_pb2 import CellNetworkType, Disconnected, Status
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


class _SafeAioMqttClient(AioMqttClient):
    """AioMqttClient subclass that works around aiomqtt 2.5.x lifecycle bugs.

    1. Selector writer/reader leaks: `_on_socket_register_write` schedules
       `loop.add_writer` via `call_soon_threadsafe`, while `_on_socket_unregister_write`
       calls `loop.remove_writer` synchronously and `_on_socket_close` never calls
       `loop.remove_writer`. If a write is unregistered or the socket is closed before the
       queued `add_writer` callback runs, a closed fd ends up in the selector's writer set
       (causing `WinError 10038` on Windows and `ENOENT` on fd reuse on Linux).
    2. Reconnect before-CONNACK race: after an unexpected disconnect, `__aexit__` leaves
       `_connected` done and `_disconnected` done. On the next `__aenter__`, aiomqtt skips
       waiting for CONNACK and only resets `_disconnected` after `run_in_executor` finishes.
       If the broker closes the socket before CONNACK and `_on_disconnect` runs in that
       window, it sees the stale done `_disconnected` and drops the event, causing the
       client loop to hang on a brand-new `_disconnected` future.
    """

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        self._pending_reader_handles: Dict[int, Handle] = {}
        self._pending_writer_handles: Dict[int, Handle] = {}
        super().__init__(*args, **kwargs)

    async def __aenter__(self):
        if not self._lock.locked():
            loop = get_running_loop()
            if self._connected.done():
                self._connected = loop.create_future()
            if self._disconnected.done():
                self._disconnected = loop.create_future()
        return await super().__aenter__()

    def _on_disconnect(
        self,
        client: Any,
        userdata: Any,
        flags: Any,
        reason_code: Any,
        properties: Any = None,
    ) -> None:
        if not self._connected.done():
            self._connected.set_exception(MqttCodeError(reason_code, "Disconnected before CONNACK"))
            return
        super()._on_disconnect(client, userdata, flags, reason_code, properties)

    def _on_socket_open(self, client: Any, userdata: Any, sock: Any) -> None:
        fileno = sock.fileno()
        if fileno < 0:
            return

        def callback() -> None:
            try:
                while True:
                    client.loop_read()
                    if hasattr(client._sock, "pending") and client._sock.pending() > 0:
                        continue
                    break
            except Exception as exc:
                if not self._disconnected.done():
                    self._disconnected.set_exception(exc)

        def create_misc_task() -> None:
            if sock.fileno() == fileno:
                self._misc_task = self._loop.create_task(self._misc_loop())

        handle: Handle | None = None

        def add_reader() -> None:
            if handle is not None and self._pending_reader_handles.get(fileno) is handle:
                del self._pending_reader_handles[fileno]
            if sock.fileno() == fileno:
                self._loop.add_reader(fileno, callback)

        handle = self._loop.call_soon_threadsafe(add_reader)
        self._pending_reader_handles[fileno] = handle
        self._loop.call_soon_threadsafe(create_misc_task)

    def _on_socket_close(self, client: Any, userdata: Any, sock: Any) -> None:
        fileno = sock.fileno()
        writer_handle = self._pending_writer_handles.pop(fileno, None)
        if writer_handle is not None:
            writer_handle.cancel()
        reader_handle = self._pending_reader_handles.pop(fileno, None)
        if reader_handle is not None:
            reader_handle.cancel()
        if fileno > -1:
            self._loop.remove_writer(fileno)
            self._loop.remove_reader(fileno)
        if self._misc_task is not None and not self._misc_task.done():
            self._loop.call_soon_threadsafe(self._misc_task.cancel)

    def _on_socket_register_write(self, client: Any, userdata: Any, sock: Any) -> None:
        fileno = sock.fileno()
        if fileno < 0:
            return

        def callback() -> None:
            try:
                client.loop_write()
            except Exception as exc:
                if not self._disconnected.done():
                    self._disconnected.set_exception(exc)

        handle: Handle | None = None

        def add_writer() -> None:
            if handle is not None and self._pending_writer_handles.get(fileno) is handle:
                del self._pending_writer_handles[fileno]
            if sock.fileno() == fileno:
                self._loop.add_writer(fileno, callback)

        handle = self._loop.call_soon_threadsafe(add_writer)
        self._pending_writer_handles[fileno] = handle

    def _on_socket_unregister_write(self, client: Any, userdata: Any, sock: Any) -> None:
        fileno = sock.fileno()
        handle = self._pending_writer_handles.pop(fileno, None)
        if handle is not None:
            handle.cancel()
        if fileno > -1:
            self._loop.remove_writer(fileno)


class MqttClient(Client):
    """Class for a simple MQTT reporting"""

    def __init__(self, hostname: str, mac_addr: str, config: Dict[str, Any]):
        self.topics: Dict[str, Topics] = {}
        self._name = f"aiomqtt-{hostname}"
        self.broker_url = config.get("broker_url", BROKER_URL)
        self.broker_port = config.get("broker_port", BROKER_PORT)

        disconnected = Disconnected()
        disconnected.client_name = self._name

        status = Status()
        status.disconnected.CopyFrom(disconnected)
        topics = self.get_topics(mac_addr)
        will = Will(topic=topics.status, payload=status.SerializeToString(), qos=1)

        self.client = _SafeAioMqttClient(
            self.broker_url,
            self.broker_port,
            username=config.get("username"),
            password=config.get("password"),
            timeout=20,
            will=will,
            identifier=self._name,
            clean_session=False,
            max_inflight_messages=100,
            logger=logging.getLogger(),
        )

    def get_topics(self, mac_addr: str) -> Topics:
        if mac_addr in self.topics:
            return self.topics[mac_addr]
        self.topics[mac_addr] = Topics.from_mac(mac_addr)
        return self.topics[mac_addr]

    def name(self) -> str:
        return self._name

    async def send_punch(
        self,
        punch_log: SiPunchLog,
    ):
        punches = Punches()
        try:
            punches.punches.append(punch_log.punch.raw)
        except Exception as err:
            logging.error(f"Creation of Punch proto failed: {err}")
        punches.sending_timestamp.millis_epoch = current_timestamp_millis()
        topics = self.get_topics(punch_log.host_info.mac_address)
        await self._send(topics.punch, punches.SerializeToString(), "Punch", 1)

    async def send_status(self, status: Status, mac_addr: str):
        topics = self.get_topics(mac_addr)
        await self._send(topics.status, status.SerializeToString(), "MiniCallHome")

    async def send_meshtastic(self, msg: MeshtasticLog | MeshtasticPunches):
        if isinstance(msg, MeshtasticLog):
            await self._send(msg.mqtt_topic, msg.service_envelope, "MeshtasticLog")
        elif isinstance(msg, MeshtasticPunches):
            await self._send(msg.mqtt_topic, msg.service_envelope, "MeshtasticPunches", 1)

    async def _send(self, topic: str, msg: bytes, message_type: str, qos: int = 0):
        try:
            await self.client.publish(topic, payload=msg, qos=qos)
            logging.info(f"{message_type} sent via MQTT")
        except MqttCodeError as e:
            raise ConnectionError(f"{message_type} not sent: {e}")

    async def loop(self):
        while True:
            try:
                async with self.client:
                    logging.info(f"Connected to mqtt://{self.broker_url}")
                    async for _ in self.client.messages:
                        pass

            except MqttError:
                logging.error(f"Connection lost to mqtt://{self.broker_url}")
                await sleep(5.0)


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
