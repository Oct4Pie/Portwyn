"""Flood the real launch collector; preserve status, late errors and game writes."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time
import unittest

D = runpy.run_path(str(Path(__file__).resolve().parents[3] / 'guest/runtime/portwyn-run-logged'))


class RunLogged(unittest.TestCase):
    def test_setup_notice_is_detached_and_keeps_the_original_open_error(self):
        from unittest import mock
        for failure in (None, FileNotFoundError('missing notice helper')):
            with self.subTest(callback_failure=bool(failure)), tempfile.TemporaryDirectory() as directory:
                log = Path(directory) / 'log-is-a-directory'
                log.mkdir()
                with mock.patch('subprocess.Popen', side_effect=failure) as spawn:
                    with self.assertRaises(IsADirectoryError):
                        D['run'](log, ['must-not-start'], startup_error_argv=['notice', '--error', 'Steam could not start'])
                spawn.assert_called_once()
                self.assertEqual(spawn.call_args.args[0][:3], ['notice', '--error', 'Steam could not start'])
                self.assertNotIn(str(log), spawn.call_args.args[0][3])
                self.assertIn('choose Help → Report a Problem… in Portwyn', spawn.call_args.args[0][3])
                self.assertEqual(spawn.call_args.kwargs, dict(stdin=subprocess.DEVNULL,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                 start_new_session=True))
                spawn.return_value.wait.assert_not_called()

    def test_failed_child_exec_notice_does_not_replace_the_exec_error(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as directory:
            original_error = FileNotFoundError('original client exec failure')
            with mock.patch('subprocess.Popen', side_effect=[original_error, mock.Mock()]) as spawn:
                with self.assertRaises(FileNotFoundError) as caught:
                    D['run'](Path(directory) / 'log', ['missing-client'],
                             startup_error_argv=['notice', '--error', 'Steam could not start'])
            self.assertIs(caught.exception, original_error)
            self.assertEqual(spawn.call_count, 2)
            self.assertEqual(spawn.call_args_list[0].args[0], ['missing-client'])
            self.assertEqual(spawn.call_args_list[1].args[0][:3],
                             ['notice', '--error', 'Steam could not start'])

    def test_child_exit_and_signal_status_do_not_invoke_setup_notice(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as directory:
            for status in (0, 17, 42, 143):
                with self.subTest(status=status):
                    code = ('import os,signal; os.kill(os.getpid(), signal.SIGTERM)'
                            if status == 143 else 'raise SystemExit(' + str(status) + ')')
                    with mock.patch('subprocess.Popen', wraps=subprocess.Popen) as spawn:
                        self.assertEqual(D['run'](Path(directory) / 'log',
                            [sys.executable, '-c', code], startup_error_argv=['forbidden-notice']), status)
                    self.assertEqual(spawn.call_count, 1)
                    self.assertEqual(spawn.call_args.args[0], [sys.executable, '-c', code])

    def test_flood_keeps_header_tail_exit_and_unlimited_game_file(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / 'launch.log'
            log.write_bytes(b'original launch header\n')
            game = root / 'save'
            code = ('import os, pathlib, sys\n'
                    'pathlib.Path(sys.argv[1]).write_bytes(b"s" * 1000000)\n'
                    'os.write(1, b"verbose" * 200000)\n'
                    'os.write(2, b"\\nPORTWYN_GAME_RECOVERY:late failure\\n")\n'
                    'raise SystemExit(37)\n')
            self.assertEqual(D['run'](log, [sys.executable, '-c', code, str(game)], limit=4096), 37)
            self.assertLessEqual(log.stat().st_size, 4096)
            self.assertTrue(log.read_bytes().startswith(b'original launch header\n'))
            self.assertIn(b'PORTWYN_LAUNCHER_LOG_CAPPED', log.read_bytes())
            self.assertTrue(log.read_bytes().endswith(b'PORTWYN_GAME_RECOVERY:late failure\n'))
            self.assertEqual(game.stat().st_size, 1000000)
            self.assertEqual(D['run'](log, [sys.executable, '-c', 'print("second run")'], limit=4096), 0)
            self.assertLessEqual(log.stat().st_size, 4096)
            self.assertTrue(log.read_bytes().endswith(b'second run\n'))

    def test_old_oversize_file_is_compacted_and_symlink_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / 'launch.log'
            log.write_bytes(b'h' * 1000000 + b'previous ending\n')
            self.assertEqual(D['run'](log, [sys.executable, '-c', 'print("done")'], limit=4096), 0)
            self.assertLessEqual(log.stat().st_size, 4096)
            self.assertIn(b'previous ending\n', log.read_bytes())
            alias = log.with_name('alias')
            alias.symlink_to(log)
            with self.assertRaises(OSError):
                D['run'](alias, [sys.executable, '-c', 'raise SystemExit(99)'], limit=4096)

    def test_a_new_launch_has_room_after_a_full_log(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / 'launch.log'
            code = 'import os; os.write(1, b"x" * 9000 + b"\\nold ending\\n")'
            D['run'](log, [sys.executable, '-c', code], limit=4096)
            code = 'import os; os.write(1, b"new beginning\\n" + b"y" * 1500)'
            D['run'](log, [sys.executable, '-c', code], limit=4096)
            text = log.read_bytes()
            self.assertIn(b'old ending\nnew beginning\n', text)
            self.assertNotIn(b'PORTWYN_LAUNCHER_LOG_CAPPED', text)

    @unittest.skipUnless(hasattr(os, 'pidfd_open'), 'needs Linux')
    def test_a_quiet_child_wakes_the_logger_once_a_second(self):
        import resource
        with tempfile.TemporaryDirectory() as directory:
            before = resource.getrusage(resource.RUSAGE_SELF).ru_nvcsw
            started = time.monotonic()
            D['run'](Path(directory) / 'log', ['sleep', '2.5'])
            self.assertLess(time.monotonic() - started, 3.4)
            self.assertLess(resource.getrusage(resource.RUSAGE_SELF).ru_nvcsw - before, 15)

    def test_completed_parent_does_not_wait_for_inherited_pipe(self):
        with tempfile.TemporaryDirectory() as directory:
            # A real inherited stdout, released by a private readiness pipe;
            # no orphan processes or timing baseline is left by this test.
            read_fd, write_fd = os.pipe()
            code = ('import os, sys\n'
                    'if os.fork() == 0:\n'
                    ' os.read(int(sys.argv[1]), 1); os._exit(0)\n'
                    'raise SystemExit(17)\n')
            original = D['run'].__globals__['subprocess'].Popen
            def spawn(*args, **kwargs):
                return original(*args, **kwargs, pass_fds=(read_fd,))
            from unittest.mock import patch
            try:
                started = time.monotonic()
                with patch('subprocess.Popen', side_effect=spawn):
                    self.assertEqual(D['run'](Path(directory) / 'log',
                        [sys.executable, '-c', code, str(read_fd)], limit=4096), 17)
                self.assertLess(time.monotonic() - started, 30)
            finally:
                os.write(write_fd, b'x')
                os.close(write_fd)
                os.close(read_fd)


if __name__ == '__main__':
    unittest.main()
