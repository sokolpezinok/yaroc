import asyncio
import unittest
from unittest.mock import AsyncMock, MagicMock, patch

from yaroc.clients.client import ClientGroup
from yaroc.rs import Event, HostInfo
from yaroc.utils.forwarder import Forwarder
from yaroc.utils.status import StatusDrawer


async def _block_forever():
    await asyncio.Event().wait()


def _make_forwarder(drawer: StatusDrawer) -> Forwarder:
    host_info = HostInfo.new("test", "001122334455")
    client_group = MagicMock(spec=ClientGroup)
    client_group.loop = AsyncMock(side_effect=_block_forever)
    handler = MagicMock()
    handler.next_event = AsyncMock(side_effect=_block_forever)
    handler.node_infos = MagicMock(return_value=[])
    return Forwarder(host_info, client_group, handler, drawer)


class TestForwarder(unittest.IsolatedAsyncioTestCase):
    async def test_node_transition_events_trigger_redraw(self):
        drawer = StatusDrawer({})
        forwarder = _make_forwarder(drawer)

        for event in (
            Event.NodeConnected(mac_address="001122334455", name="spe01"),
            Event.NodeDisconnected(mac_address="001122334455", name="spe01"),
            Event.NodeTimedOut(mac_address="001122334455", name="spe01"),
        ):
            forwarder._draw_needed.clear()
            task = forwarder.handle_event(event)
            self.assertIsNone(task)
            self.assertTrue(forwarder._draw_needed.is_set())

        forwarder.executor.shutdown(wait=True)

    async def test_loop_skips_draw_status_when_display_disabled(self):
        drawer = StatusDrawer({})
        self.assertFalse(drawer.enabled)
        forwarder = _make_forwarder(drawer)

        draw_loop_started = asyncio.Event()

        async def fake_draw_loop():
            draw_loop_started.set()
            await asyncio.Event().wait()

        with patch.object(forwarder, "_draw_status_loop", side_effect=fake_draw_loop):
            loop = asyncio.get_running_loop()
            with patch.object(loop, "add_signal_handler"):
                task = asyncio.create_task(forwarder.loop())
                await asyncio.sleep(0.02)
                self.assertFalse(draw_loop_started.is_set())
                task.cancel()
                await task

    async def test_loop_starts_draw_status_when_display_enabled(self):
        drawer = StatusDrawer({})
        drawer.epd = MagicMock()
        self.assertTrue(drawer.enabled)
        forwarder = _make_forwarder(drawer)

        draw_loop_started = asyncio.Event()

        async def fake_draw_loop():
            draw_loop_started.set()
            await asyncio.Event().wait()

        with patch.object(forwarder, "_draw_status_loop", side_effect=fake_draw_loop):
            loop = asyncio.get_running_loop()
            with patch.object(loop, "add_signal_handler"):
                task = asyncio.create_task(forwarder.loop())
                await asyncio.wait_for(draw_loop_started.wait(), timeout=1.0)
                task.cancel()
                await task
                drawer.epd.Clear.assert_called_once()
