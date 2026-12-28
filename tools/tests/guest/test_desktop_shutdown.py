"""Execute the actual failed-desktop branches with mount/process stubs."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

from pathlib import Path
import subprocess
import tempfile
import unittest

INIT = (Path(__file__).resolve().parents[3] / "guest/runtime/portwyn-runtime-init").read_text()
SESSION = Path(__file__).resolve().parents[3] / "guest/runtime/portwyn-desktop-session"
STUBS = """
stop_desktop_account() { echo stopped-whole-account; }
kill() { :; }
wait() { :; }
sync() { echo synced; }
sleep() { :; }
ps() { :; }
busybox() { echo powered-off; exit 0; }
desktop_session_pid=123
display_pid=
seatd_pid=
desktop_ready=0
controlled_shutdown=0
"""
STUBS += "runtime_poweroff() {" + INIT.split(
    "runtime_poweroff() {", 1)[1].split("\n}\n", 1)[0].replace(
        "/bin/busybox poweroff -f", "busybox poweroff -f") + "\n}\n"
STUBS += "remount_runtime_readonly() {" + INIT.split(
    "remount_runtime_readonly() {", 1)[1].split("\n}\n", 1)[0] + "\n}\n"


class WindowManagerRestartTests(unittest.TestCase):
    def test_panel_reload_waits_for_its_window_not_just_a_live_pid(self):
        source = SESSION.read_text().split("\nready=0\n", 1)[1].split("\nxdpyinfo", 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stubs = f'''
ready=0
attempt=0
openbox_pid=1
tint2_pid=2
desktop_pid=3
plank_pid=4
display_follow_pid=5
panel_pidfile="{root / 'panel.pid'}"
xprop() {{ echo 'window id = 0x1'; }}
wmctrl() {{ test "$attempt" -ge 2 && echo '0x2 0 tint2.tint2 host tint2'; }}
sleep() {{ attempt=$((attempt + 1)); }}
kill() {{
    if test "$1" = -USR1; then
        test "$attempt" -ge 2 || exit 99
        echo panel-reload
    fi
}}
'''
            result = subprocess.run(["/bin/sh", "-eu"], input=stubs + source,
                                    text=True, capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), "panel-reload")
            self.assertEqual((root / "panel.pid").read_text().strip(), "2")

    def run_supervisor(self, shutdown_requested=False):
        source = SESSION.read_text().split("wm_restart_window=$(date +%s)", 1)[1]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            marker = root / "shutdown"
            if shutdown_requested:
                marker.touch()
            # Run the production loop, replacing processes and time rather
            # than opening a display or waiting through real restart delays.
            source = source.replace("/run/portwyn/control.shutdown", str(root / "control"))
            stubs = f'''
shutdown_request="{marker}"
log_dir="{root}"
openbox_pid=123
wm_restart_window=100
date() {{ echo 100; }}
sleep() {{ :; }}
wait() {{ return 7; }}
openbox() {{ :; }}
log_session_event() {{ printf '%s\\n' "$1"; }}
'''
            return subprocess.run(
                ["/bin/sh", "-c", stubs + source],
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )

    def test_unexpected_wm_exit_restarts_three_times_then_fails(self):
        result = self.run_supervisor()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(result.stdout.count("PORTWYN_DESKTOP_WM_RESTART:"), 3)
        self.assertIn("window-manager-restart-limit:status=7", result.stdout)
        self.assertNotIn("PORTWYN_DESKTOP_SHUTDOWN_REQUESTED", result.stdout)

    def test_explicit_shutdown_does_not_restart_the_window_manager(self):
        result = self.run_supervisor(shutdown_requested=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("PORTWYN_DESKTOP_SHUTDOWN_REQUESTED", result.stdout)
        self.assertNotIn("PORTWYN_DESKTOP_WM_RESTART:", result.stdout)


class FailedDesktopShutdownTests(unittest.TestCase):
    def run_branch(self, source, mount_ok):
        return subprocess.run(["sh", "-eu"], input=STUBS +
                              ("mount() { return 0; }\n" if mount_ok else "mount() { return 1; }\n") +
                              'case "$(type mount)" in *function*) ;; *) exit 98 ;; esac\n' +
                              source.replace("/bin/busybox", "busybox"),
                              text=True, capture_output=True)

    def test_startup_failure_stops_all_clients_and_attempts_remount(self):
        source = INIT.split('    if test "$desktop_ready" != 1; then', 1)[1].split(
            "    echo PORTWYN_LINUX_SHELL_READY", 1)[0]
        source = 'if test "$desktop_ready" != 1; then' + source
        for ok in [True, False]:
            result = self.run_branch(source, ok)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("stopped-whole-account", result.stdout)
            self.assertIn("powered-off", result.stdout)
            self.assertIn("PORTWYN_RUNTIME_ROOT_READONLY" if ok else "root-remount-failed", result.stdout)
            self.assertNotIn("PORTWYN_RUNTIME_COMPLETE", result.stdout)

    def test_failed_workload_still_remounts_without_claiming_success(self):
        source = INIT.split('    wait "$desktop_session_pid" 2>/dev/null || true\n    test -z "$display_pid"', 1)[1].split(
            "\nfi\n\nif grep -qw portwyn.vulkan_window", 1)[0]
        source = 'status=7\n test -z "$display_pid"' + source
        for ok in [True, False]:
            result = self.run_branch(source, ok)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("powered-off", result.stdout)
            self.assertIn("PORTWYN_RUNTIME_ROOT_READONLY" if ok else "root-remount-failed", result.stdout)
            self.assertNotIn("PORTWYN_RUNTIME_COMPLETE", result.stdout)

    def test_menu_shutdown_stops_clients_before_waiting_for_wrappers(self):
        source = INIT.split('    # Stop the desktop account before waiting', 1)[1]
        source = source.split('    wait "$desktop_session_pid" 2>/dev/null || true', 1)[0]
        source = '    # Stop the desktop account before waiting' + source
        stubs = '''
stopped=0
stop_desktop_account() { stopped=1; }
kill() { :; }
wait() { test "$stopped" = 1 || exit 99; }
browser_pid=123
steam_pid=456
'''
        result = subprocess.run(
            ["/bin/sh", "-eu"], input=stubs + source,
            text=True, capture_output=True, timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_shutdown_during_startup_stops_clients_and_powers_off_cleanly(self):
        branch = INIT.split('    if test "$desktop_ready" != 1; then', 1)[1].split(
            '    echo PORTWYN_LINUX_SHELL_READY', 1)[0]
        source = 'controlled_shutdown=1\nif test "$desktop_ready" != 1; then' + branch

        result = self.run_branch(source, mount_ok=True)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('PORTWYN_CONTROL_SHUTDOWN_REQUESTED', result.stdout)
        self.assertIn('stopped-whole-account', result.stdout)
        self.assertIn('PORTWYN_RUNTIME_ROOT_READONLY', result.stdout)
        self.assertIn('PORTWYN_RUNTIME_COMPLETE', result.stdout)
        self.assertIn('powered-off', result.stdout)
        self.assertNotIn('desktop-startup', result.stdout)

    def test_startup_shutdown_does_not_hide_a_failed_remount(self):
        branch = INIT.split('    if test "$desktop_ready" != 1; then', 1)[1].split(
            '    echo PORTWYN_LINUX_SHELL_READY', 1)[0]
        source = 'controlled_shutdown=1\nif test "$desktop_ready" != 1; then' + branch

        result = self.run_branch(source, mount_ok=False)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('PORTWYN_RUNTIME_SHUTDOWN_FAILED:root-remount-failed\n'
                      'PORTWYN_RUNTIME_POWEROFF_REQUESTED\npowered-off', result.stdout)
        self.assertNotIn('PORTWYN_RUNTIME_ROOT_READONLY', result.stdout)
        self.assertNotIn('PORTWYN_RUNTIME_COMPLETE', result.stdout)
