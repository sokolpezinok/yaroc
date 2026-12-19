import sys
import unittest
from unittest.mock import AsyncMock, MagicMock

from yaroc.clients.roc import RocClient
from yaroc.pb.status_pb2 import CellNetworkType, Status

if sys.platform == "linux":
    from dbus_fast import Variant

    from yaroc.utils.modem_manager import ModemManager, SignalInfo
    from yaroc.utils.sys_info import NetworkType


@unittest.skipUnless(sys.platform == "linux", "ModemManager is only supported on Linux")
class TestSignalInfo(unittest.TestCase):
    def test_repr(self):
        ns = SignalInfo(NetworkType.Lte, -86, 11)
        self.assertEqual(f"{ns}", "LTE RSRP -86dBm, SNR 11dB")

    def test_repr_nr5g(self):
        ns = SignalInfo(NetworkType.Nr5g, -78, 16)
        self.assertEqual(f"{ns}", "NR5G RSRP -78dBm, SNR 16dB")

        ns_no_snr = SignalInfo(NetworkType.Nr5g, -78, None)
        self.assertEqual(f"{ns_no_snr}", "NR5G RSRP -78dBm")


@unittest.skipUnless(sys.platform == "linux", "ModemManager is only supported on Linux")
class TestModemManagerNr5g(unittest.IsolatedAsyncioTestCase):
    async def test_get_signal_nr5g(self):
        mm = ModemManager(MagicMock(), MagicMock(), MagicMock())
        signal_iface = MagicMock()
        signal_iface.get_lte = AsyncMock(return_value={})
        signal_iface.get_umts = AsyncMock(return_value={})
        signal_iface.get_gsm = AsyncMock(return_value={})
        signal_iface.get_nr5g = AsyncMock(
            return_value={"rsrp": Variant("d", -78.4), "snr": Variant("d", 0.0)}
        )
        mm.get_modem_interface = AsyncMock(return_value=signal_iface)  # type: ignore[method-assign]

        info = await mm.get_signal("/org/freedesktop/ModemManager1/Modem/0")
        self.assertEqual(info, SignalInfo(NetworkType.Nr5g, -78.4, 0.0))

    async def test_enrich_status_nr5g(self):
        mm = ModemManager(MagicMock(), MagicMock(), MagicMock())
        mm.get_modems = AsyncMock(return_value=["/org/freedesktop/ModemManager1/Modem/0"])  # type: ignore[method-assign]
        mm.get_cellid = AsyncMock(return_value=0x1234)  # type: ignore[method-assign]

        mm.get_signal = AsyncMock(return_value=SignalInfo(NetworkType.Nr5g, -75.0, 16.0))  # type: ignore[method-assign]
        status_snr = Status()
        await mm.enrich_status(status_snr)
        self.assertEqual(status_snr.mini_call_home.network_type, CellNetworkType.Nr5g)
        self.assertEqual(status_snr.mini_call_home.rsrp_dbm, -75)
        self.assertEqual(status_snr.mini_call_home.signal_snr_cb, 160)

        # Missing SNR defaults to 0 (0.0 dB) in proto3
        mm.get_signal = AsyncMock(return_value=SignalInfo(NetworkType.Nr5g, -75.0, None))  # type: ignore[method-assign]
        status_none = Status()
        await mm.enrich_status(status_none)
        self.assertEqual(status_none.mini_call_home.network_type, CellNetworkType.Nr5g)
        self.assertEqual(status_none.mini_call_home.rsrp_dbm, -75)
        self.assertEqual(status_none.mini_call_home.signal_snr_cb, 0)


class TestRocClientNr5g(unittest.IsolatedAsyncioTestCase):
    async def test_send_status_nr5g_network_type(self):
        client = RocClient()
        mock_http = MagicMock()
        mock_http.get = AsyncMock()
        client.client = mock_http

        status = Status()
        status.mini_call_home.network_type = CellNetworkType.Nr5g  # type: ignore
        status.mini_call_home.rsrp_dbm = -75
        status.mini_call_home.local_ip = 0x7F000001
        await client.send_status(status, "1234567890ab")

        mock_http.get.assert_awaited_once()
        params = mock_http.get.call_args.kwargs["params"]
        self.assertEqual(params["networktype"], "101")
