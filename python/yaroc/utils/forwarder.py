import asyncio
import datetime
import logging
import signal
import time
from concurrent.futures import ThreadPoolExecutor

from yaroc.clients.mqtt import MqttClient
from yaroc.clients.roc import RocClient

from ..clients.client import ClientGroup
from ..pb.status_pb2 import DeviceEvent, EventType, Status
from ..rs import (
    CellularLog,
    Event,
    HostInfo,
    MeshtasticLog,
    MeshtasticPunches,
    MessageHandler,
    SiPunch,
    SiPunchLog,
)
from .status import StatusDrawer
from .sys_info import create_sys_minicallhome, is_windows


class Forwarder:
    def __init__(
        self,
        host_info: HostInfo,
        client_group: ClientGroup,
        handler: MessageHandler,
        drawer: StatusDrawer = StatusDrawer({}),
        mch_interval: int | float | None = None,
    ):
        self.host_info = host_info
        self.client_group = client_group
        self.executor = ThreadPoolExecutor(max_workers=1)
        self.drawer = drawer
        self.handler = handler
        self._codes: set[int] = set()
        self._tasks: set[asyncio.Task] = set()
        self._mch_interval = mch_interval
        self._draw_needed = asyncio.Event()

    @property
    def codes(self) -> set[int]:
        return self._codes

    async def _handle_punches(self, punches: list[SiPunchLog]):
        tasks = []
        for punch_log in punches:
            logging.info(punch_log)
            self._codes.add(punch_log.punch.code)
            tasks.append(self.client_group.send_punch(punch_log))
        await asyncio.gather(*tasks, return_exceptions=True)

    async def _handle_punch(self, punch: SiPunch):
        now = datetime.datetime.now()
        punch_log = SiPunchLog.new(punch, self.host_info, now)
        latency = punch_log.latency.total_seconds()
        logging.info(
            f"{punch.card} punched {punch.code} at {punch.time:%H:%M:%S.%f}, latency "
            f"{latency:3.2f}s"
        )
        self._codes.add(punch.code)
        await self.client_group.send_punch(punch_log)

    async def _handle_cellular_log(self, log: CellularLog):
        logging.info(log)
        proto_bytes = log.to_proto()
        if proto_bytes is not None:
            try:
                status = Status.FromString(proto_bytes)
                await self.client_group.send_status(status, log.mac_address())
            except Exception as err:
                logging.error(f"Failed to forward status: {err}")

    async def _handle_meshtastic_log(self, log: MeshtasticLog):
        logging.info(log)
        try:
            await self.client_group.send_meshtastic(log)
        except Exception as err:
            logging.error(f"Failed to forward Meshtastic log: {err}")

    async def _handle_meshtastic_punches(self, punches: MeshtasticPunches):
        try:
            for punch_log in punches.punch_logs:
                logging.info(punch_log)
                self._codes.add(punch_log.punch.code)
            await self.client_group.send_meshtastic(punches)
        except Exception as err:
            logging.error(f"Failed to forward Meshtastic punches: {err}")

    async def _handle_device_event(self, added: bool, device: str):
        device_event = DeviceEvent()
        device_event.port = device
        device_event.type = EventType.Added if added else EventType.Removed  # type: ignore
        status = Status()
        status.dev_event.CopyFrom(device_event)
        await self.client_group.send_status(status, self.host_info.mac_address)

    async def periodic_mini_call_home(self):
        if self._mch_interval is not None:
            enrich_status = None
            import sys

            if sys.platform == "linux" and any(
                isinstance(client, (MqttClient, RocClient)) for client in self.client_group.clients
            ):
                try:
                    from yaroc.utils.modem_manager import ModemManager

                    mm = await ModemManager.new()
                    logging.info("ModemManager initialized")
                    enrich_status = mm.enrich_status
                except Exception as err:
                    logging.error(f"Error while setting up modem manager: {err}")

            await asyncio.sleep(self._mch_interval)
            while True:
                time_start = time.time()
                mini_call_home = create_sys_minicallhome()
                for code in self.codes:
                    mini_call_home.codes.append(code)
                status = Status()
                status.mini_call_home.CopyFrom(mini_call_home)
                if enrich_status is not None:
                    await enrich_status(status)
                await self.client_group.send_status(status, self.host_info.mac_address)
                await asyncio.sleep(max(0.0, self._mch_interval - (time.time() - time_start)))

    async def _draw_status_loop(self, interval: float = 60.0):
        loop = asyncio.get_running_loop()
        next_draw = loop.time() + interval
        while True:
            timeout = max(0.0, next_draw - loop.time())
            try:
                await asyncio.wait_for(self._draw_needed.wait(), timeout=timeout)
                self._draw_needed.clear()
            except TimeoutError:
                pass
            next_draw = loop.time() + interval
            try:
                node_infos = self.handler.node_infos()
                await loop.run_in_executor(self.executor, self.drawer.draw_status, node_infos)
            except Exception as e:
                logging.error(f"Error while drawing status table: {e}")

    def handle_event(self, ev: Event) -> asyncio.Task | None:
        match ev:
            case Event.SiPunchLogs(logs):
                return asyncio.create_task(self._handle_punches(logs))
            case Event.SiPunch(punch):
                return asyncio.create_task(self._handle_punch(punch))
            case Event.CellularLog(log):
                return asyncio.create_task(self._handle_cellular_log(log))
            case Event.MeshtasticPunches(msh_punches):
                return asyncio.create_task(self._handle_meshtastic_punches(msh_punches))
            case Event.MeshtasticLog(log):
                return asyncio.create_task(self._handle_meshtastic_log(log))
            case Event.DeviceEvnt(added, device):
                return asyncio.create_task(self._handle_device_event(added, device))
            case Event.NodeConnected() | Event.NodeDisconnected() | Event.NodeTimedOut():
                self._draw_needed.set()
                return None
        return None

    async def handle_messages(self):
        while True:
            try:
                ev = await self.handler.next_event()
                task = self.handle_event(ev)
                if task is not None:
                    self._tasks.add(task)
                    task.add_done_callback(self._tasks.discard)
            except Exception as e:
                logging.error(f"Error while getting next message: {e}")

    async def loop(self):
        def handle_exception(loop, context):
            msg = context.get("exception", context["message"])
            logging.error(f"Caught exception: {msg}")

        def shutdown(signum=None, frame=None):
            if signum is not None:
                signal_name = signal.Signals(signum).name
                logging.info(f"Received signal {signal_name} ({signum}). Initiating shutdown...")
            shutdown_event.set()

        asyncio.get_running_loop().set_exception_handler(handle_exception)
        shutdown_event = asyncio.Event()

        if is_windows():
            signal.signal(signal.SIGTERM, shutdown)
            signal.signal(signal.SIGINT, shutdown)
        else:
            loop = asyncio.get_running_loop()
            for sig in (signal.SIGTERM, signal.SIGINT):
                loop.add_signal_handler(sig, shutdown)

        tasks = [
            asyncio.create_task(self.client_group.loop()),
            asyncio.create_task(self.handle_messages()),
            asyncio.create_task(self.periodic_mini_call_home()),
        ]
        if self.drawer.enabled:
            tasks.append(asyncio.create_task(self._draw_status_loop()))

        try:
            await shutdown_event.wait()
        except asyncio.exceptions.CancelledError:
            logging.info("Interrupted, exiting ...")

        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

        self.executor.shutdown(wait=True)
        self.drawer.clear()
        logging.info("Main loop shutting down")
