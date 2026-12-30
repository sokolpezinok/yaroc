import asyncio
import functools
import struct
import unittest
from collections.abc import Callable, Coroutine
from datetime import datetime
from typing import Any
from unittest.mock import patch

from aiomqtt import MqttError

from yaroc.clients.mqtt import MqttClient
from yaroc.rs import HostInfo, SiPunch, SiPunchLog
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


class FakeMqttBroker:
    """Minimal in-process MQTT 3.1.1 broker for testing real aiomqtt reconnects."""

    def __init__(self) -> None:
        self.server: asyncio.Server | None = None
        self.port: int = 0
        self.connections: int = 0
        self.connected_event = asyncio.Event()
        self.publishes: list[tuple[str, bytes, int]] = []
        self.publish_event = asyncio.Event()
        self.drop_next_before_connack: bool = False
        self.blackhole_current: bool = False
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

    async def _handle_client(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter):
        self._writers.append(writer)
        conn_id: int | None = None
        try:
            while True:
                header = await reader.readexactly(1)
                packet_type = header[0] & 0xF0
                flags = header[0] & 0x0F
                remaining_len = await _read_remaining_length(reader)
                body = await reader.readexactly(remaining_len)

                if packet_type == 0x10:  # CONNECT
                    if self.drop_next_before_connack:
                        self.drop_next_before_connack = False
                        break
                    writer.write(b"\x20\x02\x00\x00")  # CONNACK accepted
                    await writer.drain()
                    self.connections += 1
                    conn_id = self.connections
                    self.connected_event.set()
                elif packet_type == 0x30:  # PUBLISH
                    if self.blackhole_current and conn_id == 1:
                        continue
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
                    if self.blackhole_current and conn_id == 1:
                        continue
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


def _make_punch_log(card: int = 46283, code: int = 47) -> SiPunchLog:
    now = datetime(2026, 12, 27, 20, 58, 0)
    punch = SiPunch.new(card, code, now, 2)
    host_info = HostInfo.new("invariant", "001122334455")
    return SiPunchLog.new(punch, host_info, now)


def _run_with_broker(
    fn: Callable[["TestMqttClient"], Coroutine[Any, Any, None]],
) -> Callable[["TestMqttClient"], None]:
    """Run an async MQTT test on `run_asyncio` (SelectorEventLoop on Windows for aiomqtt)."""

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

    def test_passes_optional_credentials_to_aiomqtt(self):
        with patch("yaroc.clients.mqtt._SafeAioMqttClient") as mock_client_cls:
            MqttClient(
                "ctrl1",
                "001122334455",
                {
                    "broker_url": "mqtt.example.com",
                    "broker_port": 1883,
                    "username": "alice",
                    "password": "secret",
                },
            )
        kwargs = mock_client_cls.call_args.kwargs
        self.assertEqual(kwargs["username"], "alice")
        self.assertEqual(kwargs["password"], "secret")

    def test_omits_credentials_when_unset(self):
        with patch("yaroc.clients.mqtt._SafeAioMqttClient") as mock_client_cls:
            MqttClient(
                "ctrl1",
                "001122334455",
                {"broker_url": "mqtt.example.com", "broker_port": 1883},
            )
        kwargs = mock_client_cls.call_args.kwargs
        self.assertIsNone(kwargs["username"])
        self.assertIsNone(kwargs["password"])

    @_run_with_broker
    async def test_reconnects_after_broker_disconnect(self):
        client = MqttClient(
            "invariant",
            "001122334455",
            {"broker_url": "127.0.0.1", "broker_port": self.broker.port},
        )
        real_sleep = asyncio.sleep

        async def fast_sleep(_delay: float):
            await real_sleep(0.01)

        with patch("yaroc.clients.mqtt.sleep", side_effect=fast_sleep):
            loop_task = asyncio.create_task(client.loop())
            try:
                await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
                self.assertEqual(self.broker.connections, 1)

                await asyncio.wait_for(client.send_punch(_make_punch_log(46283, 47)), timeout=2.0)
                self.assertEqual(len(self.broker.publishes), 1)

                # Simulate unexpected broker disconnect
                self.broker.connected_event.clear()
                self.broker.drop_all_connections()

                # Client must detect the disconnect and reconnect
                await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
                self.assertEqual(self.broker.connections, 2)

                # Subsequent QoS 1 punch must succeed over the reconnected session
                await asyncio.wait_for(client.send_punch(_make_punch_log(46284, 47)), timeout=2.0)
                self.assertEqual(len(self.broker.publishes), 2)
            finally:
                loop_task.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await loop_task

    @_run_with_broker
    async def test_reconnects_after_failed_reconnect_before_connack(self):
        client = MqttClient(
            "invariant",
            "001122334455",
            {"broker_url": "127.0.0.1", "broker_port": self.broker.port},
        )
        real_sleep = asyncio.sleep

        async def fast_sleep(_delay: float):
            await real_sleep(0.01)

        with patch("yaroc.clients.mqtt.sleep", side_effect=fast_sleep):
            loop_task = asyncio.create_task(client.loop())
            try:
                await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
                self.assertEqual(self.broker.connections, 1)

                # Drop first connection and make the first reconnect fail before CONNACK
                self.broker.connected_event.clear()
                self.broker.drop_next_before_connack = True
                self.broker.drop_all_connections()

                # Client must recover on the following attempt
                await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
                self.assertEqual(self.broker.connections, 2)

                await asyncio.wait_for(client.send_punch(_make_punch_log(46285, 47)), timeout=2.0)
                self.assertEqual(len(self.broker.publishes), 1)
            finally:
                loop_task.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await loop_task

    @_run_with_broker
    async def test_reconnects_and_retransmits_after_stalled_connection(self):
        client = MqttClient(
            "invariant",
            "001122334455",
            {"broker_url": "127.0.0.1", "broker_port": self.broker.port},
        )
        client.client.timeout = 0.2
        client.client._keepalive = 1
        real_sleep = asyncio.sleep

        async def fast_sleep(_delay: float):
            await real_sleep(0.01)

        with patch("yaroc.clients.mqtt.sleep", side_effect=fast_sleep):
            loop_task = asyncio.create_task(client.loop())
            try:
                await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
                self.assertEqual(self.broker.connections, 1)

                # Silently blackhole packets on connection 1 (no PUBACK, no PINGRESP)
                self.broker.connected_event.clear()
                self.broker.blackhole_current = True
                with self.assertRaisesRegex(MqttError, "Operation timed out"):
                    await client.send_punch(_make_punch_log(46283, 47))
                self.assertEqual(len(self.broker.publishes), 0)

                # Keepalive detects the dead socket and reconnects on connection 2
                await asyncio.wait_for(self.broker.connected_event.wait(), timeout=5.0)
                self.assertEqual(self.broker.connections, 2)

                # Unacknowledged QoS 1 punch is retransmitted on the reconnected session
                await asyncio.wait_for(self.broker.publish_event.wait(), timeout=2.0)
                self.assertEqual(len(self.broker.publishes), 1)

                # Subsequent disconnect and reconnect after retransmit must still work
                self.broker.connected_event.clear()
                self.broker.drop_all_connections()
                await asyncio.wait_for(self.broker.connected_event.wait(), timeout=2.0)
                self.assertEqual(self.broker.connections, 3)

                await asyncio.wait_for(client.send_punch(_make_punch_log(46284, 47)), timeout=2.0)
                self.assertEqual(len(self.broker.publishes), 2)
            finally:
                loop_task.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await loop_task
