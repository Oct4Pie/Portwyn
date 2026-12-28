"""One launch at a time changes the graphics DLLs of a Wine prefix."""
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[3]
VALVE = r'''import os, shutil, sys, time
def try_copy(src, dst, prefix=None, track_file=None, **options):
    dst = os.path.join(prefix, dst)
    if os.path.isdir(dst): dst = os.path.join(dst, os.path.basename(src))
    if os.path.lexists(dst): os.remove(dst)
    time.sleep(.02)
    shutil.copyfile(src, dst)
class Proton:
    def __init__(self, path): self.wineserver_bin = 'true'; self.wine_bin = 'true'
    def arch_pe_dir(self, family, wow64):
        return os.path.join(os.path.dirname(__file__), 'files/lib', family, 'i386-windows' if wow64 else 'aarch64-windows')
    def cleanup_legacy_dist(self): pass
    def do_steampipe_fixups(self): pass
    def missing_default_prefix(self): return False
class CompatData:
    def __init__(self, path): self.prefix_dir = path + '/pfx/'
    def update_builtin_libs(self, patterns): open(self.prefix_dir + 'relinked', 'a').write('x')
class Session:
    def __init__(self): self.env = dict(os.environ); self.log_file = None
    def init_wine(self): pass
    def init_session(self, update):
        for folder in ('system32', 'syswow64'):
            os.makedirs(g_compatdata.prefix_dir + 'drive_c/windows/' + folder, exist_ok=True)
        g_compatdata.update_builtin_libs('')
        for wow64, folder in ((False, 'system32'), (True, 'syswow64')):
            for family, names in (('wine/dxvk', ('d3d9', 'd3d11', 'dxgi')), ('wine/vkd3d-proton', ('d3d12',))):
                for name in names:
                    try_copy(g_proton.arch_pe_dir(family, wow64) + '/' + name + '.dll',
                             'drive_c/windows/' + folder, prefix=g_compatdata.prefix_dir)
        self.env['WINEDLLOVERRIDES'] += ';d3d9=n;d3d11=n'
    def run_proc(self, args, local_env=None): return 0
    def run(self):
        # A game that loads its DLLs late, in both ABIs.
        windows = g_compatdata.prefix_dir + 'drive_c/windows/'
        name = os.environ['GAME']
        open(name + '.started', 'w').close()
        seen = set()
        deadline = time.monotonic() + 30
        while True:
            seen.add('|'.join(open(windows + folder + '/' + dll + '.dll').read()
                              for folder in ('system32', 'syswow64') for dll in os.environ['LOADS'].split(',')))
            if os.path.exists(name + '.stop'): break
            assert time.monotonic() < deadline
            time.sleep(.005)
        open(name + '.seen', 'w').write('\n'.join(sorted(seen)))
        return 0
def setup_game_dir_drive(): pass
def setup_steam_dir_drive(): pass
'''


class GraphicsPrefixTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        proton = self.root / 'valve'
        for arch in ('aarch64-windows', 'i386-windows'):
            for family, names in (('wine', ('d3d8', 'd3d9', 'd3d10', 'd3d10_1', 'd3d10core', 'd3d11', 'dxgi', 'd3d12')),
                                  ('wine/dxvk', ('d3d8', 'd3d9', 'd3d10core', 'd3d11', 'dxgi')),
                                  ('wine/vkd3d-proton', ('d3d12', 'd3d12core'))):
                folder = proton / 'files/lib' / family / arch
                folder.mkdir(parents=True, exist_ok=True)
                for name in names:
                    (folder / (name + '.dll')).write_text(f'{family}/{arch}/{name}')
            folder = self.root / 'neptune' / arch
            folder.mkdir(parents=True)
            for name in ('d3d11', 'dxgi', 'nptunix'):
                (folder / (name + '.dll')).write_bytes(bytes(0x40) + b'Wine builtin DLL' + f'dxmt/{arch}/{name}'.encode())
        self.write_manifest()
        (proton / 'proton').write_text(VALVE)
        shutil.copyfile(ROOT / 'guest/runtime/portwyn-game-diagnostics', self.root / 'portwyn-game-diagnostics')
        self.adapter = self.root / 'adapter'
        self.source = ((ROOT / 'guest/runtime/portwyn-proton-steam').read_text()
                       .replace('/opt/portwyn/proton/proton', str(proton / 'proton'))
                       .replace('/opt/portwyn/neptune', str(self.root / 'neptune'))
                       .replace('/proc/sys/kernel/random/boot_id', str(self.root / 'boot'))
                       .replace('IN_USE_WAIT = 10', 'IN_USE_WAIT = .5'))
        self.adapter.write_text(self.source)
        (self.root / 'boot').write_text('first\n')
        self.data = self.root / 'data'
        self.windows = self.data / 'pfx/drive_c/windows'

    def write_manifest(self):
        root = self.root / 'neptune'
        (root / 'artifacts.sha256').write_text(''.join(
            f'{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(root)}\n' for p in sorted(root.glob('*/*.dll'))))

    def environment(self, name, d3d9='n', d3d11='dxvk', composed=True, loads='d3d9'):
        env = dict(os.environ, HOME=str(self.root), STEAM_COMPAT_DATA_PATH=str(self.data), LOADS=loads,
                   GAME=str(self.root / name), PORTWYN_CRASH_DIAGNOSTICS='0', PORTWYN_WORKER_GOVERNOR='')
        for key in ('PORTWYN_D3D10_ROUTE', 'PORTWYN_D3D11_ROUTE', 'PORTWYN_D3D12_ROUTE', 'PORTWYN_COMPOSED_D3D11',
                    'PORTWYN_COMPOSED_DXMT_OVERRIDES', 'PORTWYN_GRAPHICS_PROFILE', 'PORTWYN_STEAM_DRIVER_PROBE'):
            env.pop(key, None)
        env['WINEDLLOVERRIDES'] = f'd3d9={d3d9};d3d11,dxgi=n;d3d12=n'
        if composed:
            root = 'C:\\windows\\portwyn\\'
            env.update(PORTWYN_D3D10_ROUTE=root + 'dxvk', PORTWYN_D3D11_ROUTE=root + d3d11,
                       PORTWYN_D3D12_ROUTE=root + 'dxvk', PORTWYN_COMPOSED_D3D11=d3d11)
            env['WINEDLLOVERRIDES'] += ';dxgi,d3d11,d3d10core,d3d10,d3d10_1=n,b'
        return env

    def start(self, name, verb='run', **route):
        process = subprocess.Popen([sys.executable, str(self.adapter), verb, '/game.exe'],
                                   env=self.environment(name, **route), text=True,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(lambda: process.poll() is not None or (process.kill(), process.communicate()))
        return process

    def wait_for(self, name, process):
        deadline = time.monotonic() + 20
        while not (self.root / (name + '.started')).exists():
            self.assertIsNone(process.poll(), process.poll() is not None and process.stderr.read())
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.01)

    def stop(self, name, process):
        (self.root / (name + '.stop')).touch()
        output = process.communicate(timeout=60)
        self.assertEqual(process.returncode, 0, output)
        return (self.root / (name + '.seen')).read_text().splitlines()

    def prepare(self, **route):
        return subprocess.run([sys.executable, str(self.adapter), 'prepareprefix'],
                              env=self.environment('none', **route), capture_output=True, text=True, timeout=60)

    def family(self, name):
        return [(self.windows / folder / (name + '.dll')).read_bytes().replace(b'\0', b'').decode()
                for folder in ('system32', 'syswow64')]

    def test_same_route_twice_at_once_never_shows_a_missing_dll(self):
        for d3d9, family in (('n', 'wine/dxvk'), ('b', 'wine')):
            with self.subTest(d3d9=d3d9):
                names = [f'{d3d9}{index}' for index in range(4)]
                games = [self.start(name, d3d9=d3d9) for name in names]
                for name, game in zip(names, games):
                    self.wait_for(name, game)
                time.sleep(.2)
                for name, game in zip(names, games):
                    self.assertEqual(self.stop(name, game),
                                     [f'{family}/aarch64-windows/d3d9|{family}/i386-windows/d3d9'])
        self.assertEqual(list((self.windows / 'portwyn/staging').iterdir()), [])

    def test_different_routes_at_once_keep_one_family(self):
        games = {'dxvk': self.start('dxvk', d3d9='n'), 'wine': self.start('wine', d3d9='b')}
        deadline = time.monotonic() + 30
        while all(game.poll() is None for game in games.values()):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.02)
        refused = next(name for name, game in games.items() if game.poll() is not None)
        winner = next(name for name in games if name != refused)
        self.assertEqual(games[refused].wait(), 2)
        self.assertIn('actual=none:reason=prefix-in-use', games[refused].communicate()[1])
        family = 'wine/dxvk' if winner == 'dxvk' else 'wine'
        self.assertEqual(self.stop(winner, games[winner]), [f'{family}/aarch64-windows/d3d9|{family}/i386-windows/d3d9'])
        # The refused route works once the first program has ended.
        again = self.start('again', d3d9='n' if refused == 'dxvk' else 'b')
        self.wait_for('again', again)
        self.assertNotEqual(self.stop('again', again)[0].split('/aarch64')[0], family)

    def test_waitforexitandrun_waits_for_the_other_route(self):
        first = self.start('first', d3d9='n')
        self.wait_for('first', first)
        second = self.start('second', verb='waitforexitandrun', d3d9='b')
        time.sleep(1.2)
        self.assertIsNone(second.poll())
        self.assertFalse((self.root / 'second.started').exists())
        self.assertEqual(self.stop('first', first), ['wine/dxvk/aarch64-windows/d3d9|wine/dxvk/i386-windows/d3d9'])
        self.wait_for('second', second)
        self.assertEqual(self.stop('second', second), ['wine/aarch64-windows/d3d9|wine/i386-windows/d3d9'])

    def test_a_routed_d3d11_choice_can_differ_from_a_running_program(self):
        # Wine's loader takes these DLLs from the program's own route folder.
        first = self.start('first', loads='d3d11')
        self.wait_for('first', first)
        second = self.start('second', d3d11='dxmt', loads='d3d11')
        self.wait_for('second', second)
        expected = ['wine/dxvk/aarch64-windows/d3d11|wine/dxvk/i386-windows/d3d11']
        self.assertEqual(self.stop('second', second), expected)
        self.assertEqual(self.stop('first', first), expected)
        for family in ('dxvk', 'dxmt', 'wined3d'):
            for folder in ('system32', 'syswow64'):
                self.assertTrue((self.windows / 'portwyn' / family / folder / 'd3d11.dll').is_file())
        # A launch without its own route folders does depend on them.
        first = self.start('third', loads='d3d11', composed=False)
        self.wait_for('third', first)
        self.assertIn('reason=prefix-in-use', self.prepare(d3d11='dxmt').stderr)
        self.stop('third', first)
        self.assertEqual(self.prepare(d3d11='dxmt').returncode, 0)
        self.assertEqual(self.family('d3d11'), ['Wine builtin DLLdxmt/aarch64-windows/d3d11',
                                                'Wine builtin DLLdxmt/i386-windows/d3d11'])

    def test_a_kill_between_two_replacements_leaves_whole_files_and_recovers(self):
        self.assertEqual(self.prepare(d3d9='n').returncode, 0)
        self.adapter.write_text(self.source.replace(
            '            os.replace(name, destination)\n',
            '            os.replace(name, destination)\n            os.kill(os.getpid(), 9)\n', 1))
        self.assertEqual(self.prepare(d3d9='b', d3d11='wined3d').returncode, -signal.SIGKILL)
        self.assertNotEqual(list((self.windows / 'portwyn/staging').iterdir()), [])
        for name in ('d3d9', 'd3d11', 'dxgi'):
            for text in self.family(name):
                self.assertRegex(text, rf'^wine(/dxvk)?/(aarch64|i386)-windows/{name}$')
        self.adapter.write_text(self.source)
        for d3d9, d3d11, family in (('b', 'wined3d', 'wine'), ('n', 'dxvk', 'wine/dxvk')):
            result = self.prepare(d3d9=d3d9, d3d11=d3d11)
            self.assertEqual(result.returncode, 0, result.stderr)
            for name in ('d3d9', 'd3d11', 'dxgi'):
                self.assertEqual(self.family(name), [f'{family}/aarch64-windows/{name}', f'{family}/i386-windows/{name}'])
            self.assertEqual(list((self.windows / 'portwyn/staging').iterdir()), [])

    def test_files_left_by_earlier_versions_are_removed(self):
        self.assertEqual(self.prepare().returncode, 0)
        (self.data / 'portwyn-graphics.json').unlink()
        old = [self.windows / 'system32/d3d9.dll.portwyn-new', self.windows / 'portwyn/dxvk/syswow64/tmpabcdefgh']
        for path in old:
            path.write_text('part')
        self.assertEqual(self.prepare().returncode, 0)
        self.assertFalse(any(path.exists() for path in old))

    def test_changed_dlls_and_links_are_found_and_replaced(self):
        self.assertEqual(self.prepare().returncode, 0)
        target = self.windows / 'system32/d3d9.dll'
        before = {path: path.stat().st_ino for path in self.windows.rglob('*.dll')}
        self.assertEqual(self.prepare().returncode, 0)
        self.assertEqual({path: path.stat().st_ino for path in self.windows.rglob('*.dll')}, before)
        times = target.stat()
        target.write_text('X' * times.st_size)
        os.utime(target, ns=(times.st_atime_ns, times.st_mtime_ns))
        self.assertEqual(self.prepare().returncode, 0)
        self.assertEqual(self.family('d3d9')[0], 'wine/dxvk/aarch64-windows/d3d9')
        shared = self.root / 'shared.dll'
        shared.write_text('shared')
        target.unlink()
        target.symlink_to(shared)
        self.assertEqual(self.prepare().returncode, 0)
        self.assertFalse(target.is_symlink())
        self.assertEqual(shared.read_text(), 'shared')

    def test_dxmt_checks_its_component(self):
        module = self.root / 'neptune/i386-windows/d3d11.dll'
        good = module.read_bytes()
        module.write_bytes(good + b'!')
        result = self.prepare(d3d11='dxmt')
        self.assertEqual(result.returncode, 2)
        self.assertIn('reason=artifact-hash', result.stderr)
        module.write_bytes(good)
        marker = self.root / 'neptune/aarch64-windows/nptunix.dll'
        marker.write_bytes(bytes(128))
        self.write_manifest()
        result = self.prepare(d3d11='dxmt')
        self.assertEqual(result.returncode, 2)
        self.assertIn('reason=nptunix-builtin-marker', result.stderr)
        self.assertNotIn('PORTWYN_DXMT_PREFIX_READY:', result.stdout)

    def test_the_caller_keeps_the_use_lock_after_prepareprefix(self):
        self.data.mkdir()
        script = ('exec 8>>"$STEAM_COMPAT_DATA_PATH/portwyn-graphics.use"; "$1" "$2" prepareprefix >&2 || exit 1; '
                  'echo ready; read -r _')
        caller = subprocess.Popen(['sh', '-c', script, 'caller', sys.executable, str(self.adapter)],
                                  env=self.environment('none', d3d9='n'), text=True,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.assertEqual(caller.stdout.readline(), 'ready\n')
        self.assertIn('reason=prefix-in-use', self.prepare(d3d9='b').stderr)
        self.assertEqual(self.prepare(d3d9='n').returncode, 0)
        caller.communicate('\n')
        self.assertEqual(self.prepare(d3d9='b').returncode, 0)

    def test_running_wine_programs_are_found_in_proc(self):
        proc = self.root / 'proc'
        process = proc / '41'
        process.mkdir(parents=True)
        (proc / 'meminfo').touch()
        wine = self.root / 'wine-preloader'
        self.adapter.write_text(self.source.replace("Path('/proc').glob", f'Path({str(proc)!r}).glob'))
        self.assertNotEqual(self.adapter.read_text(), self.source)
        prefix = self.data / 'pfx'
        self.assertEqual(self.prepare(d3d9='n').returncode, 0)
        for binary, command, owner, in_use in (
                (wine, 'C:\\windows\\system32\\services.exe', prefix, False),
                (wine, 'Z:\\game\\game.exe', self.root, False),
                (self.root / 'wineserver', 'wineserver', prefix, False),
                (self.root / 'python3', 'game.exe', prefix, False),
                (wine, 'Z:\\game\\game.exe', prefix, True),
                (self.root / 'wine', 'Z:\\game\\services.exe', prefix, True)):
            with self.subTest(binary=binary.name, command=command, owner=owner):
                (process / 'exe').unlink(missing_ok=True)
                (process / 'exe').symlink_to(binary)
                (process / 'environ').write_bytes(b'HOME=/\0WINEPREFIX=' + os.fsencode(owner) + b'/\0')
                (process / 'cmdline').write_bytes(command.encode() + b'\0')
                self.assertEqual('reason=prefix-in-use' in self.prepare(d3d9='b').stderr, in_use)
                self.assertEqual(self.family('d3d9')[0], ('wine/dxvk' if in_use else 'wine') + '/aarch64-windows/d3d9')
                self.assertEqual(self.prepare(d3d9='n').returncode, 0)

    @unittest.skipUnless(platform.system() == 'Linux', 'needs /proc')
    def test_a_program_that_outlives_its_launcher_keeps_its_family(self):
        self.assertEqual(self.prepare(d3d9='n').returncode, 0)
        wine = self.root / 'wine-preloader'
        shutil.copy(shutil.which('sleep'), wine)
        for command, prefix, in_use in (
                ('C:\\windows\\system32\\services.exe', self.data / 'pfx', False),
                ('C:\\windows\\system32\\explorer.exe /desktop', self.data / 'pfx', False),
                ('Z:\\game\\services.exe', self.root, False),
                ('C:\\windows\\system32\\explorer.exe', self.data / 'pfx', True),
                ('Z:\\game\\services.exe', self.data / 'pfx', True)):
            with self.subTest(command=command, prefix=prefix):
                self.assertEqual(self.prepare(d3d9='n').returncode, 0)
                relinked = (self.data / 'pfx/relinked').read_text()
                program = subprocess.Popen([command, '60'], executable=wine, env={'WINEPREFIX': f'{prefix}/'})
                try:
                    while os.readlink(f'/proc/{program.pid}/exe') != str(wine):
                        time.sleep(.01)
                    result = self.prepare(d3d9='b')
                    self.assertEqual('reason=prefix-in-use' in result.stderr, in_use, result.stderr)
                    self.assertEqual((self.data / 'pfx/relinked').read_text() == relinked, in_use)
                    self.assertEqual(self.family('d3d9')[0],
                                     ('wine/dxvk' if in_use else 'wine') + '/aarch64-windows/d3d9')
                    if in_use:
                        self.assertEqual(self.prepare(d3d9='n').returncode, 0)
                finally:
                    program.kill()
                    program.wait()
        self.assertEqual(self.prepare(d3d9='b').returncode, 0)

    def test_the_record_is_only_trusted_until_linux_restarts(self):
        def compared():
            result = self.prepare(d3d11='dxmt')
            self.assertEqual(result.returncode, 0, result.stderr)
            return result.stderr.count('COMPARED')

        self.assertEqual(self.prepare(d3d11='dxmt').returncode, 0)
        self.adapter.write_text(self.source.replace(
            'def same_content(source, destination):\n',
            'def same_content(source, destination):\n    print("COMPARED", file=sys.stderr)\n'))
        self.assertEqual(compared(), 0)
        (self.root / 'boot').write_text('second\n')
        everything = compared()
        self.assertGreater(everything, 20)
        self.assertEqual(compared(), 0)
        file = self.data / 'portwyn-graphics.json'
        record = json.loads(file.read_text())
        for broken in ('', '[]', '{"boot": 1}', json.dumps(dict(record, files=None))):
            file.write_text(broken)
            self.assertEqual(compared(), everything)


if __name__ == '__main__':
    unittest.main()
