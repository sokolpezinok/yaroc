import asyncio
import functools
import struct
import unittest
from collections.abc import Callable, Coroutine
from datetime import datetime
from typing import Any

from yaroc.pb.status_pb2 import Disconnected, Status
from yaroc.rs import HostInfo, MqttClient, MqttConfig, SiPunch, SiPunchLog
from yaroc.utils.sys_info import run_asyncio


async def _read_remaining_length(reader: asyncio.StreamReader) -> int:
    multiplier = 1
    value = 0
    while True:
        encoded = (await reader.readexactly(1))[0]
        value += (encoded & 0x7F) * multiplier
        if (encoded & 0x80) == 0:
            return value
        multiplier *= 128


def _read_mqtt_bytes(buf: bytes, offset: int) -> tuple[bytes, int]:
    length = struct.unpack("!H", buf[offset : offset + 2])[0]
    offset += 2
    return buf[offset : offset + length], offset + length


class FakeMqttBroker:
    """Minimal in-process MQTT 3.1.1 broker for testing PyO3 MqttClient bindings."""

    def __init__(self) -> None:
        self.server: asyncio.Server | None = None
        self.port: int = 0
        self.connections: int = 0
        self.connected_event = asyncio.Event()
        self.publishes: list[tuple[str, bytes, int]] = []
        self.publish_event = asyncio.Event()
        self.last_credentials: tuple[str, str] | None = None
        self._writers: list[asyncio.StreamWriter] = []

    async def start(self):
        self.server = await asyncio.start_server(self._handle_client, "127.0.0.1", 0)
        sock = self.server.sockets[0]
        self.port = sock.getsockname()[1]

    async def stop(self):
        self.drop_all_connections()
        if self.server is not None:
            self.server.close()
            await self.server.wait_closed()

    def drop_all_connections(self):
        for writer in list(self._writers):
            writer.close()
        self._writers.clear()

    def _parse_connect_credentials(self, body: bytes) -> tuple[str, str] | None:
        offset = 0
        _, offset = _read_mqtt_bytes(body, offset)  # protocol name
        offset += 1  # protocol level
        connect_flags = body[offset]
        offset += 3  # flags + keepalive
        has_will = bool(connect_flags & 0x04)
        has_password = bool(connect_flags & 0x40)
        has_username = bool(connect_flags & 0x80)
        _, offset = _read_mqtt_bytes(body, offset)  # client id
        if has_will:
            _, offset = _read_mqtt_bytes(body, offset)  # will topic
            _, offset = _read_mqtt_bytes(body, offset)  # will payload
        if not has_username:
            return None
        username_bytes, offset = _read_mqtt_bytes(body, offset)
        password = ""
        if has_password:
            password_bytes, offset = _read_mqtt_bytes(body, offset)
            password = password_bytes.decode("utf-8")
        return (username_bytes.decode("utf-8"), password)

    async def _handle_client(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter):
        self._writers.append(writer)
        try:
            while True:
                header = await reader.readexactly(1)
                packet_type = header[0] & 0xF0
                flags = header[0] & 0x0F
                remaining_len = await _read_remaining_length(reader)
                body = await reader.readexactly(remaining_len)

                if packet_type == 0x10:  # CONNECT
                    self.last_credentials = self._parse_connect_credentials(body)
                    writer.write(b"\x20\x02\x00\x00")  # CONNACK accepted
                    await writer.drain()
                    self.connections += 1
                    self.connected_event.set()
                elif packet_type == 0x30:  # PUBLISH
                    qos = (flags >> 1) & 0x03
                    topic_len = struct.unpack("!H", body[:2])[0]
                    topic = body[2 : 2 + topic_len].decode("utf-8")
                    offset = 2 + topic_len
                    if qos > 0:
                        mid = body[offset : offset + 2]
                        offset += 2
                        writer.write(b"\x40\x02" + mid)  # PUBACK
                        await writer.drain()
                    payload = body[offset:]
                    self.publishes.append((topic, payload, qos))
                    self.publish_event.set()
                elif packet_type == 0xC0:  # PINGREQ
                    writer.write(b"\xd0\x00")  # PINGRESP
                    await writer.drain()
                elif packet_type == 0xE0:  # DISCONNECT
                    break
        except (asyncio.IncompleteReadError, ConnectionError, OSError):
            pass
        finally:
            if writer in self._writers:
                self._writers.remove(writer)
            writer.close()


def _make_config(port: int, credentials: tuple[str, str] | None = None) -> MqttConfig:
    cfg = MqttConfig()
    cfg.url = "127.0.0.1"
    cfg.port = port
    cfg.credentials = credentials
    return cfg


def _make_punch_log(card: int = 46283, code: int = 47) -> SiPunchLog:
    now = datetime(2026, 12, 27, 20, 58, 0)
    punch = SiPunch.new(card, code, now, 2)
    host_info = HostInfo.new("invariant", "001122334455")
    return SiPunchLog.new(punch, host_info, now)


def _run_with_broker(
    fn: Callable[["TestMqttClient"], Coroutine[Any, Any, None]],
) -> Callable[["TestMqttClient"], None]:
    """Run an async MQTT test on `run_asyncio`."""

    @functools.wraps(fn)
    def wrapper(self: "TestMqttClient") -> None:
        async def _runner() -> None:
            self.broker = FakeMqttBroker()
            await self.broker.start()
            try:
                await fn(self)
            finally:
                await self.broker.stop()

        run_asyncio(_runner())

    return wrapper


class TestMqttClient(unittest.TestCase):
    broker: FakeMqttBroker

    @_run_with_broker
    async def test_pyo3_publish_punch_status_and_credentials(self):
        cfg = _make_config(self.broker.port, credentials=("alice", "secret"))
        client = MqttClient("ctrl1", "001122334455", cfg, reconnect_delay_ms=10)
        status = Status()
        status.disconnected.CopyFrom(Disconnected(client_name="ctrl1"))
        expected_status_payload = status.SerializeToString()

        loop_task = asyncio.create_task(client.loop())
        try:
            await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
            self.assertEqual(self.broker.last_credentials, ("alice", "secret"))

            await asyncio.wait_for(client.send_punch(_make_punch_log(46283, 47)), timeout=2.0)
            await asyncio.wait_for(client.send_status(status, "001122334455"), timeout=2.0)

            while len(self.broker.publishes) < 2:
                self.broker.publish_event.clear()
                await asyncio.wait_for(self.broker.publish_event.wait(), timeout=2.0)

            self.assertEqual(self.broker.publishes[0][0], "yar/001122334455/p")
            self.assertEqual(self.broker.publishes[0][2], 1)
            self.assertEqual(
                self.broker.publishes[1],
                ("yar/001122334455/status", expected_status_payload, 0),
            )
        finally:
            loop_task.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await loop_task

    @_run_with_broker
    async def test_loop_cancellation_aborts_background_task(self):
        cfg = _make_config(self.broker.port)
        client = MqttClient("invariant", "001122334455", cfg, reconnect_delay_ms=10)
        loop_task = asyncio.create_task(client.loop())
        await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
        self.assertEqual(self.broker.connections, 1)

        loop_task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await loop_task

        # Dropping the broker connection after cancel must not trigger reconnects from a leaked task
        self.broker.connected_event.clear()
        self.broker.drop_all_connections()
        await asyncio.sleep(0.05)
        self.assertEqual(self.broker.connections, 1)

        # Restarting loop() on the same client must acquire the event loop without deadlocking
        loop_task2 = asyncio.create_task(client.loop())
        try:
            await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
            self.assertEqual(self.broker.connections, 2)
        finally:
            loop_task2.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await loop_task2
