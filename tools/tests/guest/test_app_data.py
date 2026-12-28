"""Deleting a program's Windows folder: what is refused and what survives a stop."""
import fcntl
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[3]


def load(name):
    loader = SourceFileLoader(name.replace('-', '_'), str(ROOT / 'guest/runtime' / name))
    module = module_from_spec(spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


DATA = load('portwyn-app-data')
CONTROL = load('portwyn-window-control')
DISCOVERY = load('portwyn-app-discovery')


class FolderTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name).resolve()
        self.data = self.home / '.local/share/portwyn'
        self.prefixes = self.data / 'proton-prefixes'
        self.proc = self.home / 'proc'
        self.proc.mkdir()

    def program(self, name='Game-1', root=None):
        folder = (root or self.prefixes) / name
        (folder / 'pfx/drive_c/users/me').mkdir(parents=True)
        (folder / 'pfx/system.reg').write_text('x' * 9000)
        return folder

    def used(self, folder):
        return int((folder / 'pfx').stat().st_mtime)

    def delete(self, folder, used=None):
        with patch('sys.stderr'):
            return DATA.delete(str(self.home), str(folder), self.used(folder) if used is None else used, self.proc)

    def process(self, number, **files):
        process = self.proc / str(number)
        (process / 'fd').mkdir(parents=True)
        (process / 'environ').write_bytes(files.get('environ', b'HOME=/x\0'))
        os.symlink(files.get('cwd', '/'), process / 'cwd')
        os.symlink(files.get('exe', '/bin/sh'), process / 'exe')
        if 'fd' in files:
            os.symlink(files['fd'], process / 'fd/7')

    def test_the_folder_goes_and_files_behind_its_links_stay(self):
        documents = self.home / 'Documents'
        documents.mkdir()
        (documents / 'save.dat').write_text('keep')
        folder, other = self.program(), self.program('Other-2')
        os.symlink(documents, folder / 'pfx/drive_c/users/me/Documents')
        os.symlink(self.home, folder / 'pfx/z:')
        os.symlink(documents / 'save.dat', folder / 'pfx/save.dat')
        locked = folder / 'pfx/drive_c/locked'
        locked.mkdir()
        (locked / 'file').write_text('x')
        locked.chmod(0o500)
        self.assertEqual(self.delete(folder), 'deleted')
        self.assertFalse(folder.exists())
        self.assertEqual(list((self.data / 'deleting').iterdir()), [])
        self.assertEqual((documents / 'save.dat').read_text(), 'keep')
        self.assertTrue((other / 'pfx/system.reg').is_file())

    def test_only_a_real_folder_directly_in_the_prefix_folder_is_accepted(self):
        inside = self.program()
        steam = self.program('480', self.home / '.local/share/Steam/steamapps/compatdata')
        outside = self.program('Real-3', self.home / 'elsewhere')
        os.symlink(outside, self.prefixes / 'Linked-3')
        (self.prefixes / 'Empty-4').mkdir()
        (self.prefixes / 'file').write_text('x')
        (self.prefixes / 'Odd-5').mkdir()
        os.symlink(outside / 'pfx', self.prefixes / 'Odd-5/pfx')
        for path in (steam, outside, self.prefixes / 'Linked-3', self.prefixes / 'Empty-4',
                     self.prefixes / 'file', self.prefixes / 'Odd-5', self.prefixes / 'Missing-6',
                     self.prefixes, self.home, inside / 'pfx', '/', '', 'Game-1',
                     f'{self.prefixes}/../proton-prefixes/Game-1', f'{self.prefixes}/..',
                     f'{self.prefixes}/', f'{self.prefixes}/Game-1/', f'{self.prefixes}/Game-1\0'):
            with self.subTest(path=str(path)):
                self.assertEqual(self.delete(path, used=0), 'refused')
                self.assertEqual(DATA.measure(str(self.home), [str(path)]), {})
        for kept in (inside, steam, outside):
            self.assertTrue((kept / 'pfx/system.reg').is_file())

    def test_a_link_on_the_way_is_refused(self):
        real = self.home / 'moved'
        self.program(root=real / 'proton-prefixes')
        self.data.parent.mkdir(parents=True)
        os.symlink(real, self.data)
        self.assertEqual(self.delete(self.prefixes / 'Game-1', used=0), 'refused')
        self.assertTrue((real / 'proton-prefixes/Game-1/pfx/system.reg').is_file())

    def test_a_running_program_keeps_its_folder(self):
        folder = self.program('Game-1')
        neighbour = self.program('Game-10')
        os.symlink(self.data, self.home / 'alias')
        cases = [
            dict(environ=b'A=1\0WINEPREFIX=' + os.fsencode(folder / 'pfx') + b'\0'),
            dict(environ=b'STEAM_COMPAT_DATA_PATH=' + os.fsencode(folder) + b'/\0'),
            dict(environ=b'WINEPREFIX=' + os.fsencode(self.home / 'alias/proton-prefixes/Game-1/pfx') + b'\0'),
            dict(cwd=folder / 'pfx/drive_c'), dict(exe=folder / 'pfx/drive_c/game'),
            dict(fd=folder / 'pfx/system.reg'),
        ]
        for number, case in enumerate(cases, 100):
            with self.subTest(case=case):
                self.process(number, **case)
                self.assertEqual(self.delete(folder), 'busy')
                self.assertTrue((folder / 'pfx/system.reg').is_file())
                (self.proc / str(number)).rename(self.home / f'ended-{number}')
        self.process(200, cwd=neighbour, environ=b'WINEPREFIX=' + os.fsencode(neighbour / 'pfx') + b'\0')
        self.assertEqual(self.delete(folder), 'deleted')

    def test_a_launch_and_a_delete_exclude_each_other(self):
        folder = self.program()
        with (folder / 'portwyn-dependencies.lock').open('w') as launch:
            fcntl.flock(launch, fcntl.LOCK_SH)
            self.assertEqual(self.delete(folder), 'busy')
            self.assertTrue((folder / 'pfx/system.reg').exists())
            fcntl.flock(launch, fcntl.LOCK_UN)
            seen = []

            def starting(*_):
                try:
                    fcntl.flock(launch, fcntl.LOCK_SH | fcntl.LOCK_NB)
                except BlockingIOError:
                    seen.append('refused')
                return False

            with patch.object(DATA, 'in_use', starting):
                self.assertEqual(self.delete(folder), 'deleted')
        self.assertEqual(seen, ['refused', 'refused'])

    def test_a_program_that_starts_meanwhile_gets_its_folder_back(self):
        folder = self.program()
        with patch.object(DATA, 'in_use', side_effect=[False, True]):
            self.assertEqual(self.delete(folder), 'busy')
        self.assertTrue((folder / 'pfx/system.reg').is_file())
        self.assertEqual(list((self.data / 'deleting').iterdir()), [])

    def test_a_folder_used_since_it_was_measured_stays(self):
        folder = self.program()
        self.assertEqual(self.delete(folder, used=self.used(folder) - 5), 'changed')
        self.assertTrue((folder / 'pfx/system.reg').is_file())

    def test_a_stop_halfway_leaves_no_half_folder_and_the_next_start_finishes(self):
        folder = self.program()
        with patch.object(DATA, 'empty', side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            self.delete(folder)
        self.assertFalse(folder.exists())
        self.assertEqual(len(list((self.data / 'deleting').iterdir())), 1)
        self.assertTrue(DATA.finish(str(self.home)))
        self.assertEqual(list((self.data / 'deleting').iterdir()), [])
        os.rmdir(self.data / 'deleting')
        kept = self.program('Kept-1', self.home / 'kept')
        os.symlink(kept.parent, self.data / 'deleting')
        with self.assertRaises(OSError):
            DATA.finish(str(self.home))
        self.assertTrue((kept / 'pfx/system.reg').is_file())

    def test_records_of_deleted_programs_go_and_others_stay(self):
        folder = self.program()
        observed = self.data / 'apps/observed'
        observed.mkdir(parents=True)
        inside, outside = observed / ('exe-' + 'a' * 64 + '.json'), observed / ('exe-' + 'b' * 64 + '.json')
        inside.write_text(json.dumps(dict(program=str(folder / 'pfx/drive_c/App.exe'))))
        outside.write_text(json.dumps(dict(program='/home/portwyn/Downloads/App.exe')))
        self.assertEqual(self.delete(folder), 'deleted')
        self.assertEqual(list(observed.iterdir()), [outside])

    def test_size_counts_a_hard_link_once_and_no_linked_files(self):
        folder = self.program()
        big = self.home / 'big'
        big.write_bytes(b'x' * 5_000_000)
        before = DATA.measure(str(self.home), [str(folder)])[str(folder)]
        os.symlink(big, folder / 'pfx/drive_c/link')
        os.link(folder / 'pfx/system.reg', folder / 'pfx/drive_c/again')
        after = DATA.measure(str(self.home), [str(folder)])[str(folder)]
        self.assertGreaterEqual(before['bytes'], 9000)
        self.assertLess(after['bytes'] - before['bytes'], 100_000)


class SharedFolderTests(unittest.TestCase):
    """The programs that a delete is said to take along."""
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name).resolve()
        self.prefixes = self.home / '.local/share/portwyn/proton-prefixes'
        self.installer = self.program(self.home / 'Downloads/GameInstaller.exe', self.folder('GameInstaller-1'))

    def folder(self, name):
        (self.prefixes / name / 'pfx/drive_c').mkdir(parents=True)
        return self.prefixes / name

    def program(self, path, folder):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b'MZ')
        title_id = DISCOVERY.program_identity(path)
        DISCOVERY.observe_program(self.home, path, title_id, folder)
        return title_id

    def rows(self):
        catalogue = DISCOVERY.Catalogue(self.home)
        catalogue._scan()
        self.assertEqual(catalogue.errors, [])
        app_data = CONTROL.AppData(catalogue)
        app_data.sizes = {folder: dict(bytes=1, used=0) for folder in catalogue.folders()}
        app_data._publish()
        return {row['title_id']: row['others'] for row in app_data.rows}

    def test_a_game_installed_there_but_opened_with_another_folder_is_named(self):
        installed = self.prefixes / 'GameInstaller-1/pfx/drive_c/Games/Great Game.exe'
        game = self.program(installed, self.folder('Great-Game-2'))
        self.assertEqual(self.rows(), {self.installer: ['Great Game'], game: []})

    def test_a_game_installed_there_but_opened_by_steam_is_named(self):
        installed = self.prefixes / 'GameInstaller-1/pfx/drive_c/Games/Great Game.exe'
        installed.parent.mkdir()
        installed.write_bytes(b'MZ')
        shortcut = DISCOVERY.program_entry(installed, 'Great Game', ['steam-shortcut'])
        with patch.object(DISCOVERY, 'steam_shortcut_programs', return_value=([shortcut], [])):
            self.assertEqual(self.rows(), {self.installer: ['Great Game']})

    def test_a_record_that_could_not_be_read_is_named(self):
        menu = self.prefixes / 'GameInstaller-1/pfx/drive_c/ProgramData/Microsoft/Windows/Start Menu/Programs'
        menu.mkdir(parents=True)
        (menu / 'Great Game.lnk').write_bytes(b'cut')
        self.assertEqual(self.rows(), {self.installer: ['Great Game']})


class RequestTests(unittest.TestCase):
    """window-control's part, with the real helper on a temporary home."""
    GAME, TOOL = 'exe-' + 'a' * 64, 'exe-' + 'b' * 64

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name).resolve()
        self.folder = self.home / '.local/share/portwyn/proton-prefixes/Game-1'
        (self.folder / 'pfx').mkdir(parents=True)
        (self.folder / 'pfx/system.reg').write_text('x')
        os.utime(self.folder / 'pfx', (1000, 1000))
        self.programs = {str(self.folder): [(self.GAME, 'Game'), (self.TOOL, 'Editor')]}
        self.catalogue = Mock(scanned=2000)
        self.catalogue.folders.side_effect = lambda: self.programs
        self.app_data = CONTROL.AppData(self.catalogue)
        for patcher in (patch.dict(os.environ, HOME=str(self.home)),
                        patch.object(CONTROL.AppData, 'supported', return_value=True)):
            patcher.start()
            self.addCleanup(patcher.stop)

    def settle(self):
        deadline = time.monotonic() + 20
        while self.app_data.child is not None or self.app_data.wanted:
            self.app_data.poll()
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.01)

    def measured(self):
        self.app_data.measure(dict(title_id=self.GAME))
        self.settle()
        return self.app_data.report()

    def test_sizes_name_the_other_programs_and_are_sent_once(self):
        rows = {row['title_id']: row for row in self.measured()}
        self.assertEqual(rows[self.GAME]['others'], ['Editor'])
        self.assertEqual(rows[self.TOOL]['others'], ['Game'])
        self.assertEqual(rows[self.GAME]['last_used_unix'], 1000)
        self.assertIsNone(self.app_data.report())
        self.app_data.undelivered()
        self.assertEqual(len(self.app_data.report()), 2)

    def test_a_folder_used_since_the_scan_is_read_again_first(self):
        self.catalogue.scanned = 900
        self.assertIsNone(self.measured())
        self.catalogue.refresh.assert_called_once()
        self.app_data.poll()
        self.catalogue.refresh.assert_called_once()
        self.catalogue.scanned = 3000
        self.app_data.poll()
        self.assertEqual(len(self.app_data.report()), 2)

    def test_only_what_the_player_was_told_is_deleted(self):
        delete = lambda number, title=self.GAME: self.app_data.delete(dict(title_id=title, request_id=number))
        delete(1)  # Never measured.
        self.assertTrue(self.app_data.result['error'])
        self.measured()
        delete(2, 'exe-' + 'c' * 64)
        self.assertTrue(self.app_data.result['error'])
        self.programs[str(self.folder)].append(('exe-' + 'd' * 64, 'New game'))
        delete(3)
        self.assertTrue(self.app_data.result['error'])
        self.assertIsNone(self.app_data.child)
        self.assertTrue(self.folder.is_dir())
        for bad in (None, 0, True, 'x'):
            with self.assertRaises(ValueError):
                delete(bad)

    @unittest.skipUnless(sys.platform == 'linux', 'reads /proc')
    def test_the_real_helper_deletes_and_reports(self):
        self.measured()
        self.app_data.delete(dict(title_id=self.GAME, request_id=4))
        self.assertFalse(self.app_data.result['error'])
        self.settle()
        self.assertEqual(self.app_data.result, dict(request_id=4, title_id=self.GAME, error=False,
                                                    message='The app’s Windows files were deleted.'))
        self.assertFalse(self.folder.exists())
        self.assertEqual(self.app_data.report(), [])

    @unittest.skipUnless(sys.platform == 'linux', 'reads /proc')
    def test_the_real_helper_refuses_a_running_program(self):
        self.measured()
        child = subprocess.Popen(['sleep', '60'], env=dict(os.environ, WINEPREFIX=str(self.folder / 'pfx')))
        self.addCleanup(child.wait)
        self.addCleanup(child.kill)
        self.app_data.delete(dict(title_id=self.GAME, request_id=5))
        self.settle()
        self.assertTrue(self.app_data.result['error'])
        self.assertIn('still running', self.app_data.result['message'])
        self.assertTrue(self.folder.is_dir())


if __name__ == '__main__':
    unittest.main()
