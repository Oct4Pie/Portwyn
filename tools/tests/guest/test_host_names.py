"""Boot gives localhost and portwyn an address without touching the player's entries."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
import subprocess
import tempfile
import unittest

INIT = Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-runtime-init'
LOCALHOST = '127.0.0.1 localhost\n::1 localhost\n'
OWN = '127.0.1.1 portwyn\n'


class HostNames(unittest.TestCase):
    def setUp(self):
        source = INIT.read_text()
        self.call = source.split('hostname portwyn\n', 1)[1].split('not-written\n', 1)[0] + 'not-written\n'
        self.function = 'name_this_machine() {' + source.split(
            'name_this_machine() {', 1)[1].split('\n}\n', 1)[0] + '\n}\n'
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.hosts = self.root / 'hosts'

    def boot(self, before=''):
        result = subprocess.run(
            ['sh'], input='set -eu\n' + before + self.function
            + self.call.replace('/etc/hosts', str(self.hosts)) + 'echo BOOTED\n',
            text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('BOOTED', result.stdout)
        return result.stdout

    def test_only_missing_names_are_added_and_never_twice(self):
        cases = [
            (None, LOCALHOST + OWN),
            ('', LOCALHOST + OWN),
            ('# 127.0.0.1 localhost portwyn\n', '# 127.0.0.1 localhost portwyn\n' + LOCALHOST + OWN),
            ('0.0.0.0 ads.example # localhost', '0.0.0.0 ads.example # localhost\n' + LOCALHOST + OWN),
            ('127.0.0.1\tLocalHost pc\n', '127.0.0.1\tLocalHost pc\n' + OWN),
            ('192.168.1.5 portwyn\n', '192.168.1.5 portwyn\n' + LOCALHOST),
            ('10.0.0.1 localhost.example my-portwyn\n',
             '10.0.0.1 localhost.example my-portwyn\n' + LOCALHOST + OWN),
        ]
        for before, after in cases:
            with self.subTest(hosts=before):
                self.hosts.unlink(missing_ok=True)
                if before is not None:
                    self.hosts.write_text(before)
                for _ in range(3):
                    self.assertNotIn('WARNING', self.boot())
                    self.assertEqual(self.hosts.read_text(), after)
                self.assertEqual(self.hosts.stat().st_mode & 0o777, 0o644)
                self.assertEqual(os.listdir(self.root), ['hosts'])

    def test_a_complete_file_is_left_alone(self):
        self.hosts.write_text('127.0.0.1 localhost portwyn')
        before = self.hosts.stat()
        self.boot()
        after = self.hosts.stat()
        self.assertEqual((before.st_ino, before.st_mtime_ns), (after.st_ino, after.st_mtime_ns))

    def test_a_failed_write_keeps_the_file_and_the_boot(self):
        self.hosts.write_text('0.0.0.0 ads.example\n')
        for broken in ('awk() { case "$1" in 1) echo partial; return 1 ;; *) command awk "$@" ;; esac; }\n',
                       'mv() { return 1; }\n', 'chmod() { return 1; }\n'):
            with self.subTest(broken=broken):
                self.assertIn('hosts-file-not-written', self.boot(broken))
                self.assertEqual(self.hosts.read_text(), '0.0.0.0 ads.example\n')
                self.assertEqual(os.listdir(self.root), ['hosts'])


if __name__ == '__main__':
    unittest.main()
