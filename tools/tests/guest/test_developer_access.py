"""The developer SSH service takes one plain key and refuses folders others can write."""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import runpy
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

SOURCE = Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-developer-access'
KEY = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample'


class DeveloperKey(unittest.TestCase):
    def start(self, public, loosen=None):
        """Run start_ssh in a made-up guest; return its commands and the accepted keys."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name).resolve()

        class GuestPath(type(root)):
            def stat(self, **options):
                # Root owns the guest; the Mac's folders above it don't count.
                inside = self.is_relative_to(root)
                return SimpleNamespace(st_uid=0, st_mode=super().stat(**options).st_mode if inside else 0o755)

        shared = root / 'mnt/mac/Shared/PortwynSettings'
        for folder in (root / 'run/portwyn/ssh', root / 'var/lib/portwyn', shared):
            folder.mkdir(parents=True)
        for folder in (root / 'run/portwyn/ssh', root / 'run/portwyn', root / 'run', root):
            folder.chmod(0o755)
        if loosen:
            (root / loosen).chmod(0o777)
        (shared / 'developer-ssh.pub').write_text(public)
        commands = []

        def run(*args):
            commands.append(Path(args[0]).name)
            if '-q' in args:
                Path(args[args.index('-f') + 1]).touch()
        service = runpy.run_path(str(SOURCE))
        connection = mock.MagicMock()
        connection.__enter__.return_value.recv.return_value = b'SSH-2.0-OpenSSH'
        with mock.patch.dict(service['start_ssh'].__globals__, dict(
                Path=lambda path: GuestPath(root / str(path).lstrip('/')), run=run, event=mock.Mock(),
                pwd=mock.Mock(), socket=mock.Mock(create_connection=mock.Mock(return_value=connection)),
                subprocess=mock.Mock(Popen=mock.Mock(side_effect=lambda command: commands.append('started') or mock.Mock(
                    poll=mock.Mock(return_value=None)))))), mock.patch('os.chown'):
            service['start_ssh'](2222)
        return commands, (root / 'run/portwyn/ssh/authorized_keys')

    def test_only_the_key_itself_is_accepted(self):
        commands, accepted = self.start(KEY + ' someone@example\n')
        self.assertEqual(accepted.read_text(), KEY + '\n')
        self.assertEqual(accepted.stat().st_mode & 0o777, 0o644)
        self.assertEqual(commands[-1], 'started')

    def test_other_keys_options_and_extra_lines_are_refused(self):
        for public in ('', 'ssh-ed25519', KEY.replace('ed25519', 'rsa'), 'command="sh" ' + KEY,
                       KEY + '\n' + KEY, KEY + ' ' + 'x' * 1024):
            with self.subTest(public=public[:40]), self.assertRaisesRegex(ValueError, 'invalid developer public key'):
                self.start(public)

    def test_a_folder_others_can_write_stops_the_service(self):
        for folder in ('run/portwyn', 'run'):
            with self.subTest(folder=folder), self.assertRaisesRegex(ValueError, 'unsafe owner or mode'):
                self.start(KEY, loosen=folder)


if __name__ == '__main__':
    unittest.main()
