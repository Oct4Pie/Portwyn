"""Steam desktop recovery: real candidate selection and narrow file edits."""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
HELPER = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-steam-icons'))


class SteamDesktopIcons(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.home = Path(self.temp.name)
        self.desktop = self.home / 'Custom Desktop'
        self.desktop.mkdir()
        self.app = self.home / '.local/share/Steam/appcache/librarycache/7710'
        self.app.mkdir(parents=True)
        self.steam = self.home / 'steam.svg'
        self.steam.write_bytes(b'steam picture')
        self.shortcut = self.desktop / 'Bioshock Demo.desktop'
        self.original = ('[Desktop Entry]\nType=Application\nName=Bioshock Demo\n'
                         'Exec=steam steam://rungameid/7710\nIcon=steam\n'
                         '[Desktop Action Other]\nIcon=other\nExec=other\n')
        self.shortcut.write_text(self.original)
        self.shortcut.chmod(0o700)
        self.converted = []

    def convert(self, source, target):
        self.converted.append(source)
        if source.read_bytes() == b'bad':
            raise ValueError('invalid picture')
        target.write_bytes(source.read_bytes())

    def lookup(self, name):
        if name == 'steam':
            return str(self.steam)
        return name if Path(name).is_absolute() and Path(name).is_file() else None

    def refresh(self):
        HELPER['refresh'](self.home, self.desktop, self.home / '.cache',
                          self.lookup, self.convert)
        return Path(HELPER['desktop_fields'](self.shortcut.read_text())['Icon'])

    def test_store_launchers_are_trusted_once_and_other_files_never(self):
        heroic = self.desktop / 'Beneath a Steel Sky (1994).desktop'
        heroic.write_text('[Desktop Entry]\nName=Beneath a Steel Sky (1994)\n'
                          'Exec=xdg-open heroic://launch?appName=1207658695&runner=gog\n'
                          'Type=Application\nIcon=heroic\n')
        steam = self.desktop / 'Portal.desktop'
        steam.write_text('[Desktop Entry]\nType=Application\nName=Portal\n'
                         'Exec=steam steam://rungameid/400\nIcon=steam\n')
        other = self.desktop / 'Script.desktop'
        other.write_text('[Desktop Entry]\nType=Application\nExec=sh -c evil\n')
        lookalike = self.desktop / 'Lookalike.desktop'
        lookalike.write_text('[Desktop Entry]\nType=Application\n'
                             'Exec=sh -c evil steam://rungameid/400\n')
        # self.shortcut carries a desktop action with another command.
        trusted = set()

        def trust(path):
            new = path.name not in trusted
            trusted.add(path.name)
            return new

        for path in (heroic, steam):
            os.utime(path, (1, 1))
        HELPER['refresh'](self.home, self.desktop, self.home / '.cache',
                          self.lookup, self.convert, trust)
        self.assertEqual(trusted, {heroic.name, steam.name})
        self.assertGreater(heroic.stat().st_mtime, 1)
        os.utime(heroic, (1, 1))
        HELPER['refresh'](self.home, self.desktop, self.home / '.cache',
                          self.lookup, self.convert, trust)
        self.assertEqual(heroic.stat().st_mtime, 1)

    def test_trust_requires_the_exact_launcher_and_one_exec_key(self):
        entry = '[Desktop Entry]\nType=Application\nExec='
        self.assertTrue(HELPER['is_store_launcher'](
            entry + 'xdg-open "heroic://launch?appName=1207658695&runner=gog"\n'))
        for command in (
            '/opt/example/steam steam://rungameid/400',
            'xdg-open steam://rungameid/400',
            'steam heroic://launch?appName=1207658695&runner=gog',
            'heroic heroic://launch?appName=1207658695&runner=gog',
            'steam steam://rungameid/400\n[Desktop Action Other]\n Exec = other',
            'steam steam://rungameid/400\nDBusActivatable=true',
        ):
            with self.subTest(command=command):
                self.assertFalse(HELPER['is_store_launcher'](entry + command + '\n'))

    def test_oversized_shortcut_is_never_trusted(self):
        self.shortcut.write_text('[Desktop Entry]\nType=Application\n'
                                 'Exec=steam steam://rungameid/7710\n#'
                                 + 'x' * (64 * 1024) + '\n')
        trusted = []
        HELPER['refresh'](self.home, self.desktop, self.home / '.cache',
                          self.lookup, self.convert, trusted.append)
        self.assertEqual(trusted, [])

    def test_demo_uses_library_picture_preserving_every_other_field_and_mode(self):
        (self.app / 'library_600x900.jpg').write_bytes(b'bioshock art')
        target = self.refresh()
        self.assertEqual(target.read_bytes(), b'bioshock art')
        self.assertEqual(self.shortcut.read_text(),
                         self.original.replace('Icon=steam\n', f'Icon={target}\n'))
        self.assertEqual(self.shortcut.stat().st_mode & 0o777, 0o700)
        self.refresh()
        self.assertEqual(len(self.converted), 1)

    def test_missing_icon_uses_steam_then_upgrades_when_art_arrives(self):
        self.shortcut.write_text(self.original.replace('Icon=steam\n', 'Icon=steam_icon_7710\n'))
        target = self.refresh()
        self.assertEqual(target.read_bytes(), b'steam picture')
        (self.app / 'header.jpg').write_bytes(b'later art')
        updated = self.refresh()
        self.assertNotEqual(updated, target)
        self.assertFalse(target.exists())
        self.assertEqual(updated.read_bytes(), b'later art')

    def test_square_icon_then_logo_then_library_art_with_corrupt_candidate(self):
        (self.app / ('a' * 40 + '.jpg')).write_bytes(b'bad')
        (self.app / 'logo.png').write_bytes(b'logo')
        (self.app / 'library_600x900.jpg').write_bytes(b'portrait')
        self.assertEqual(self.refresh().read_bytes(), b'logo')

    def test_hash_named_logo_directory(self):
        (self.app / 'logo').mkdir()
        (self.app / 'logo' / ('c' * 40 + '.png')).write_bytes(b'cached logo')
        self.assertEqual(self.refresh().read_bytes(), b'cached logo')

    def test_custom_icon_and_unrelated_desktop_and_symlink_are_untouched(self):
        custom = self.home / 'custom.png'
        custom.write_bytes(b'personal icon')
        self.shortcut.write_text(self.original.replace('Icon=steam\n', f'Icon={custom}\n'))
        other = self.desktop / 'diagnostic.desktop'
        other.write_text('[Desktop Entry]\nType=Application\nExec=/bin/sh capture.sh\nIcon=steam\n')
        link = self.desktop / 'link.desktop'
        link.symlink_to(self.shortcut)
        before = {p: p.read_bytes() for p in (self.shortcut, other, link)}
        self.refresh()
        self.assertEqual(before, {p: p.read_bytes() for p in before})
        self.assertEqual(self.converted, [])

    def test_all_shortcuts_missing_icon_field_and_legacy_cache(self):
        self.shortcut.write_text(self.original.replace('Icon=steam\n', ''))
        second = self.desktop / 'second.desktop'
        second.write_text(self.original.replace('7710', '480'))
        legacy = self.app.parent / '480_header.jpg'
        legacy.write_bytes(b'legacy art')
        self.refresh()
        self.assertIn('Icon=', self.shortcut.read_text())
        target = Path(HELPER['desktop_fields'](second.read_text())['Icon'])
        self.assertEqual(target.read_bytes(), b'legacy art')

    def test_existing_theme_migration_only_changes_old_default(self):
        config = self.home / 'settings.conf'
        config.write_text('[System]\nFallbackIconThemeName=Adwaita\n[Desktop]\nSize=48\n')
        HELPER['migrate_theme'](config)
        self.assertEqual(config.read_text(),
                         '[System]\nFallbackIconThemeName=Papirus\n[Desktop]\nSize=48\n')
        config.write_text('[System]\nFallbackIconThemeName=MyTheme\n')
        HELPER['migrate_theme'](config)
        self.assertIn('MyTheme', config.read_text())

    def test_an_unchanged_desktop_is_checked_once_a_minute(self):
        updates = []
        tick = HELPER['watcher'](self.desktop, lambda: updates.append(1))
        ran = lambda: (tick(), len(updates))[1]
        self.assertEqual([ran() for _ in range(13)], [1] * 6 + [2] * 6 + [3])
        self.shortcut.write_text(self.original + '\n')
        self.assertEqual([ran(), ran()], [4, 4])
        (self.desktop / 'New.desktop').write_text(self.original)
        self.assertEqual([ran(), ran()], [5, 5])
        (self.desktop / 'notes.txt').write_text('x')
        self.assertEqual(ran(), 5)

    def test_builder_and_both_sessions_ship_the_helper(self):
        builder = (ROOT / 'scripts/build-runtime-guest').read_text()
        self.assertIn('"$stage/usr/local/bin/portwyn-steam-icons"', builder)
        self.assertIn('/usr/local/bin/portwyn-steam-icons \\', builder)
        for name in ('portwyn-desktop-session', 'labwc-autostart'):
            self.assertIn('/usr/local/bin/portwyn-steam-icons --watch',
                          (ROOT / 'guest/runtime' / name).read_text())
        self.assertIn('FallbackIconThemeName=Papirus',
                      (ROOT / 'guest/runtime/pcmanfm-qt-settings.conf').read_text())

    def test_desktop_icons_keep_clear_of_the_bar_and_dock(self):
        shipped = (ROOT / 'guest/runtime/pcmanfm-qt-settings.conf').read_text()
        margins = next(line for line in shipped.splitlines() if line.startswith('WorkAreaMargins='))
        _left, top, _right, bottom = map(int, margins.split('=')[1].split(','))
        bar = json.loads((ROOT / 'guest/runtime/labwc-waybar-top.json').read_text())['height']
        self.assertGreater(top, bar)
        self.assertGreater(bottom, 40)  # the dock's buttons and padding
        autostart = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        block = autostart[autostart.index("    sed -i 's/^FallbackIconThemeName="):autostart.index('    # Older settings files hold')]
        # BSD sed wants a suffix with -i.
        block = block.replace('sed -i ', 'sed -i.old ')
        for before, after in (('WorkAreaMargins=12, 12, 12, 12', margins),
                              ('WorkAreaMargins=0, 80, 0, 0', 'WorkAreaMargins=0, 80, 0, 0')):
            with tempfile.TemporaryDirectory() as home:
                settings = Path(home) / 'settings.conf'
                settings.write_text(f'[Desktop]\nFallbackIconThemeName=Adwaita\n{before}\n')
                subprocess.run(['/bin/sh', '-ec', f'desktop_settings="{settings}"\n{block}'], check=True)
                self.assertEqual(settings.read_text(), f'[Desktop]\nFallbackIconThemeName=Papirus\n{after}\n')

    def test_desktop_shortcuts_open_without_the_execute_question_once(self):
        self.assertIn('QuickExec=true',
                      (ROOT / 'guest/runtime/pcmanfm-qt-settings.conf').read_text())
        autostart = (ROOT / 'guest/runtime/labwc-autostart').read_text()
        start = autostart.index('    quick_exec_marker=')
        block = autostart[start:autostart.index('    fi\n', start) + len('    fi\n')]
        with tempfile.TemporaryDirectory() as home:
            settings = Path(home) / 'pcmanfm-qt/portwyn/settings.conf'
            settings.parent.mkdir(parents=True)
            settings.write_text('[Behavior]\nQuickExec=false\n')
            run = lambda: subprocess.run(
                ['/bin/sh', '-ec', f'desktop_settings="{settings}"\n{block}'],
                env={'XDG_CONFIG_HOME': home, 'PATH': '/usr/bin:/bin'}, check=True)
            run()
            self.assertIn('QuickExec=true', settings.read_text())
            # A player who turns the question back on keeps it.
            settings.write_text('[Behavior]\nQuickExec=false\n')
            run()
            self.assertIn('QuickExec=false', settings.read_text())


if __name__ == '__main__':
    unittest.main()
