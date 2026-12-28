"""The guest's internet status: NetworkManager start and the shared reader."""

import importlib.util
from pathlib import Path
import re
import tempfile
import unittest
from unittest import mock

RUNTIME = Path(__file__).resolve().parents[3] / 'guest/runtime'


def load_network():
    spec = importlib.util.spec_from_file_location('portwyn_network', RUNTIME / 'portwyn_network.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class NetworkStatusTests(unittest.TestCase):
    def test_networkmanager_starts_after_udev_has_seen_the_link(self):
        init = (RUNTIME / 'portwyn-runtime-init').read_text()
        body = re.search(r'start_network_status\(\) \{\n(.*?)\n\}', init, re.S)[1]
        trigger = body.index('udevadm trigger --subsystem-match=net --action=add')
        self.assertLess(trigger, body.index('udevadm settle'))
        self.assertLess(body.index('udevadm settle'), body.index('NetworkManager >/var/log'))

    def test_connectivity_check_decides_once_the_link_is_up(self):
        network = load_network()
        with tempfile.TemporaryDirectory() as folder:
            network.CONNECTIVITY = Path(folder) / 'connectivity'
            with mock.patch.object(network, 'link_up', return_value=True):
                self.assertTrue(network.internet_connected())  # no result yet
                for state, online in (('FULL', True), ('UNKNOWN', True), ('NONE', False),
                                      ('LIMITED', False), ('PORTAL', False)):
                    network.CONNECTIVITY.write_text(state + '\n')
                    self.assertEqual(network.internet_connected(), online, state)
            with mock.patch.object(network, 'link_up', return_value=False):
                network.CONNECTIVITY.write_text('FULL\n')
                self.assertFalse(network.internet_connected())

    def test_dispatcher_hook_writes_only_on_connectivity_change(self):
        hook = (RUNTIME / 'portwyn-nm-connectivity').read_text()
        self.assertIn('test "$2" = connectivity-change || exit 0', hook)
        self.assertIn('mv /run/portwyn-connectivity.tmp /run/portwyn-connectivity', hook)


if __name__ == '__main__':
    unittest.main()
