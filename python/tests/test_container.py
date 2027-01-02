import unittest
from datetime import timedelta
from unittest.mock import patch

from yaroc.utils.container import create_clients, create_message_handler, validate_config


class TestContainer(unittest.IsolatedAsyncioTestCase):
    @patch("yaroc.utils.container.MessageHandlerBuilder")
    def test_container_meshtastic_disabled(self, mock_builder_cls):
        mock_builder = mock_builder_cls.return_value
        mock_builder.with_dns.return_value = mock_builder
        mock_builder.with_meshtastic.return_value = mock_builder
        mock_builder.with_sportident.return_value = mock_builder

        config = {
            "punch_source": {
                "usb": {"enable": True},
            },
        }
        handler = create_message_handler(
            config.get("punch_source"),
            config.get("meshtastic"),
        )
        self.assertEqual(handler, mock_builder.build.return_value)
        mock_builder.with_meshtastic.assert_called_with(False)
        mock_builder.with_sportident.assert_called_with(True)

    @patch("yaroc.utils.container.MessageHandlerBuilder")
    def test_container_meshtastic_enabled(self, mock_builder_cls):
        mock_builder = mock_builder_cls.return_value
        mock_builder.with_dns.return_value = mock_builder
        mock_builder.with_meshtastic.return_value = mock_builder
        mock_builder.with_sportident.return_value = mock_builder

        config = {
            "punch_source": {
                "usb": {"enable": True},
            },
            "meshtastic": {
                "watch_usb": True,
            },
        }
        handler = create_message_handler(
            config.get("punch_source"),
            config.get("meshtastic"),
        )
        self.assertEqual(handler, mock_builder.build.return_value)
        mock_builder.with_meshtastic.assert_called_with(True)
        mock_builder.with_sportident.assert_called_with(True)

    @patch("yaroc.utils.container.MessageHandlerBuilder")
    def test_container_meshtastic_dns(self, mock_builder_cls):
        mock_builder = mock_builder_cls.return_value
        mock_builder.with_dns.return_value = mock_builder
        mock_builder.with_meshtastic.return_value = mock_builder
        mock_builder.with_sportident.return_value = mock_builder

        config = {
            "punch_source": {
                "usb": {"enable": True},
            },
            "meshtastic": {
                "watch_usb": True,
                "mac-addresses": {
                    "node1": "001122334455",
                },
            },
        }
        handler = create_message_handler(
            config.get("punch_source"),
            config.get("meshtastic"),
        )
        self.assertEqual(handler, mock_builder.build.return_value)
        mock_builder.with_dns.assert_called_with([("001122334455", "node1")])
        mock_builder.with_meshtastic.assert_called_with(True)
        mock_builder.with_sportident.assert_called_with(True)

    @patch("yaroc.utils.container.MessageHandlerBuilder")
    def test_container_fake_punch(self, mock_builder_cls):
        mock_builder = mock_builder_cls.return_value
        mock_builder.with_dns.return_value = mock_builder
        mock_builder.with_meshtastic.return_value = mock_builder
        mock_builder.with_sportident.return_value = mock_builder
        mock_builder.with_fake_punch.return_value = mock_builder

        config = {
            "punch_source": {
                "fake": {
                    "enable": True,
                    "interval": 10,
                    "card": 12345,
                    "code": 99,
                },
            },
        }
        handler = create_message_handler(
            config.get("punch_source"),
            config.get("meshtastic"),
        )
        self.assertEqual(handler, mock_builder.build.return_value)
        mock_builder.with_fake_punch.assert_called_with(timedelta(seconds=10), 12345, 99)

    @patch("yaroc.utils.container.MessageHandlerBuilder")
    def test_container_fake_punch_default(self, mock_builder_cls):
        mock_builder = mock_builder_cls.return_value
        mock_builder.with_dns.return_value = mock_builder
        mock_builder.with_meshtastic.return_value = mock_builder
        mock_builder.with_sportident.return_value = mock_builder
        mock_builder.with_fake_punch.return_value = mock_builder

        config = {
            "punch_source": {
                "fake": {
                    "enable": True,
                },
            },
        }
        handler = create_message_handler(
            config.get("punch_source"),
            config.get("meshtastic"),
        )
        self.assertEqual(handler, mock_builder.build.return_value)
        mock_builder.with_fake_punch.assert_called_with(timedelta(seconds=10), 46283, 47)

    @patch("yaroc.utils.container.logging.error")
    async def test_create_clients_roc_unknown_device(self, mock_logging_error):
        config = {
            "client": {
                "roc": {
                    "enable": True,
                    "override": {
                        "spr01": "b827eba22867",
                        "spr05": "b827eba22868",
                    },
                },
            },
        }
        mac_addresses = {
            "spr01": "112233445566",
        }
        client_group = await create_clients(config, mac_addresses)
        self.assertEqual(client_group.len(), 1)
        roc_client = client_group.clients[0]
        self.assertEqual(roc_client.mac_override_map, {"112233445566": "b827eba22867"})
        mock_logging_error.assert_called_once_with(
            "Cannot override MAC for spr05: device not found in mac-addresses"
        )

    def test_validate_config_valid(self):
        validate_config({"client": {"sim7020": {"enable": False}, "mqtt": {"enable": True}}})
        validate_config({"client": {"serial": {"enable": True, "port": "/dev/ttyUSB0"}}})

    @patch("yaroc.utils.container.logging.error")
    def test_validate_config_missing_required(self, mock_logging_error):
        with self.assertRaises(SystemExit) as cm:
            validate_config({"client": {"serial": {"enable": True}, "sirap": {"enable": True}}})
        self.assertEqual(cm.exception.code, 1)
        self.assertEqual(mock_logging_error.call_count, 3)

    @patch("yaroc.utils.container.logging.error")
    def test_validate_config_mqtt_incomplete_credentials(self, mock_logging_error):
        with self.assertRaises(SystemExit) as cm:
            validate_config({"client": {"mqtt": {"enable": True, "username": "alice"}}})
        self.assertEqual(cm.exception.code, 1)
        mock_logging_error.assert_called_once_with(
            "Missing required field 'client.mqtt.password' "
            "(required when client.mqtt.username is set)"
        )
        mock_logging_error.reset_mock()
        with self.assertRaises(SystemExit) as cm:
            validate_config({"client": {"mqtt": {"enable": True, "password": "secret"}}})
        self.assertEqual(cm.exception.code, 1)
        mock_logging_error.assert_called_once_with(
            "Missing required field 'client.mqtt.username' "
            "(required when client.mqtt.password is set)"
        )

    @patch("yaroc.utils.container.logging.warning")
    def test_validate_config_warns_on_unknown_keys(self, mock_logging_warning):
        config = {
            "log_level": "info",
            "mqtt": {"broker": "broker.emqx.io"},
            "client": {
                "serial": {"enable": True, "port": "/dev/serial0", "baud": 38400},
            },
            "typo_section": {},
        }
        validate_config(config, mode="yarocd")
        warned = [call.args[0] for call in mock_logging_warning.call_args_list]
        self.assertTrue(any("typo_section" in msg for msg in warned))
        self.assertTrue(any("mqtt.broker" in msg for msg in warned))
        self.assertTrue(any("client.serial.baud" in msg for msg in warned))
        self.assertEqual(len(warned), 3)

    @patch("yaroc.utils.container.logging.warning")
    def test_validate_config_allows_freeform_maps_and_runtime_keys(self, mock_logging_warning):
        yarocd_config = {
            "log_level": "info",
            "display": {"model": "epd2in66", "busy_pin": 23, "ignore": ["radio1"]},
            "mqtt": [
                {
                    "broker_url": "broker.emqx.io",
                    "broker_port": 1883,
                    "username": "u",
                    "password": "p",
                }
            ],
            "mac-addresses": {"sim01": "aabbccddeeff", "radio1": "12345678"},
            "meshtastic": {
                "watch_usb": True,
                "tcp": "127.0.0.1:4403",
                "timeout": 600,
                "main_channel": "spe",
            },
            "client": {
                "serial": {
                    "enable": True,
                    "port": "/dev/serial0",
                    "retry": True,
                    "watch_si_usb": False,
                },
                "roc": {"enable": True, "override": {"radio1": "b827eba22867"}},
                "sirap": {"enable": False, "ip": "192.168.1.10", "port": 10000},
                "mop": {"enable": False, "api_key": "key", "mop_xml": "/tmp/event.xml"},
            },
        }
        validate_config(yarocd_config, mode="yarocd")

        send_punch_config = {
            "log_level": "info",
            "hostname": "rpi-ctrl-1",
            "mac_address": "aabbccddeeff",
            "call_home_interval": 30,
            "punch_source": {
                "usb": {"enable": True},
                "fake": {"enable": True, "interval": 10, "card": 46283, "code": 47},
            },
            "meshtastic": {
                "watch_usb": True,
                "tcp": "127.0.0.1:4403",
                "mac-addresses": {"radio01": "9e12f8a5"},
            },
            "client": {
                "mqtt": {
                    "enable": True,
                    "broker_url": "broker.emqx.io",
                    "broker_port": 1883,
                    "username": "u",
                    "password": "p",
                },
                "sim7020": {
                    "enable": False,
                    "port": "/dev/serial0",
                    "apn": "internet.iot",
                    "bands": [3, 8, 20],
                    "broker_url": "broker.emqx.io",
                    "broker_port": 1883,
                },
                "roc": {"enable": False, "override": {"radio01": "b827eba22867"}},
            },
        }
        validate_config(send_punch_config, mode="send-punch")
        mock_logging_warning.assert_not_called()

    @patch("yaroc.utils.container.logging.warning")
    def test_validate_config_warns_on_unknown_client_name(self, mock_logging_warning):
        validate_config({"client": {"rocc": {"enable": True}}}, mode="yarocd")
        mock_logging_warning.assert_called_once()
        self.assertIn("client.rocc", mock_logging_warning.call_args.args[0])
