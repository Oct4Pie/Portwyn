"""Memory controls: reject a swapless kernel and preserve the desktop under OOM."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import os
import contextlib
import io
import json
from pathlib import Path
import re
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[3]
GUARD = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-memory-guard'))

# (comm, MiB in use) of what runs beside a game, from process tables recorded
# on Macs; the small sizes are typical ones.
DESKTOP = [('steam', 390), ('steamwebhelper', 456), ('steamwebhelper', 279), ('labwc', 87),
           ('Xwayland', 68), ('dbus-daemon', 5), ('pipewire', 11), ('pipewire-pulse', 19),
           ('wireplumber', 15), ('waybar', 40), ('portwyn-agent', 8), ('portwyn-window-', 45),
           ('portwyn-dock', 45), ('portwyn-tray', 30), ('portwyn-game-di', 25)]
WINE = [('wineserver', 20), ('services.exe', 12), ('winedevice.exe', 18), ('winedevice.exe', 15),
        ('explorer.exe', 25), ('svchost.exe', 12), ('plugplay.exe', 11), ('rpcss.exe', 11),
        ('tabtip.exe', 10), ('steam.exe', 14)]
CONTAINER = [('reaper', 1), ('srt-bwrap', 1), ('pv-adverb', 2), ('sh', 1), ('launcher-proces', 1)]
# What runs, and what has to end first, second and so on.
KILL_ORDER = [
    ('Unreal renames its main thread', WINE + CONTAINER + [('GameThread', 2200)], ['GameThread']),
    ('cut name', WINE + CONTAINER + [('Warframe.x64.ex', 2500)], ['Warframe.x64.ex']),
    ('name without .exe left', WINE + CONTAINER + [('DetroitBecomeHu', 2600)], ['DetroitBecomeHu']),
    ('short name', WINE + CONTAINER + [('SOTTR.exe', 2400)], ['SOTTR.exe']),
    ('small 32-bit game', WINE + CONTAINER + [('teeworlds.exe', 120)], ['teeworlds.exe']),
    ('.NET game', WINE + CONTAINER + [('Stardew Valley.', 600)], ['Stardew Valley.']),
    ('Unity game', WINE + CONTAINER + [('Hollow Knight.e', 900), ('UnityCrashHandl', 6)],
     ['Hollow Knight.e']),
    ('Linux game', CONTAINER + [('FEXServer', 30), ('hollow_knight.x', 900)], ['hollow_knight.x']),
    ('Linux game started through FEX', CONTAINER + [('FEXServer', 30), ('FEXInterpreter', 900)],
     ['FEXInterpreter']),
    ('launcher pages', WINE + CONTAINER + [('Launcher.exe', 150), ('PlayGTAIV.exe', 20),
     ('CrBrowserMain', 120), ('CrGpuMain', 90), ('network.CrUtili', 40), ('CrRendererMain', 930),
     ('CrRendererMain', 60), ('GTAIV.exe', 891)], ['CrRendererMain', 'CrRendererMain', 'GTAIV.exe']),
    ('browser beside a game over 3 GiB', WINE + CONTAINER + [('chromium', 280), ('chromium', 190),
     ('Warframe.x64.ex', 13700)], ['chromium', 'chromium', 'Warframe.x64.ex']),
    ('game made of web pages', WINE + CONTAINER + [('CrBrowserMain', 130), ('CrRendererMain', 700)],
     ['CrRendererMain']),
    ('nothing but the desktop', [], [None]),
]


def prefer_kib():
    """What the shipped earlyoom adds to a preferred process."""
    text = (ROOT / 'tools/desktop/earlyoom/portwyn-pressure.patch').read_text()
    added = [line for line in text.splitlines() if line.startswith('+#define VMRSS_PREFER ')]
    return int(added[0].split()[-1]) if added else 3145728


def earlyoom_arguments():
    child = Mock(returncode=0)
    child.poll.return_value = 0
    with (patch.object(Path, 'write_text'), patch.object(GUARD['os'], 'open', side_effect=OSError),
          patch.dict(GUARD['run_guard'].__globals__, protect_processes=Mock(),
                     CacheTrimmer=Mock(return_value=Mock(start=Mock(return_value=False)))),
          patch.object(GUARD['subprocess'], 'Popen', return_value=child) as popen,
          contextlib.redirect_stdout(io.StringIO()), contextlib.suppress(RuntimeError)):
        GUARD['run_guard']()
    arguments = popen.call_args.args[0]
    assert popen.call_args.kwargs['env']['PORTWYN_EARLYOOM_PSI'] == '1'
    return arguments


def earlyoom_patterns():
    arguments = earlyoom_arguments()
    return arguments[arguments.index('--ignore') + 1], arguments[arguments.index('--prefer') + 1]


class MemoryTests(unittest.TestCase):
    def test_programs_are_only_ended_when_memory_is_nearly_gone(self):
        arguments = earlyoom_arguments()
        # earlyoom -m PERCENT[,KILL_PERCENT]: SIGTERM and SIGKILL below this much available memory.
        # -s 100,100 leaves swap out of it, since zram always has some free.
        self.assertEqual(arguments[arguments.index('-m') + 1], '3,1')
        self.assertEqual(arguments[arguments.index('-s') + 1], '100,100')
        self.assertIn('--ignore-root-user', arguments)

    def test_full_notice_storage_does_not_end_memory_protection(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(io.StringIO()) as output:
            root = Path(directory)
            # Opening a directory as a log fails; putting the queue under a
            # regular file fails independently. Neither may hide the serial notice.
            blocker = root / 'file'
            blocker.touch()
            GUARD['record_notice'](42, 'game.exe', 'stopped', notices=blocker / 'queue', log_path=root)
        self.assertIn('PORTWYN_MEMORY_NOTICE:', output.getvalue())
        self.assertIn('PORTWYN_MEMORY_GUARD_DEGRADED:notice-log:', output.getvalue())
        self.assertIn('PORTWYN_MEMORY_GUARD_DEGRADED:notice-file:', output.getvalue())

    def test_guard_retries_earlyoom_and_caps_backoff(self):
        run = Mock(side_effect=[RuntimeError('earlyoom exited with status -9')] * 8 + [SystemExit(0)])
        with (patch.dict(GUARD['serve'].__globals__, run_guard=run),
              patch.object(GUARD['signal'], 'signal'),
              patch.object(GUARD['time'], 'monotonic', return_value=0),
              patch.object(GUARD['time'], 'sleep') as sleep,
              contextlib.redirect_stdout(io.StringIO()) as output,
              self.assertRaises(SystemExit)):
            GUARD['serve']()
        self.assertEqual(run.call_count, 9)
        self.assertEqual([call.args[0] for call in sleep.call_args_list], [1, 2, 4, 8, 16, 30, 30, 30])
        self.assertEqual(output.getvalue().count('PORTWYN_MEMORY_GUARD_DEGRADED:'), 8)

    def test_earlyoom_exit_reaps_child_before_restart(self):
        child = Mock()
        child.poll.return_value = -9
        child.returncode = -9
        with (patch.object(Path, 'write_text'),
              patch.dict(GUARD['run_guard'].__globals__, protect_processes=Mock(),
                         CacheTrimmer=Mock(return_value=Mock(start=Mock(return_value=False)))),
              patch.object(GUARD['os'], 'open', return_value=42),
              patch.object(GUARD['os'], 'lseek'),
              patch.object(GUARD['os'], 'close') as close,
              patch.object(GUARD['subprocess'], 'Popen', return_value=child),
              contextlib.redirect_stdout(io.StringIO()),
              self.assertRaisesRegex(RuntimeError, 'earlyoom exited with status -9')):
            GUARD['run_guard']()
        close.assert_called_once_with(42)
        child.wait.assert_called_once_with(timeout=2)
        child.terminate.assert_not_called()

    def test_kill_snapshot_keeps_parent_and_pressure_even_with_complex_comm(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            for name, text in {
                '123/stat': '123 (Cr) Renderer Main) R 45 0 0',
                '123/status': 'Name:\tCrRendererMain\nVmRSS:\t123456 kB\n',
                '45/comm': 'Rockstar.exe\n',
                'meminfo': 'MemAvailable: 42000 kB\nSwapTotal: 80000 kB\nSwapFree: 10000 kB\n',
                'pressure/memory': 'full avg10=28.5 avg60=12.1 total=987\n',
            }.items():
                path = proc / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            snapshot = GUARD['memory_snapshot'](123, proc)
            self.assertEqual(snapshot['parent_pid'], 45)
            self.assertEqual(snapshot['parent_program'], 'Rockstar.exe')
            self.assertEqual(snapshot['rss_kib'], 123456)
            self.assertEqual(snapshot['mem_available_kib'], 42000)
            self.assertEqual(snapshot['swap_used_kib'], 70000)
            self.assertIn('avg10=28.5', snapshot['psi'])
            with patch.dict(os.environ, {'EARLYOOM_PID': '123', 'EARLYOOM_NAME': 'CrRendererMain'}), \
                 contextlib.redirect_stdout(io.StringIO()):
                GUARD['notify'](notices=proc / 'notices', log_path=proc / 'memory.log', proc=proc)
            event = json.loads((proc / 'memory.log').read_text().split(':', 1)[1])
            self.assertEqual(event['parent_program'], 'Rockstar.exe')
            self.assertEqual(event['rss_kib'], 123456)
            (proc / '123/stat').unlink()
            self.assertIsNone(GUARD['memory_snapshot'](123, proc)['parent_pid'])
    def test_native_steam_helper_keeps_priority_after_comm_rename(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for pid, exe in [(10, '/home/portwyn/Steam/steamwebhelper'),
                             (20, '/opt/portwyn/proton/files/bin-arm64/wine')]:
                entry = root / str(pid)
                entry.mkdir()
                (entry / 'comm').write_text('CrRendererMain\n')
                (entry / 'oom_score_adj').write_text('-900')
                (entry / 'exe').symlink_to(exe)
            GUARD['protect_processes'](root)
            self.assertEqual((root / '10/oom_score_adj').read_text(), '-900')
            self.assertEqual((root / '20/oom_score_adj').read_text(), '300')

    def test_the_right_program_ends_first(self):
        # A model of earlyoom's --sort-by-rss; check_earlyoom.py runs the real one.
        ignore, prefer = map(re.compile, earlyoom_patterns())
        for title, programs, expected in KILL_ORDER:
            with self.subTest(title):
                left = [(mib * 1024 + (prefer_kib() if prefer.search(name) else 0), name)
                        for name, mib in DESKTOP + programs if not ignore.search(name)]
                order = [name for _, name in sorted(left, reverse=True)] or [None]
                self.assertEqual(order[:len(expected)], expected)

    def test_a_game_does_not_keep_steams_protection(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cases = [('GameThread', -900, 0), ('Warframe.x64.ex', -900, 0), ('wineserver', -900, 0),
                     ('hollow_knight.x', 200, 200), ('CrRendererMain', -900, 300),
                     ('chromium', 300, 300), ('systemd-udevd', -1000, -1000), ('pipewire', 0, -900)]
            for pid, (name, before, _) in enumerate(cases, 10):
                (root / str(pid)).mkdir()
                (root / str(pid) / 'comm').write_text(name + '\n')
                (root / str(pid) / 'oom_score_adj').write_text(str(before))
            GUARD['protect_processes'](root)
            for pid, (name, _, expected) in enumerate(cases, 10):
                with self.subTest(name):
                    self.assertEqual(int((root / str(pid) / 'oom_score_adj').read_text()), expected)

    def test_the_notice_names_the_game_as_the_player_knows_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / '7').mkdir()
            (root / '7/cwd').symlink_to(
                '/home/portwyn/.local/share/Steam/steamapps/common/Black Myth/b1/Binaries/Win64')
            for pid, name, expected in ((7, 'GameThread', 'Black Myth'), (8, 'GameThread', 'A game'),
                                        (8, 'Skyhaven.x64.ex', 'Skyhaven.x64'), (8, 'SOTTR.exe', 'SOTTR'),
                                        (7, 'CrRendererMain', 'A launcher’s web page'),
                                        (8, 'chromium', 'The web browser')):
                with self.subTest(name):
                    self.assertEqual(GUARD['player_name'](pid, name, root), expected)
            with (patch.dict(os.environ, EARLYOOM_PID='7', EARLYOOM_NAME='GameThread'),
                  contextlib.redirect_stdout(io.StringIO()) as output):
                GUARD['notify'](notices=root / 'notices', log_path=root / 'memory.log', proc=root)
            event = json.loads(next((root / 'notices').glob('*.json')).read_text())
            self.assertEqual((event['title'], event['program']), ('Black Myth', 'GameThread'))
            self.assertNotIn('Black Myth', output.getvalue() + (root / 'memory.log').read_text())

    def test_the_dialog_uses_the_title_and_says_it_once(self):
        gtk, dialog = Mock(), Mock()
        repository = Mock(Gtk=gtk)
        gtk.MessageDialog.return_value = dialog
        with patch.dict(sys.modules, {'gi': Mock(), 'gi.repository': repository}):
            notices = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-memory-notices'))
        with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(io.StringIO()):
            root = Path(directory)
            for number, event in enumerate((
                    dict(program='CrRendererMain', title='A launcher’s web page'),
                    dict(program='CrRendererMain', title='A launcher’s web page'),
                    dict(program='GameThread', title='Black Myth'), dict(program='old.exe'))):
                (root / f'{number}.json').write_text(json.dumps(dict(event, pid=1, action='stopped')))
            with patch.dict(notices['poll'].__globals__, notices=root):
                notices['poll']()
        text = gtk.MessageDialog.call_args.kwargs['secondary_text']
        self.assertEqual(text.split('\n\n')[0].splitlines(), [
            'A launcher’s web page was closed to free memory.',
            'Black Myth was closed to free memory.', 'old.exe was closed to free memory.'])

    def test_steam_keeps_its_priority_after_an_update_replaced_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            entry = root / '10'
            entry.mkdir()
            (entry / 'comm').write_text('worker\n')
            (entry / 'oom_score_adj').write_text('0')
            (entry / 'exe').symlink_to('/opt/steam (deleted)')
            GUARD['protect_processes'](root)
            self.assertEqual((entry / 'oom_score_adj').read_text(), '-900')

    def test_known_processes_are_skipped_until_the_next_full_scan(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for pid in (10, 11):
                entry = root / str(pid)
                entry.mkdir()
                (entry / 'comm').write_text('CrRendererMain\n')
                (entry / 'oom_score_adj').write_text('0')
            known = GUARD['protect_processes'](root, known={'10'})
            self.assertEqual(known, {'10', '11'})
            self.assertEqual((root / '10/oom_score_adj').read_text(), '0')
            self.assertEqual((root / '11/oom_score_adj').read_text(), '300')
            GUARD['protect_processes'](root)
            self.assertEqual((root / '10/oom_score_adj').read_text(), '300')

    def test_cache_trim_takes_cold_file_pages_in_small_steps(self):
        trim = GUARD['trim_kib']
        mib = 1024
        meminfo = {'MemTotal': 4096 * mib, 'Active(file)': 600 * mib, 'Inactive(file)': 1100 * mib}
        self.assertEqual(trim(meminfo, 0.0, 0.0, 0.0), 64 * mib)
        # Floor: max(256 MiB, MemTotal/16) of cache stays.
        small = dict(meminfo, **{'Active(file)': 100 * mib, 'Inactive(file)': 200 * mib})
        self.assertEqual(trim(small, 0.0, 0.0, 0.0), 44 * mib)
        self.assertEqual(trim(dict(small, **{'Inactive(file)': 160 * mib}), 0.0, 0.0, 0.0), 0)
        # Busy disk, kernel reclaim, refaulting or unreadable PSI: no trim.
        self.assertEqual(trim(meminfo, 12.0, 0.0, 0.0), 0)
        self.assertEqual(trim(meminfo, 0.0, 1.0, 0.0), 0)
        self.assertEqual(trim(meminfo, 0.0, 0.0, 5 * mib), 0)
        self.assertEqual(trim(meminfo, None, 0.0, 0.0), 0)

    def test_cache_trimmer_writes_file_only_reclaim_and_backs_off_on_refaults(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            proc, mount = root / 'proc', root / 'cgroup'
            (proc / 'pressure').mkdir(parents=True)
            mount.mkdir()
            (mount / 'memory.reclaim').write_text('')
            (proc / 'meminfo').write_text(
                'MemTotal: 4194304 kB\nActive(file): 614400 kB\nInactive(file): 1126400 kB\n')
            (proc / 'pressure/io').write_text('some avg10=0.50 avg60=0 avg300=0 total=1\n')
            (proc / 'pressure/memory').write_text('some avg10=0 avg60=0 avg300=0 total=0\n'
                                                  'full avg10=0.00 avg60=0 avg300=0 total=0\n')
            (proc / 'vmstat').write_text('workingset_refault_file 1000\n')
            now = [0.0]
            trimmer = GUARD['CacheTrimmer'](mount=mount, proc=proc, clock=lambda: now[0])
            with contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertTrue(trimmer.start())
                self.assertEqual(trimmer.tick(), 65536)
                self.assertEqual((mount / 'memory.reclaim').read_text(), f'{65536 * 1024} swappiness=0')
                now[0] = 1.0
                self.assertEqual(trimmer.tick(), 0)  # not yet due
                # 10,000 refaulted pages (39 MiB) in 5 s: back off and double the interval.
                (proc / 'vmstat').write_text('workingset_refault_file 11000\n')
                now[0] = 5.0
                self.assertEqual(trimmer.tick(), 0)
                self.assertEqual(trimmer.interval, 10.0)
                (mount / 'memory.reclaim').write_text('')
                (proc / 'vmstat').write_text('workingset_refault_file 11256\n')
                now[0] = 60.0
                self.assertEqual(trimmer.tick(), 65536)
            self.assertIn(':reloaded_mib=40\n', output.getvalue())
            self.assertIn('PORTWYN_MEMORY_CACHE_TRIM_READY', output.getvalue())
            self.assertIn('PORTWYN_MEMORY_CACHE_TRIMMED:requested_mib=64', output.getvalue())

    def test_a_mac_short_of_memory_gets_cold_cache_back_quickly(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(io.StringIO()) as output:
            root = Path(directory)
            proc, mac, reclaim = root / 'proc', root / 'mac-memory', root / 'memory.reclaim'
            (proc / 'pressure').mkdir(parents=True)
            for name in ('io', 'memory'):
                (proc / 'pressure' / name).write_text('some avg10=0.00\nfull avg10=0.00\n')
            now, cold, refaults = 1000.0, 1700, 0
            trimmer = GUARD['CacheTrimmer'](mount=root, proc=proc, clock=lambda: now, mac=mac)
            reclaim.write_text('')
            trimmer.start()

            def run(seconds):
                """MiB given back, a quarter of a second at a time."""
                nonlocal now, cold
                total = 0
                for _ in range(seconds * 4):
                    (proc / 'meminfo').write_text(f'MemTotal: 5242880 kB\nActive(file): 153600 kB\n'
                                                  f'Inactive(file): {cold * 1024} kB\n')
                    (proc / 'vmstat').write_text(f'workingset_refault_file {refaults}\n')
                    freed = trimmer.tick() // 1024
                    cold, total, now = cold - freed, total + freed, now + 0.25
                return total

            self.assertEqual(run(10), 128)  # two steps of 64
            mac.write_text(f'warning {now + 30}\n')
            self.assertEqual(run(4), 4 * 128)
            mac.write_text(f'critical {now + 30}\n')
            self.assertEqual(run(3), 3 * 256)
            self.assertEqual(run(5), 1700 - 128 - 512 - 768 - 170)  # 320 MiB of cache stays
            self.assertEqual(run(10), 0)
            # A report that isn't repeated runs out.
            cold = 1700
            now += 60
            self.assertEqual(run(10), 128)
            # A game that reads the files again: normal pace, and no new burst for five minutes.
            mac.write_text(f'critical {now + 900}\n')
            self.assertGreaterEqual(run(1), 256)
            refaults += 2560
            before = now
            self.assertEqual(run(4), 0)
            cold = 1700
            self.assertLessEqual(run(200), 64 * 40)
            cold = 100000
            while run(1) < 256:
                self.assertLess(now, before + 310)
            self.assertGreaterEqual(now, before + 300)
            for bad in ('', 'critical', 'critical soon', 'critical nan', f'other {now + 9}', 'a b c'):
                mac.write_text(bad)
                self.assertIsNone(GUARD['mac_memory'](mac, now), bad)
        self.assertIn('PORTWYN_MEMORY_MAC_SHORT:warning\nPORTWYN_MEMORY_MAC_SHORT:critical\n', output.getvalue())

    def test_kernel_oom_uses_the_same_notice_without_claiming_an_earlyoom_kill(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            notices, log = root / 'notices', root / 'memory.log'
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertFalse(GUARD['kernel_notice']('ordinary printk output', notices, log))
                self.assertTrue(GUARD['kernel_notice'](
                    '6,123,42,-;Out of memory: Killed process 8029 (Launcher.exe) total-vm:500kB',
                    notices, log))
            event = json.loads(next(notices.glob('*.json')).read_text())
            self.assertEqual(event['actor'], 'Linux')
            self.assertEqual(event['program'], 'Launcher.exe')
            self.assertEqual(event['pid'], 8029)
            self.assertEqual(event['action'], 'stopped')

    def test_notice_names_program_and_preserves_separate_kills(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            notices = root / 'notices'
            log = root / 'memory.log'
            env = dict(EARLYOOM_PID='12345', EARLYOOM_NAME='Launcher.exe')
            with patch.dict(os.environ, env), contextlib.redirect_stdout(io.StringIO()):
                for _ in range(2):
                    GUARD['notify'](notices=notices, log_path=log, proc=root / 'proc')
            events = [json.loads(path.read_text()) for path in notices.glob('*.json')]
            self.assertEqual(len(events), 2)
            self.assertEqual(events[0]['program'], 'Launcher.exe')
            self.assertEqual(events[0]['action'], 'stopped')
            self.assertIn('memory', events[0]['reason'])
            self.assertEqual(log.read_text().count('PORTWYN_MEMORY_NOTICE:'), 2)

    def test_psi_requires_both_pressure_and_low_headroom(self):
        with tempfile.TemporaryDirectory() as directory:
            src = Path(directory) / 'test.c'
            src.write_text('''#include <assert.h>
#include "portwyn-pressure.h"
int main(void) {
    assert(portwyn_pressure_signal(80, 99, true) == 0);
    assert(portwyn_pressure_signal(20.01, 25, true) == 0);
    assert(portwyn_pressure_signal(10, 9.99, true) == 0);
    assert(portwyn_pressure_signal(20, 10, true) == SIGTERM);
    assert(portwyn_pressure_signal(10, 24.99, true) == SIGTERM);
    assert(portwyn_pressure_signal(20, 25, true) == SIGKILL);
    assert(portwyn_pressure_signal(15, 50, false) == 0);
    assert(!portwyn_pressure_observe(100, true));
    assert(portwyn_pressure_observe(110, true));
    assert(portwyn_pressure_observe(110, false)); /* victim recheck shares sample */
    assert(!portwyn_pressure_observe(110, true)); /* next poll: no new stalls */
    assert(portwyn_pressure_observe(120, true));
    portwyn_pressure_reset(); /* after a kill, require a new interval */
    assert(!portwyn_pressure_observe(130, true));
    assert(!portwyn_pressure_observe(130, true));
    return 0;
}
''')
            binary = Path(directory) / 'test'
            subprocess.run(['cc', '-Wall', '-Wextra', '-Werror', '-I', str(ROOT / 'tools/desktop/earlyoom'),
                            str(src), '-o', str(binary)], check=True)
            subprocess.run([str(binary)], check=True)

    def test_desktop_is_protected_and_games_dont_inherit_immunity(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            cases = [('labwc', 0, -900), ('Xwayland', 0, -900), ('steam', 0, -900),
                     ('steamwebhelper', 0, -900), ('portwyn-display-f', 0, -900),
                     ('portwyn-agent', 0, -900), ('Launcher.exe', -900, 0),
                     ('CrRendererMain', -900, 300), ('game.exe', -1000, -1000),
                     ('firefox', 0, 0)]
            for pid, (name, before, _) in enumerate(cases, 10):
                entry = proc / str(pid)
                entry.mkdir()
                (entry / 'comm').write_text(name + '\n')
                (entry / 'oom_score_adj').write_text(str(before))
            GUARD['protect_processes'](proc)
            for pid, (name, _, expected) in enumerate(cases, 10):
                with self.subTest(name=name):
                    self.assertEqual(int((proc / str(pid) / 'oom_score_adj').read_text()), expected)
                    self.assertEqual(bool(GUARD['PROTECTED'].fullmatch(name)), expected == -900)

    def test_zram_setup_and_failure_when_psi_missing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            files = {'proc/meminfo': 'MemTotal: 8192000 kB\n', 'proc/pressure/memory': '',
                     'sys/block/zram0/disksize': '0', 'sys/block/zram0/comp_algorithm': 'lz4 zstd',
                     'sys/kernel/mm/lru_gen/enabled': '0', 'sys/kernel/mm/lru_gen/min_ttl_ms': '0',
                     'proc/sys/vm/swappiness': '60', 'proc/sys/vm/page-cluster': '3', 'proc/sys/vm/max_map_count': '65530'}
            for name, value in files.items():
                file = root / name
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(value)
            bindir = root / 'bin'
            bindir.mkdir()
            for command in ['mkswap', 'swapon']:
                script = bindir / command
                script.write_text('#!/bin/sh\necho "$0 $*"\n')
                script.chmod(0o755)
            env = dict(os.environ, PORTWYN_MEMORY_TEST_ROOT=directory,
                       PATH=str(bindir) + os.pathsep + os.environ['PATH'])
            setup = ROOT / 'guest/runtime/portwyn-memory-setup'
            result = subprocess.run(['sh', str(setup)], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('zram_bytes=8388608000:algorithm=zstd', result.stdout)
            self.assertIn('--priority 100', result.stdout)
            self.assertEqual((root / 'proc/sys/vm/swappiness').read_text().strip(), '180')
            self.assertEqual((root / 'proc/sys/vm/max_map_count').read_text().strip(), '1048576')
            self.assertEqual((root / 'sys/kernel/mm/lru_gen/min_ttl_ms').read_text().strip(), '1000')
            again = subprocess.run(['sh', str(setup)], env=env, capture_output=True, text=True)
            self.assertNotEqual(again.returncode, 0)
            self.assertIn('zram-already-initialized', again.stdout)
            (root / 'proc/pressure/memory').unlink()
            missing = subprocess.run(['sh', str(setup)], env=env, capture_output=True, text=True)
            self.assertNotEqual(missing.returncode, 0)
            self.assertIn('psi-unavailable', missing.stdout)


if __name__ == '__main__':
    unittest.main()
