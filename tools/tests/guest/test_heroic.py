"""Heroic on Portwyn: first-use install, seeded defaults, the umu adapter,
Proton builtins and the store adapter's discovery."""
import contextlib
import errno
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import socket
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest
from unittest import mock
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

ROOT = Path(__file__).resolve().parents[3]
RUNTIME = ROOT / 'guest/runtime'
HEROIC = runpy.run_path(str(RUNTIME / 'portwyn-heroic'))
PACKAGE = runpy.run_path(str(RUNTIME / 'portwyn-heroic-package'))
STORE = runpy.run_path(str(RUNTIME / 'portwyn-store-heroic'))


BLOCK = 64


def startup_js(block):
    return (b'function before() {}\n  setTimeout(async () => {\n'
            b'    const availableWine = await GlobalConfig.get().getAlternativeWine();\n'
            + block + b'  }, 2500);\n  const globalConf = GlobalConfig.get().getSettings();\n')


def make_asar(files):
    """An Electron archive: pickled JSON header, then the files, each with
    the per-block SHA-256 integrity electron/asar records."""
    tree, data = {'files': {}}, b''
    for name, body in files.items():
        node = tree
        *folders, leaf = name.split('/')
        for folder in folders:
            node = node['files'].setdefault(folder, {'files': {}})
        node['files'][leaf] = {'size': len(body), 'offset': str(len(data)), 'integrity': {
            'algorithm': 'SHA256', 'hash': hashlib.sha256(body).hexdigest(), 'blockSize': BLOCK,
            'blocks': [hashlib.sha256(body[i:i + BLOCK]).hexdigest() for i in range(0, len(body), BLOCK)]}}
        data += body
    header = json.dumps(tree).encode()
    padded = header + b'\0' * (-len(header) % 4)
    return struct.pack('<4I', 4, len(padded) + 8, len(padded) + 4, len(header)) + padded + data


def read_asar(path):
    """{name: (bytes, integrity)} for every file in an archive."""
    raw = Path(path).read_bytes()
    _, header_size, _, length = struct.unpack('<4I', raw[:16])
    files = {}

    def walk(node, prefix):
        for name, child in node['files'].items():
            if 'files' in child:
                walk(child, prefix + name + '/')
            else:
                start = 8 + header_size + int(child['offset'])
                files[prefix + name] = (raw[start:start + child['size']], child['integrity'])
    walk(json.loads(raw[16:16 + length]), '')
    return files


def heroic_asar(version, main_js=None):
    if main_js is None:
        edit = PACKAGE['STARTUP'].get(version)
        main_js = startup_js(edit[0] if edit else b'    void DXVK.getLatest();\n')
        for table in PACKAGE['ASAR_EDITS'][1:]:
            if version in table:
                main_js += table[version][0]
    return make_asar({'package.json': b'{"version": "' + version.encode() + b'"}',
                      'build/main/main.js': main_js,
                      'build/preload/index.js': b'preload();\n' * 20})


def make_deb(path, version='2.22.4', extra=(), program=b'#!/bin/sh\nexit 0\n', asar=None,
             format_version=b'2.0\n'):
    """A Debian package like Heroic's: ar with control and data.tar.xz.

    `extra` adds (name, TarInfo-type, data, linkname, mode) entries."""
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w:xz') as archive:
        def add(name, kind=tarfile.REGTYPE, payload=b'', link='', mode=0o644):
            info = tarfile.TarInfo(name)
            info.type, info.mode, info.linkname = kind, mode, link
            info.size = len(payload) if kind == tarfile.REGTYPE else 0
            archive.addfile(info, io.BytesIO(payload) if kind == tarfile.REGTYPE else None)
        for directory in ('./opt', './opt/Heroic', './opt/Heroic/resources', './usr', './usr/share'):
            add(directory, tarfile.DIRTYPE, mode=0o755)
        add('./opt/Heroic/heroic', payload=program, mode=0o755)
        add('./opt/Heroic/chrome-sandbox', payload=b'sandbox', mode=0o4755)
        add('./opt/Heroic/resources/app.asar', payload=heroic_asar(version) if asar is None else asar)
        add('./opt/Heroic/LICENSE.electron.txt', payload=b'MIT')
        add('./usr/share/doc-outside.txt', payload=b'not taken')
        for entry in extra:
            add(*entry)
    control = io.BytesIO()
    with tarfile.open(fileobj=control, mode='w:xz') as archive:
        info = tarfile.TarInfo('./control')
        body = b'Package: heroic\nVersion: ' + version.encode() + b'\n'
        info.size = len(body)
        archive.addfile(info, io.BytesIO(body))
    out = io.BytesIO()
    out.write(b'!<arch>\n')
    for name, body in ((b'debian-binary', format_version), (b'control.tar.xz', control.getvalue()),
                       (b'data.tar.xz', data.getvalue())):
        header = (name + b'/').ljust(16) + b'0'.ljust(12) + b'0'.ljust(6) + b'0'.ljust(6) + b'100644'.ljust(8)
        out.write(header + str(len(body)).encode().ljust(10) + b'`\n' + body + (b'\n' if len(body) % 2 else b''))
    Path(path).write_bytes(out.getvalue())
    digest = hashlib.sha256(out.getvalue()).hexdigest()
    return dict(schema_version=1, version=version, url='https://example.org/heroic.deb', sha256=digest,
                download_bytes=len(out.getvalue()), installed_bytes=1 << 20)


class Package(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.base = Path(self.temporary.name)
        self.root = self.base / 'var/lib/portwyn/heroic'
        self.proc = self.base / 'proc'
        self.proc.mkdir()

    def tearDown(self):
        self.temporary.cleanup()

    def test_checked_in_pin_matches_the_macs(self):
        pin = PACKAGE['read_pin'](ROOT / 'config/heroic.json')
        self.assertEqual(pin['version'], '2.22.4')
        self.assertIn('/v2.22.4/Heroic-2.22.4-linux-arm64.deb', pin['url'])
        for bad in (dict(pin, sha256='A' * 64), dict(pin, version='../x'), dict(pin, download_bytes=0),
                    dict(pin, extra=1)):
            path = self.base / 'pin.json'
            path.write_text(json.dumps(bad))
            with self.assertRaises(ValueError):
                PACKAGE['read_pin'](path)

    def test_install_extracts_only_heroic_and_switches_atomically(self):
        pin = make_deb(self.base / 'a.deb')
        program = PACKAGE['install'](self.base / 'a.deb', pin, self.root, self.proc)
        name = PACKAGE['install_name'](pin)
        self.assertEqual(program, self.root / name / 'heroic')
        self.assertEqual(os.readlink(self.root / 'current'), name)
        self.assertEqual(PACKAGE['installed'](self.root, pin), program)
        self.assertEqual(PACKAGE['current'](self.root), program)
        self.assertEqual(sorted(p.name for p in (self.root / name).iterdir()),
                         ['.portwyn-package', 'LICENSE.electron.txt', 'chrome-sandbox', 'heroic', 'resources'])
        self.assertEqual(program.stat().st_mode & 0o7777, 0o755)
        # Never setuid: Chromium uses its user-namespace sandbox.
        self.assertEqual((self.root / name / 'chrome-sandbox').stat().st_mode & 0o7777, 0o755)
        self.assertEqual((self.root / name / 'resources/app.asar').stat().st_mode & 0o7777, 0o644)

    def test_members_of_odd_length_are_followed_by_a_padding_byte(self):
        pin = make_deb(self.base / 'a.deb', format_version=b'2.0\n\n')
        program = PACKAGE['install'](self.base / 'a.deb', pin, self.root, self.proc)
        self.assertTrue(program.is_file())

    def test_an_update_installs_side_by_side_and_retires_the_old_version(self):
        old = make_deb(self.base / 'old.deb', '2.22.4')
        new = make_deb(self.base / 'new.deb', '2.23.0')
        PACKAGE['install'](self.base / 'old.deb', old, self.root, self.proc)
        old_dir = self.root / PACKAGE['install_name'](old)
        # A running old Heroic keeps its files until the next switch.
        process = self.proc / '41'
        process.mkdir()
        (process / 'exe').symlink_to(os.path.realpath(old_dir / 'heroic'))
        program = PACKAGE['install'](self.base / 'new.deb', new, self.root, self.proc)
        self.assertEqual(PACKAGE['current'](self.root), program)
        self.assertTrue(old_dir.is_dir())
        (process / 'exe').unlink()
        PACKAGE['install'](self.base / 'new.deb', new, self.root, self.proc)
        self.assertFalse(old_dir.exists())
        self.assertEqual(sorted(p.name for p in self.root.iterdir()),
                         ['.lock', '2.23.0-' + new['sha256'][:12], 'current'])

    def test_hash_mismatch_and_unsafe_packages_install_nothing(self):
        pin = make_deb(self.base / 'a.deb')
        for case, change in (
                ('hash', lambda: dict(pin, sha256='0' * 64)),
                ('size', lambda: dict(pin, download_bytes=pin['download_bytes'] + 1)),
                ('symlink', lambda: make_deb(self.base / 'a.deb', extra=[
                    ('./opt/Heroic/escape', tarfile.SYMTYPE, b'', '/etc/passwd')])),
                ('hardlink', lambda: make_deb(self.base / 'a.deb', extra=[
                    ('./opt/Heroic/hard', tarfile.LNKTYPE, b'', 'opt/Heroic/heroic')])),
                ('dotdot', lambda: make_deb(self.base / 'a.deb', extra=[
                    ('./opt/Heroic/../../escape', tarfile.REGTYPE, b'x')])),
                ('device', lambda: make_deb(self.base / 'a.deb', extra=[
                    ('./opt/Heroic/dev', tarfile.CHRTYPE, b'')])),
                ('too-large', lambda: dict(make_deb(self.base / 'a.deb'), installed_bytes=8)),
        ):
            with self.subTest(case):
                bad = change()
                with self.assertRaises(ValueError):
                    PACKAGE['install'](self.base / 'a.deb', bad, self.root, self.proc)
                self.assertIsNone(PACKAGE['current'](self.root))
                self.assertEqual([p.name for p in self.root.iterdir()], ['.lock'])
        self.assertFalse((self.base / 'escape').exists())
        link = self.base / 'link.deb'
        link.symlink_to(self.base / 'a.deb')
        with self.assertRaises(OSError):
            PACKAGE['install'](link, make_deb(self.base / 'a.deb'), self.root, self.proc)

    def test_install_turns_off_heroics_startup_downloads(self):
        pin = make_deb(self.base / 'a.deb')
        source = heroic_asar('2.22.4')
        program = PACKAGE['install'](self.base / 'a.deb', pin, self.root, self.proc)
        asar = program.parent / 'resources/app.asar'
        self.assertEqual(asar.stat().st_size, len(source))
        files = read_asar(asar)
        main_js = files['build/main/main.js'][0]
        old, new = PACKAGE['STARTUP']['2.22.4']
        self.assertNotIn(old, main_js)
        self.assertIn(new[:-1], main_js)
        before, after = PACKAGE['GOG_REINSTALL']['2.22.4']
        self.assertNotIn(before, main_js)
        self.assertIn(after[:-1], main_js)
        for table in PACKAGE['ASAR_EDITS'][2:]:
            original, patched = table['2.22.4']
            self.assertNotIn(original, main_js)
            self.assertIn(patched[:-1], main_js)
        self.assertEqual(len(main_js), len(startup_js(old)) + sum(
            len(table['2.22.4'][0]) for table in PACKAGE['ASAR_EDITS'][1:]))
        for name, (body, integrity) in files.items():
            with self.subTest(name):
                self.assertEqual(integrity['hash'], hashlib.sha256(body).hexdigest())
                self.assertEqual(integrity['blocks'], [hashlib.sha256(body[i:i + BLOCK]).hexdigest()
                                                       for i in range(0, len(body), BLOCK)])
        self.assertEqual(files['build/preload/index.js'][0], b'preload();\n' * 20)
        self.assertEqual((program.parent/'resources'/PACKAGE['GOG_SAVE_MODULE_NAME']).read_bytes(),
                         PACKAGE['GOG_SAVE_MODULE'])
        # DXVK follows the autoInstall settings (upstream PR 6065); Winetricks never.
        self.assertIn(b'autoInstallDxvk || settings.autoInstallVkd3d || settings.autoInstallDxvkNvapi', new)
        self.assertNotIn(b'Winetricks', new)
        self.assertIn(b'downloadDefaultWine', new)
        self.assertLessEqual(len(new), len(old))

    def test_only_provider_uninstall_call_sites_use_automatic_shortcut_cleanup(self):
        calls = PACKAGE['STEAM_UNINSTALL_CALLS']
        self.assertEqual(len(calls), 5)
        explicit = b'return removeNonSteamGame(game);'
        # The synthetic archive contains the exact pinned call-site anchors
        # and the unrelated explicit IPC handler. Its bytes must stay intact.
        source = heroic_asar('2.22.4')
        path = self.base / 'source.asar'
        path.write_bytes(source)
        files = read_asar(path)
        main = files['build/main/main.js'][0] + explicit
        pin = make_deb(self.base / 'shortcut.deb', asar=heroic_asar('2.22.4', main))
        program = PACKAGE['install'](self.base / 'shortcut.deb', pin, self.root, self.proc)
        adapted = read_asar(program.parent / 'resources/app.asar')['build/main/main.js'][0]
        self.assertEqual(adapted.count(explicit), 1)
        self.assertEqual(adapted.count(b'removeNonSteamGame(this,true);'), 5)
        self.assertNotIn(b'removeNonSteamGame(this);', adapted)
        for table in calls:
            before, after = table['2.22.4']
            self.assertEqual(before.count(b'removeNonSteamGame(this);'), 1)
            self.assertEqual(after.count(b'removeNonSteamGame(this,true);'), 1)
            self.assertIn(after[:-1], adapted)

    @unittest.skipUnless(shutil.which('node'), 'runs the patched shortcut function with mocks only')
    def test_automatic_shortcut_cleanup_is_nonblocking_and_preserves_explicit_paths(self):
        original, patched = PACKAGE['STEAM_UNINSTALL_GUARD']['2.22.4']
        # Exercise the actual adapted function with no filesystem, network,
        # Steam, Electron, or account dependencies. The explicit-path stub
        # deliberately never invokes Heroic's live debugging helper.
        mock_script = r"""
const assert=require("node:assert/strict");
let state, calls;
const game={getGameInfo:()=>({title:"Test game",app_name:"fixture",runner:"gog"})};
const getSteamPath=async()=>"/mock/steam";
const path={join:(...parts)=>parts.join("/")};
const LogPrefix={Shortcuts:"shortcuts"};
const instance={t:(_,options)=>options.defaultValue};
const isSteamRunning=()=>state.running;
const isSteamClientApiAvailable=async()=>{calls.push("api-probe");return state.api;};
const removeNonSteamGameViaSteamClient=async()=>{calls.push("api-remove");return true;};
const showSteamRunningError=()=>calls.push("explicit-error-stub");
const notify=({title,body})=>{
  calls.push("optional-note");
  assert.equal(title,"Steam shortcut may remain");
  assert.match(body,/If you added this game to Steam/);
  if(state.notifyError)throw Error("notifications disabled");
};
const checkSteamUserDataDir=()=>{calls.push("userdata");return {folders:["mock-user"]};};
const gracefulFs={existsSync:()=>state.exists};
const readShortcutFile=()=>{calls.push("read-vdf");return {shortcuts:state.entries};};
const checkIfShortcutObjectIsValid=()=>({success:!state.corrupt,errors:["fixture corrupt"]});
const checkIfAlreadyAdded=(content,info)=>content.shortcuts.findIndex(
  e=>e.heroicId===info.app_name&&e.runner===info.runner);
const writeShortcutFile=(_,content)=>{calls.push("write-vdf");state.entries=content.shortcuts;};
const removeImagesFromSteam=()=>calls.push("remove-images");
const removeSteamShortcutWrapper=()=>calls.push("remove-wrapper");
const gridAppIDsFromShortAppId=()=>({});
const getAppName=e=>e.AppName;
const notifyFrontend=()=>calls.push("upstream-notification");
const logInfo=()=>{},logWarning=()=>{},logError=()=>{};
const foreign={AppName:"Test game",Exe:"other-tool",appid:1};
const heroic={AppName:"Test game",Exe:"heroic",appid:2,heroicId:"fixture",runner:"gog"};
const wrongRunner={...heroic,appid:3,runner:"legendary"};
function reset(opts={}) {
  state={running:true,api:false,exists:true,corrupt:false,entries:[foreign,heroic,wrongRunner],...opts};
  calls=[];
}
"""
        checks = r"""
(async()=>{
  // No discovery or mutation whether the shortcut actually exists or not,
  // even if the hypothetical live API is already available.
  for(const opts of [{},{entries:[]},{api:true},{notifyError:true}]){
    reset(opts);const before=JSON.stringify(state.entries);
    assert.equal(await removeNonSteamGame(game,true),false);
    assert.deepEqual(calls,["optional-note"]);
    assert.equal(JSON.stringify(state.entries),before);
  }
  // The stopped-client path is unchanged: only a matching Heroic entry
  // is removed, not another tool's same-title shortcut or another runner.
  reset({running:false});
  assert.equal(await removeNonSteamGame(game,true),true);
  assert.deepEqual(state.entries,[foreign,wrongRunner]);
  assert.deepEqual(calls,["userdata","read-vdf","write-vdf","remove-images","remove-wrapper","upstream-notification"]);
  reset({running:false,entries:[foreign,wrongRunner]});
  assert.equal(await removeNonSteamGame(game,true),true);
  assert.deepEqual(calls,["userdata","read-vdf"]);
  assert.deepEqual(state.entries,[foreign,wrongRunner]);
  reset({running:false,exists:false});
  assert.equal(await removeNonSteamGame(game,true),true);
  assert.deepEqual(calls,["userdata"]);
  reset({running:false,corrupt:true});
  assert.equal(await removeNonSteamGame(game,true),false);
  assert.deepEqual(calls,["userdata","read-vdf","upstream-notification"]);
  // Explicit UI requests take precisely the old route; both calls below
  // are mocks, never a real CEF probe or settings mutation.
  reset();
  assert.equal(await removeNonSteamGame(game),false);
  assert.deepEqual(calls,["api-probe","explicit-error-stub"]);
  reset({api:true});
  assert.equal(await removeNonSteamGame(game),true);
  assert.deepEqual(calls,["api-probe","api-remove"]);
})().catch(e=>{console.error(e);process.exitCode=1;});
"""
        subprocess.run(['node', '-e', mock_script + patched.decode() + checks], check=True)
        self.assertLessEqual(len(patched), len(original))

    def test_runtime_refresh_replaces_the_old_edit_of_the_same_package(self):
        pin = make_deb(self.base / 'a.deb')
        previous = self.root / ('2.22.4-' + pin['sha256'][:12])
        previous.mkdir(parents=True)
        (previous / 'heroic').touch()
        (previous / PACKAGE['MARKER']).write_text(pin['sha256'])
        (self.root / 'current').symlink_to(previous.name)
        self.assertIsNone(PACKAGE['installed'](self.root, pin))
        program = PACKAGE['install'](self.base / 'a.deb', pin, self.root, self.proc)
        self.assertEqual(PACKAGE['current'](self.root), program)
        self.assertFalse(previous.exists())

    @unittest.skipUnless(shutil.which('node'), 'runs the actual Heroic setup decision')
    def test_only_a_bare_gog_scummvm_reinstall_repeats_setup(self):
        script = PACKAGE['GOG_REINSTALL']['2.22.4'][1].decode()
        prefix, game = self.base / 'prefix', self.base / 'game'
        (game / 'scummvm').mkdir(parents=True)
        (game / 'scummvm/scummvm.exe').touch()
        marker = prefix / 'installed_games'

        def setup(store='gog'):
            return subprocess.check_output(['node', '-e', '''
                const fs=require('fs'), gracefulFs=fs, path=require('path');
                const gameSettings={winePrefix:process.argv[1]};
                const gameInfo={app_name:"123",runner:process.argv[3],install:{install_path:process.argv[2]}};
            ''' + script + 'console.log(hasUpdated);', str(prefix), str(game), store], text=True).strip()

        self.assertEqual(setup(), 'true')
        self.assertEqual(setup(), 'false')
        marker.write_text('["999","123"]')
        (game / 'goggame-123.script').touch()
        self.assertEqual(setup('legendary'), 'false')
        self.assertEqual(setup(), 'true')
        (game / 'beneath.INI').touch()
        self.assertEqual(setup(), 'false')
        self.assertEqual(marker.read_text(), '["999","123"]')

    def make_gog_game(self, appid='876', build='123456789012345678', client='987654321012345678'):
        game,prefix,cache=self.base.resolve()/'gog-game',self.base.resolve()/'gog-prefix',self.base.resolve()/'provider'
        game.mkdir(); prefix.mkdir()
        (game/f'goggame-{appid}.info').write_text(json.dumps(
            {'gameId':appid,'buildId':build,'clientId':client}))
        record={'id':appid,'build':build,'client':client,'platform':'windows',
                'game':str(game),'prefix':str(prefix)}
        return game,prefix,cache,record

    def test_gog_metadata_cache_uses_the_players_home(self):
        home = self.base.resolve() / 'player'
        home.mkdir(mode=0o700)
        with mock.patch.object(Path, 'home', return_value=home):
            fd = PACKAGE['_gog_cache_dir'](create=True)
        try:
            expected = home / '.cache' / 'portwyn' / 'gog-save-locations'
            self.assertTrue(expected.is_dir())
            self.assertEqual(os.fstat(fd).st_ino, expected.stat().st_ino)
        finally:
            os.close(fd)

    def test_generic_declared_cloud_and_publisher_paths_round_trip(self):
        game,prefix,cache,record=self.make_gog_game()
        module=PACKAGE
        (game/'goggame-876.script').write_text(json.dumps({'actions':[{'install':
            {'action':'savePath','arguments':{'type':'folder','savePath':r'{app}\second'}}}]}))
        (game/'SaVeS').mkdir(); (game/'SaVeS/slot1').write_bytes(b'first')
        (game/'second').mkdir(); (game/'second/slot2').write_bytes(b'second')
        (game/'data.bin').write_bytes(b'game asset')
        meta=dict(record,enabled=True,locations=[{'name':'saves','location':'<?INSTALL?>/saves'}])
        self.assertEqual(module['gog_cache'](meta,cache),'cached')
        self.assertEqual(module['gog_saves']('gog-preserve',record,cache),'preserved')
        vault=prefix/'.portwyn-gog-876-recovery'
        self.assertEqual((vault/'0/slot1').read_bytes(),b'first')
        self.assertEqual((vault/'1/slot2').read_bytes(),b'second')
        self.assertFalse((game/'SaVeS').exists()); self.assertFalse((game/'second').exists())
        self.assertEqual((game/'data.bin').read_bytes(),b'game asset')
        (game/'saves').mkdir(); (game/'second').mkdir()
        (game/'second/new').write_bytes(b'keep me')
        with self.assertRaisesRegex(ValueError,'new local saves'):
            module['gog_saves']('gog-restore',record,cache)
        self.assertEqual((vault/'0/slot1').read_bytes(),b'first')
        self.assertEqual((game/'second/new').read_bytes(),b'keep me')
        (game/'second/new').unlink()
        self.assertEqual(module['gog_saves']('gog-restore',record,cache),'restored')
        self.assertEqual((game/'saves/slot1').read_bytes(),b'first')
        self.assertEqual((game/'second/slot2').read_bytes(),b'second')
        self.assertFalse(vault.exists())

    def test_provider_cache_is_exact_build_bound_and_unknown_does_not_move(self):
        game,prefix,cache,record=self.make_gog_game()
        (game/'saves').mkdir(); user=game/'saves/user'; user.write_bytes(b'user')
        module=PACKAGE
        self.assertEqual(module['gog_saves']('gog-preserve',record,cache),'unknown')
        self.assertEqual(user.read_bytes(),b'user')
        meta=dict(record,enabled=True,locations=[{'location':'<?INSTALL?>/saves'}])
        with self.assertRaisesRegex(ValueError,'client'):
            module['gog_cache'](dict(meta,client='42'),cache)
        module['gog_cache'](meta,cache)
        with self.assertRaises(ValueError):
            module['gog_cache'](dict(meta,locations=[{'location':'<?INSTALL?>/../outside'}]),cache)
        # A different build cannot use cached locations from the previous one.
        changed=dict(record,build='42')
        (game/'goggame-876.info').write_text(json.dumps(
            {'gameId':'876','buildId':'42','clientId':record['client']}))
        self.assertEqual(module['gog_saves']('gog-preserve',changed,cache),'unknown')
        self.assertEqual(user.read_bytes(),b'user')
        # A deliberate directory selection is accepted without cloud metadata.
        self.assertEqual(module['gog_saves']('gog-preserve',dict(changed,selected=[str(game/'saves')]),cache),
                         'preserved')
        self.assertEqual(module['gog_saves']('gog-restore',changed,cache),'restored')
        self.assertEqual(user.read_bytes(),b'user')

    def test_generic_transaction_faults_and_symlinks_never_delete(self):
        game,prefix,cache,record=self.make_gog_game()
        (game/'save1').mkdir(); (game/'save2').mkdir()
        (game/'save1/a').write_bytes(b'a'); (game/'save2/b').write_bytes(b'b')
        meta=dict(record,enabled=True,locations=[{'location':'<?INSTALL?>/save1'},
                                                 {'location':'<?INSTALL?>/save2'}])
        PACKAGE['gog_cache'](meta,cache)
        original_move=PACKAGE['_gog_move']
        def broken(src,srcname,dst,dstname):
            if srcname=='save2': raise OSError(errno.ENOSPC,'test full')
            original_move(src,srcname,dst,dstname)
        with mock.patch.dict(PACKAGE['gog_saves'].__globals__,_gog_move=broken):
            with self.assertRaises(OSError):
                PACKAGE['gog_saves']('gog-preserve',record,cache)
        self.assertEqual((prefix/'.portwyn-gog-876-recovery/0/a').read_bytes(),b'a')
        self.assertEqual((game/'save2/b').read_bytes(),b'b')
        self.assertEqual(PACKAGE['gog_saves']('gog-restore',record,cache),'restored')
        (game/'save1/a').unlink()
        target=self.base.resolve()/'untouched'; target.write_bytes(b'keep')
        (game/'save1/a').symlink_to(target)
        with self.assertRaises(ValueError):
            PACKAGE['gog_saves']('gog-preserve',record,cache)
        self.assertEqual(target.read_bytes(),b'keep')
        self.assertEqual((game/'save2/b').read_bytes(),b'b')

    def test_offline_scummvm_filetask_explicit_target_without_title_exception(self):
        game,prefix,cache,record=self.make_gog_game()
        metadata={'gameId':record['id'],'buildId':record['build'],'clientId':record['client'],
                  'playTasks':[{'type':'FileTask','isPrimary':True,'category':'game',
                      'path':r'ScummVM\scummvm.exe','arguments':r'-c "..\beneath.ini" beneath',
                      'workingDir':'ScummVM'}]}
        (game/'goggame-876.info').write_text(json.dumps(metadata))
        (game/'scummvm').mkdir();(game/'scummvm/scummvm.exe').touch()
        (game/'beneath.ini').write_text('[scummvm]\nsavepath=/outside\n[beneath]\nsavepath='+
                                        str(game)+r'\saves'+'\n')
        (game/'saves').mkdir();(game/'saves/SKY-VM.SAV').write_bytes(b'raw slot')
        self.assertFalse(cache.exists())
        self.assertEqual(PACKAGE['gog_saves']('gog-preserve',record,cache),'preserved')
        self.assertEqual((prefix/'.portwyn-gog-876-recovery/0/SKY-VM.SAV').read_bytes(),b'raw slot')
        self.assertEqual(PACKAGE['gog_saves']('gog-restore',record,cache),'restored')
        self.assertEqual((game/'saves/SKY-VM.SAV').read_bytes(),b'raw slot')

    def test_offline_scummvm_ambiguous_or_unsafe_metadata_is_unknown(self):
        game,prefix,cache,record=self.make_gog_game()
        task={'type':'FileTask','isPrimary':True,'category':'game','path':r'ScummVM\scummvm.exe',
              'arguments':r'-c "..\beneath.ini" beneath','workingDir':'ScummVM'}
        info={'gameId':record['id'],'buildId':record['build'],'clientId':record['client'],'playTasks':[task]}
        (game/'scummvm').mkdir();(game/'scummvm/scummvm.exe').touch()
        (game/'saves').mkdir(); data=game/'saves/slot';data.write_bytes(b'untouched')
        ini=self.base.resolve()/'outside.ini';ini.write_text('[beneath]\nsavepath='+str(game/'saves')+'\n')
        for arguments in (r'-c "..\..\outside.ini" beneath',r'-c "..\beneath.ini" beneath --extra',
                          r'-c "..\beneath.ini" missing'):
            task['arguments']=arguments
            (game/'goggame-876.info').write_text(json.dumps(info))
            self.assertEqual(PACKAGE['gog_saves']('gog-preserve',record,cache),'unknown')
        task['arguments']=r'-c "..\beneath.ini" beneath'
        (game/'goggame-876.info').write_text(json.dumps(info))
        (game/'beneath.ini').symlink_to(ini)
        self.assertEqual(PACKAGE['gog_saves']('gog-preserve',record,cache),'unknown')
        self.assertEqual(data.read_bytes(),b'untouched')

    def test_generic_selected_paths_refuse_escape_and_no_root_transactions(self):
        game,prefix,cache,record=self.make_gog_game()
        outside=self.base.resolve()/'outside'; outside.mkdir()
        (outside/'file').write_bytes(b'untouched')
        (game/'save').mkdir(); (game/'save/file').write_bytes(b'inside')
        for selected in ([str(game)],[str(outside)],[str(game/'..'/'outside')]):
            with self.assertRaises(ValueError):
                PACKAGE['gog_saves']('gog-preserve',dict(record,selected=selected),cache)
        (game/'link').symlink_to(outside,target_is_directory=True)
        with self.assertRaises(OSError):
            PACKAGE['gog_saves']('gog-preserve',dict(record,selected=[str(game/'link')]),cache)
        with mock.patch('os.getuid',return_value=0):
            self.assertEqual(PACKAGE['main'](['x','gog-preserve',json.dumps(record)]),2)
        self.assertEqual((outside/'file').read_bytes(),b'untouched')
        self.assertEqual((game/'save/file').read_bytes(),b'inside')

    @unittest.skipUnless(shutil.which('node'), 'runs the actual pinned ASAR cache hook')
    def test_gog_cache_reuses_normal_metadata_response_and_no_extra_request(self):
        module=self.base/PACKAGE['GOG_SAVE_MODULE_NAME']
        module.write_bytes(PACKAGE['GOG_SAVE_MODULE'])
        _,cache_hook=PACKAGE['GOG_SAVE_CACHE']['2.22.4']
        fixture=r"""
        const cp=require("node:child_process"), captured=[];
        process.resourcesPath=process.argv[1]; process.env.HOME=process.argv[1];
        cp.execFile=(cmd,args,opts,callback)=>{captured.push([args[0],JSON.parse(args[1])]);callback(null,"cached","");};
        const path$1=require("path"), gogdlConfigPath="/metadata";
        const gracefulFs={existsSync:()=>false};
        const logWarning=()=>{},logError=()=>{},LogPrefix={Gog:"gog"};
        let calls=0, enabled=true, external=false;
        const axiosClient={get:async url=>{
          calls++;
          if(!url.includes("/999?"))throw Error("wrong client");
          return {data:{content:{Windows:{cloudStorage:{enabled,locations:[{name:"saves",location:external?"<?DOCUMENTS?>/other":"<?INSTALL?>/saves"}]}}}}};
        }};
        class GOG {
          readInfoFile(){return {clientId:"999"}}
        """+cache_hook.decode()+r"""
        }
        (async()=>{
          const g=new GOG(), install={platform:"windows",buildId:"123456789012345678",install_path:"/game"};
          const first=await g.getSaveSyncLocation("876",install);
          await g.getSaveSyncLocation("876",install);
          enabled=false;
          const third=await g.getSaveSyncLocation("876",install);
          enabled=true; external=true;
          const fourth=await g.getSaveSyncLocation("877",install);
          console.log(JSON.stringify({calls,captured,first,fourth,disabled:third===undefined}));
        })().catch(error=>{console.error(error);process.exitCode=1});
        """
        receipt=json.loads(subprocess.check_output(['node','-e',fixture,str(self.base)],text=True))
        self.assertEqual(receipt['calls'],4) # exactly the four ordinary calls
        self.assertEqual(receipt['first'],[{'name':'saves','location':'<?INSTALL?>/saves'}])
        self.assertTrue(receipt['disabled'])
        self.assertEqual(receipt['fourth'],[{'name':'saves','location':'<?DOCUMENTS?>/other'}])
        self.assertEqual(len(receipt['captured']),2) # identical response skipped
        commands=[item[0] for item in receipt['captured']]
        self.assertEqual(commands,['gog-cache','gog-cache'])
        for _,record in receipt['captured']:
            self.assertEqual((record['id'],record['build'],record['client'],record['platform']),
                             ('876','123456789012345678','999','windows'))
        self.assertFalse(receipt['captured'][1][1]['enabled'])

    @unittest.skipUnless(shutil.which('node'), 'runs the actual pinned ASAR hooks')
    def test_gog_save_hooks_use_module_and_warn_for_unknown(self):
        module=self.base/PACKAGE['GOG_SAVE_MODULE_NAME']
        module.write_bytes(PACKAGE['GOG_SAVE_MODULE'])
        _,uninstall=PACKAGE['GOG_SAVE_PRESERVE']['2.22.4']
        _,restore=PACKAGE['GOG_SAVE_RESTORE']['2.22.4']
        fixture=r"""
        const child=require("node:child_process"), events=[];
        const mode=process.argv[1], id=process.argv[2], result=process.argv[3];
        process.resourcesPath=process.argv[4];
        child.execFile=(cmd,args,opts,callback)=>{
          const rec=JSON.parse(args[1]);
          events.push(args[0]);
          if(result==="fail")callback(Error("refused"),"","refused");
          else if(result==="unknown"&&args[0]==="gog-preserve"&&!rec.selected)
            callback(null,"PORTWYN_HEROIC_GOG_SAVES:unknown","");
          else callback(null,"PORTWYN_HEROIC_GOG_SAVES:preserved","");
        };
        const Module=require("module"), load=Module._load;
        Module._load=function(name,...args){
          if(name==="electron")return {dialog:{
            showMessageBox:async()=>{events.push("prompt");return {response:mode==="choose"?1:mode==="allow"?2:0}},
            showOpenDialog:async()=>({canceled:false,filePaths:["/game/saves"]})
          }};
          return load.call(this,name,...args);
        };
        const path=require("path"), fs=require("fs"), isWindows=false;
        const actualExists=fs.existsSync;
        fs.existsSync=(p)=>String(p).includes("-recovery")||actualExists(p);
        const gracefulFs={existsSync:()=>true,mkdirSync:()=>{}};
        const LogPrefix={Gog:"gog",Backend:"backend"},logInfo=()=>{},logError=()=>{};
        const getWinePath=async()=>"/z",runWineCommand=async()=>events.push("vendor-uninstall");
        const spawnAsync=async()=>{};
        const setup$1=async()=>events.push("vendor-setup"), sendFrontendMessage=()=>{};
        const setup=async()=>{},legendarySetup=async()=>{},installFixes=async()=>{};
        const gameSettings={winePrefix:"/prefix",wineVersion:{type:"proton"}},logWriter={};
        const experimentalFeatures={cometSupport:false},hasUpdated=true;
        const gameInfo={runner:"gog",app_name:id,install:{install_path:"/game",platform:"windows",buildId:"123"}};
        async function go(){
          const array=[{platform:"windows",appName:id,install_path:"/game",buildId:"123"}],index=0;
          const shouldRemovePrefix=mode==="erase";
          try{
            await(async function(){
        """+uninstall.decode()+r"""
              events.push("delete-install");
            }).call({id,getSettings:async()=>gameSettings});
          }catch(err){events.push("aborted");}
          await(async function(){
        """+restore.decode()+r"""
          })();
          console.log(events.join(","));
        }
        go().catch(error=>{console.log(String(error));process.exitCode=1});
        """
        def run(mode='keep',title='876',result='ok'):
            return subprocess.check_output(['node','-e',fixture,mode,title,result,str(self.base)],text=True).strip()
        self.assertEqual(run(),'gog-preserve,vendor-uninstall,delete-install,vendor-setup,gog-restore')
        self.assertEqual(run('erase'),'delete-install,vendor-setup,gog-restore')
        self.assertEqual(run(result='fail'),'gog-preserve,aborted,vendor-setup,gog-restore')
        self.assertEqual(run(result='unknown'),'gog-preserve,prompt,aborted,vendor-setup,gog-restore')
        self.assertEqual(run('choose',result='unknown'),
                         'gog-preserve,prompt,gog-preserve,vendor-uninstall,delete-install,vendor-setup,gog-restore')
        self.assertEqual(run('allow',result='unknown'),
                         'gog-preserve,prompt,vendor-uninstall,delete-install,vendor-setup,gog-restore')

    def test_a_changed_heroic_installs_nothing_and_unedited_versions_are_kept(self):
        for case, asar in (
                ('no startup code', heroic_asar('2.22.4', main_js=b'console.log(1);\n')),
                ('no GOG code', heroic_asar('2.22.4', main_js=startup_js(PACKAGE['STARTUP']['2.22.4'][0]))),
                ('twice', heroic_asar('2.22.4', main_js=startup_js(PACKAGE['STARTUP']['2.22.4'][0] * 2))),
                ('not an archive', b'2.22.4'),
        ):
            with self.subTest(case):
                pin = make_deb(self.base / 'a.deb', asar=asar)
                with self.assertRaises(ValueError):
                    PACKAGE['install'](self.base / 'a.deb', pin, self.root, self.proc)
                self.assertEqual([p.name for p in self.root.iterdir()], ['.lock'])
        pin = make_deb(self.base / 'b.deb', '2.23.0')
        program = PACKAGE['install'](self.base / 'b.deb', pin, self.root, self.proc)
        self.assertEqual((program.parent / 'resources/app.asar').read_bytes(), heroic_asar('2.23.0'))

    def test_requests_and_statuses_are_bound_to_their_nonce(self):
        control, settings = self.base / 'control', self.base / 'settings'
        control.mkdir()
        settings.mkdir()
        nonce = PACKAGE['request'](control)
        self.assertEqual((control / 'heroic-request').read_text(), nonce + '\n')
        self.assertIsNone(PACKAGE['read_status'](nonce, settings))
        for line, expected in ((f'{nonce} downloading 50 100', ('downloading', 50, 100)),
                               (f'{nonce} ready', ('ready', 0, 0)), (f'{nonce} offline', ('offline', 0, 0)),
                               (f'{"0" * 32} ready', None), (f'{nonce} downloading x 100', None),
                               (f'{nonce} downloading 1 0', None), (f'{nonce} hacked', None)):
            (settings / 'status').write_text(line + '\n')
            self.assertEqual(PACKAGE['read_status'](nonce, settings), expected, line)

    def test_root_service_installs_only_what_the_mac_published_and_follows_removal(self):
        settings = self.base / 'shared/PortwynSettings/heroic'
        settings.mkdir(parents=True)
        pin = make_deb(settings / 'pending.deb')
        paths = dict(settings=settings, root=self.root, shared=self.base / 'shared', proc=self.proc)
        with mock.patch('os.path.ismount', return_value=False):
            self.assertEqual(PACKAGE['install_published'](pin, **paths), 'failed')
            self.assertEqual(PACKAGE['sync'](pin, **paths), 'unknown')
        with mock.patch('os.path.ismount', return_value=True):
            self.assertEqual(PACKAGE['install_published'](pin, **paths), 'missing')
            (settings / 'pending.deb').rename(settings / (pin['sha256'] + '.deb'))
            self.assertEqual(PACKAGE['sync'](pin, **paths), 'ready')
            self.assertEqual(PACKAGE['sync'](pin, **paths), 'kept')
            self.assertEqual(PACKAGE['install_published'](pin, **paths), 'ready')
            (settings / (pin['sha256'] + '.deb')).unlink()
            self.assertEqual(PACKAGE['sync'](pin, **paths), 'removed')
            self.assertIsNone(PACKAGE['current'](self.root))
            self.assertEqual(PACKAGE['sync'](pin, **paths), 'absent')


class FakeUI:
    def __init__(self):
        self.shown, self.failed = [], []

    def show(self, text):
        self.shown.append(text)

    def fail(self, text):
        self.failed.append(text)


class FirstUse(unittest.TestCase):
    """portwyn-heroic start: the dock's first click."""
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.base = Path(self.temporary.name)
        self.settings = self.base / 'settings'
        self.control = self.base / 'control'
        self.root = self.base / 'root'
        for path in (self.settings, self.control):
            path.mkdir()
        self.pin = make_deb(self.base / 'source.deb')
        # Keep the tiny ASAR fixture below 1% while retaining the separate
        # extraction progress fixtures' exact 1 MiB limit.
        self.pin['installed_bytes'] = 100 * (len(heroic_asar('2.22.4')) + 4096)

    def tearDown(self):
        self.temporary.cleanup()

    def publish(self):
        (self.base / 'source.deb').replace(self.settings / (self.pin['sha256'] + '.deb'))

    def service(self, progress=None):
        try:
            PACKAGE['install'](self.settings / (self.pin['sha256'] + '.deb'), self.pin, self.root, self.base,
                               progress=progress)
        except (OSError, ValueError):
            return 'failed'
        return 'ready'

    def prepare(self, ui, statuses=(), **options):
        replies = iter(statuses)

        def mac(_seconds):
            # The Mac answers the guest's request one status at a time.
            line = next(replies, None)
            if line is None:
                return
            nonce = (self.control / 'heroic-request').read_text().strip()
            if line == 'publish':
                self.publish()
                line = 'ready'
            (self.settings / 'status').write_text(f'{nonce} {line}\n')
        clock = iter(range(0, 100000, 10))
        return HEROIC['prepare'](str(self.base / 'home'), ui, pkg=PACKAGE, settings=self.settings,
                                 control=self.control, root=self.root, service=self.service, pin=self.pin,
                                 clock=lambda: next(clock), sleep=mac, **options)

    def test_first_click_downloads_installs_and_opens_heroic(self):
        ui = FakeUI()
        program = self.prepare(ui, ['downloading 0 100', 'downloading 50 100', 'publish'])
        self.assertEqual(program, self.root / PACKAGE['install_name'](self.pin) / 'heroic')
        # The tiny package here never reaches 1% of the limit.
        self.assertEqual(ui.shown[0], 'Getting Heroic ready… 0%')
        self.assertIn('Getting Heroic ready… 50%', ui.shown)
        self.assertEqual(ui.shown[-1], 'Installing Heroic… 0%')
        self.assertEqual(ui.failed, [])
        # Installed: the next click shows nothing and asks nothing.
        (self.control / 'heroic-request').unlink()
        again = FakeUI()
        self.assertEqual(self.prepare(again), program)
        self.assertEqual((again.shown, again.failed), ([], []))
        self.assertFalse((self.control / 'heroic-request').exists())

    def test_offline_says_heroic_needs_the_internet_the_first_time(self):
        ui = FakeUI()
        self.assertIsNone(self.prepare(ui, ['downloading 0 100', 'offline']))
        self.assertEqual(ui.failed, ['Heroic needs an internet connection the first time.'])
        self.assertIsNone(PACKAGE['current'](self.root))

    def test_failures_and_a_silent_mac_say_try_again_later(self):
        for statuses in (['failed'], []):
            with self.subTest(statuses=statuses):
                ui = FakeUI()
                self.assertIsNone(self.prepare(ui, statuses))
                self.assertEqual(ui.failed, ['Heroic couldn’t be downloaded. Try again later.'])

    def test_a_frozen_percentage_times_out_and_closing_cancels(self):
        # The status file stops changing at 40%: the wait must still end.
        ui = FakeUI()
        self.assertIsNone(self.prepare(ui, ['downloading 40 100'], stall=100))
        self.assertEqual(ui.failed, ['Heroic couldn’t be downloaded. Try again later.'])
        cancelled = FakeUI()
        cancelled.cancelled = True
        (self.control / 'heroic-request').unlink(missing_ok=True)
        self.assertIsNone(self.prepare(cancelled, ['downloading 0 100']))
        self.assertEqual(cancelled.failed, [])

    def test_a_published_package_installs_without_a_request(self):
        self.publish()
        ui = FakeUI()
        self.assertIsNotNone(self.prepare(ui))
        self.assertEqual(ui.shown, ['Installing Heroic… 0%'])
        self.assertFalse((self.control / 'heroic-request').exists())

    def test_a_request_during_the_boot_sync_waits_for_it(self):
        address = self.base / 'sock'
        replies = []
        asking = threading.Thread(target=lambda: replies.append(PACKAGE['ask_install'](address, 5)), daemon=True)

        def sync(_pin):
            asking.start()
            asking.join(0.3)
            self.assertTrue(asking.is_alive())
            return 'updated'

        class Done(BaseException):
            pass

        def install(connection, _pin):
            connection.recv(16)
            connection.sendall(b'ready\n')
            connection.close()
            raise Done

        listen = PACKAGE['listen']
        account = mock.Mock(pw_gid=os.getgid())
        with mock.patch.dict(PACKAGE['main'].__globals__, sync=sync, serve_install=install, ROOT=self.root,
                             read_pin=lambda: self.pin, listen=lambda: listen(address)), \
                mock.patch('os.getuid', return_value=0), mock.patch('os.chown'), \
                mock.patch('pwd.getpwnam', return_value=account), \
                contextlib.redirect_stderr(io.StringIO()), self.assertRaises(Done):
            PACKAGE['main'](['x', 'serve'])
        asking.join(5)
        self.assertEqual(replies, ['ready'])

    def test_install_progress_tracks_file_data_and_keeps_the_legacy_reply(self):
        self.pin = make_deb(self.base / 'source.deb', program=b'x' * (1 << 18))
        self.publish()
        address = self.base / 'sock'
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server:
            server.bind(str(address))
            server.listen(1)
            server.settimeout(4)

            def serve():
                for _ in range(2):
                    connection, _ = server.accept()
                    with connection:
                        PACKAGE['serve_install'](connection, self.pin, root=self.root,
                                                 settings=self.settings, proc=self.base)

            with mock.patch('os.path.ismount', return_value=True):
                worker = threading.Thread(target=serve, daemon=True)
                worker.start()
                values = []
                self.assertEqual(PACKAGE['ask_install'](address, 5, values.append), 'ready')
                self.assertEqual(PACKAGE['ask_install'](address, 5), 'ready')
                worker.join(5)
                self.assertFalse(worker.is_alive())
        self.assertEqual(values, sorted(set(values)))
        self.assertEqual(values[0], 25)
        self.assertLess(values[-1], 100)

    def test_closing_the_window_during_extraction_cancels_the_launch(self):
        self.pin = make_deb(self.base / 'source.deb', program=b'x' * (1 << 18))
        self.publish()
        ui = FakeUI()

        def update(text):
            if text == 'Installing Heroic… 25%':
                ui.cancelled = True

        ui.show = update
        self.assertIsNone(self.prepare(ui))
        self.assertIsNotNone(PACKAGE['installed'](self.root, self.pin))
        self.assertEqual(ui.failed, [])

    def test_a_second_click_while_getting_ready_does_nothing(self):
        import fcntl
        state = self.base / 'home/.local/share/portwyn'
        state.mkdir(parents=True)
        with open(state / '.heroic-prepare', 'a') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            ui = FakeUI()
            self.assertIsNone(self.prepare(ui, ['publish']))
            self.assertEqual((ui.shown, ui.failed), ([], []))

    def test_an_installed_older_version_plays_while_the_update_downloads(self):
        old = make_deb(self.base / 'old.deb', '2.22.3')
        older = PACKAGE['install'](self.base / 'old.deb', old, self.root, self.base)
        ui = FakeUI()
        self.assertEqual(self.prepare(ui), older)
        self.assertEqual((ui.shown, ui.failed), ([], []))
        self.assertTrue((self.control / 'heroic-request').exists())

    def test_start_runs_the_prepared_program_or_nothing(self):
        with mock.patch('os.execve') as execve:
            self.assertEqual(HEROIC['start']([], dict(HOME=str(self.base)), ready=lambda: None), 1)
        execve.assert_not_called()
        with mock.patch('os.execve') as execve:
            HEROIC['start']([], dict(HOME=str(self.base)), ready=lambda: Path('/x/heroic'))
        # Electron's Wayland app_id, so the dock groups Heroic under its pin.
        self.assertEqual(execve.call_args.args[2]['CHROME_DESKTOP'], 'heroic.desktop')


class Seeding(unittest.TestCase):
    def test_fresh_config_gets_portwyn_proton_and_privacy_defaults(self):
        with tempfile.TemporaryDirectory() as home:
            self.assertTrue(HEROIC['seed'](home))
            config = json.loads((Path(home) / '.config/heroic/config.json').read_text())
            settings = config['defaultSettings']
            self.assertEqual(config['version'], 'v0')
            entry = Path(home) / '.config/heroic/tools/proton/Portwyn Proton'
            self.assertEqual(settings['wineVersion'], {
                'bin': str(entry / 'proton'), 'name': 'Portwyn Proton', 'type': 'proton'})
            self.assertEqual(os.readlink(entry), '/opt/portwyn/steam-compat')
            for key in ('checkForUpdatesOnStartup', 'analyticsOptIn', 'autoInstallDxvk', 'autoInstallVkd3d',
                        'autoInstallDxvkNvapi', 'eacRuntime', 'battlEyeRuntime', 'showValveProton',
                        'downloadProtonToSteam'):
                self.assertIs(settings[key], False, key)
            self.assertIs(settings['hideChangelogsOnStartup'], True)
            self.assertEqual(settings['defaultWinePrefixDir'], str(Path(home) / 'Games/Heroic/Prefixes'))
            self.assertTrue((Path(home) / 'Games/Heroic').is_dir())
            # Heroic would rename a listed custom path; umu can't be turned off globally.
            self.assertNotIn('customWinePaths', settings)
            self.assertNotIn('disableUMU', settings)
            self.assertFalse(HEROIC['seed'](home))

    def test_heroic_lists_portwyn_proton_as_the_seeded_choice(self):
        # getLinuxWineSet (utils/compatibility_layers.ts) lists every folder
        # in tools/proton holding a `proton` as {bin, name: folder, type}; the
        # settings page matches the choice by bin and takes the listed name.
        with tempfile.TemporaryDirectory() as home:
            HEROIC['seed'](home)
            tools = Path(home) / '.config/heroic/tools/proton'
            listed = [{'bin': str(tools / name / 'proton'), 'name': name, 'type': 'proton'}
                      for name in os.listdir(tools)]
            config = json.loads((Path(home) / '.config/heroic/config.json').read_text())
            self.assertEqual(listed, [config['defaultSettings']['wineVersion']])

    def test_portwyn_proton_comes_back_but_a_players_folder_of_that_name_stays(self):
        with tempfile.TemporaryDirectory() as home:
            entry = Path(home) / '.config/heroic/tools/proton/Portwyn Proton'
            HEROIC['seed'](home)
            entry.unlink()
            self.assertFalse(HEROIC['seed'](home))
            self.assertEqual(os.readlink(entry), '/opt/portwyn/steam-compat')
            entry.unlink()
            (entry / 'files').mkdir(parents=True)
            HEROIC['seed'](home)
            self.assertFalse(entry.is_symlink())
            self.assertEqual(os.listdir(entry), ['files'])

    def test_player_choices_win_and_unknown_keys_stay(self):
        with tempfile.TemporaryDirectory() as home:
            path = Path(home) / '.config/heroic/config.json'
            path.parent.mkdir(parents=True)
            mine = {'bin': '/home/portwyn/proton-ge/proton', 'name': 'GE', 'type': 'proton'}
            path.write_text(json.dumps({'defaultSettings': {'wineVersion': mine, 'analyticsOptIn': True,
                                                            'language': 'de'}, 'version': 'v0', 'extra': 1}))
            self.assertTrue(HEROIC['seed'](home))
            config = json.loads(path.read_text())
            self.assertEqual(config['defaultSettings']['wineVersion'], mine)
            self.assertIs(config['defaultSettings']['analyticsOptIn'], True)
            self.assertEqual(config['defaultSettings']['language'], 'de')
            self.assertEqual(config['extra'], 1)
            self.assertIs(config['defaultSettings']['checkForUpdatesOnStartup'], False)
            # Portwyn Proton stays listed so the player can choose it again.
            self.assertTrue((Path(home) / '.config/heroic/tools/proton/Portwyn Proton').is_symlink())

    def test_damaged_or_linked_configs_are_left_alone(self):
        with tempfile.TemporaryDirectory() as home:
            path = Path(home) / '.config/heroic/config.json'
            path.parent.mkdir(parents=True)
            path.write_text('{not json')
            self.assertFalse(HEROIC['seed'](home))
            self.assertEqual(path.read_text(), '{not json')
            path.unlink()
            target = Path(home) / 'elsewhere.json'
            target.write_text('{}')
            path.symlink_to(target)
            self.assertFalse(HEROIC['seed'](home))
            self.assertEqual(target.read_text(), '{}')


class UmuAdapter(unittest.TestCase):
    def run_umu(self, argv, **env):
        with mock.patch('os.execve') as execve:
            settings = dict(PROTONPATH='/opt/portwyn/steam-compat', WINEPREFIX='/tmp/Test Prefix')
            settings.update(env)
            status = HEROIC['umu_run'](argv, settings)
        return status, (execve.call_args.args[1] if execve.called else None)

    def test_verbs_map_to_portwyn_proton(self):
        proton = '/opt/portwyn/steam-compat/proton'
        self.assertEqual(self.run_umu(['/g/Game.exe', '-x'], HEROIC_APP_NAME='Sugar', GAMEID='umu-Sugar')[1],
                         [proton, 'waitforexitandrun', '/g/Game.exe', '-x'])
        self.assertEqual(self.run_umu(['reg', 'add', 'K'], PROTON_VERB='runinprefix')[1],
                         [proton, 'runinprefix', 'reg', 'add', 'K'])
        self.assertEqual(self.run_umu(['createprefix'])[1], [proton, 'prepareprefix'])
        self.assertEqual(self.run_umu(['/g/Game.exe'], PROTON_VERB='bogus')[1], [proton, 'waitforexitandrun', '/g/Game.exe'])
        self.assertEqual(self.run_umu(['/g/Game.exe'], PROTONPATH='/tmp/other')[0], 2)

    def test_winetricks_is_refused(self):
        with mock.patch('sys.stderr'):
            self.assertEqual(self.run_umu(['winetricks', 'vcrun2019']), (1, None))

    def test_dock_start_keeps_bounded_output_on_the_diagnostics_share(self):
        with tempfile.TemporaryDirectory() as name:
            with mock.patch('os.execve') as execve, mock.patch('os.path.ismount', return_value=False):
                with mock.patch.dict(HEROIC['start'].__globals__, {'with_window': lambda _: Path('/x/heroic')}):
                    HEROIC['start']([], dict(HOME=name))
            command = execve.call_args.args[1]
            self.assertIn('/usr/local/bin/portwyn-run-logged', command)
            self.assertEqual(command[-2:], [str(Path(name) / '.local/state/portwyn/heroic.log'), '/x/heroic'])

    def test_art_uses_gog_installed_icon_then_heroic_cache(self):
        with tempfile.TemporaryDirectory() as name:
            home = Path(name)
            config = home / '.config/heroic'
            game = home / 'Beneath a Steel Sky'
            game.mkdir()
            records = config / 'gog_store/installed.json'
            records.parent.mkdir(parents=True)
            records.write_text(json.dumps(dict(installed=[dict(appName='1207658695', install_path=str(game))])))
            icon = game / 'goggame-1207658695.ico'
            icon.write_bytes(b'art')
            self.assertEqual(STORE['game_art'](home, 'gog', '1207658695', {}), icon)
            cached = config / 'icons/1207658695.png'
            cached.parent.mkdir()
            cached.write_bytes(b'art')
            self.assertEqual(STORE['game_art'](home, 'gog', '1207658695', {}), cached)

    def test_dependencies_keep_steam_receipts_and_scope_heroic_to_its_prefix(self):
        deps = runpy.run_path(str(RUNTIME / 'portwyn-deps'))
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            prefix = root / 'game-prefix'
            cache = root / 'control'
            cache.mkdir()
            with mock.patch.dict(deps['publish'].__globals__, {'CACHE': cache}):
                deps['publish'](prefix, 'epic-Sugar')
                deps['publish'](prefix, 'steam-123')
                heroic = json.loads((cache / 'titles/epic-+sugar.json').read_text())
                steam = json.loads((cache / 'titles/123.json').read_text())
                self.assertEqual((heroic['format'], heroic['title_id']), (2, 'epic-Sugar'))
                self.assertEqual((steam['format'], steam['appid']), (1, 123))
                (cache / 'requests').mkdir()
                request = cache / 'requests/epic-+sugar.json'
                request.write_text(json.dumps(dict(format=2, title_id='epic-Sugar',
                                                   prefix_id=heroic['prefix_id'], action='reset', verbs=[])))
                other = root / 'other-prefix'
                deps['request_action'](other, 'epic-Sugar')
                self.assertTrue(request.is_file())

    def test_heroic_finds_the_adapter_on_its_path(self):
        script = (RUNTIME / 'heroic/umu-run').read_text()
        self.assertIn('/usr/local/bin/portwyn-heroic umu-run "$@"', script)
        program = Path('/var/lib/portwyn/heroic/current/heroic')
        with mock.patch('os.execve') as execve:
            HEROIC['start'](['heroic://launch?appName=Sugar&runner=legendary'], dict(HOME=tempfile.gettempdir(),
                            PATH='/usr/bin', GTK_THEME='x'), ready=lambda: program)
        command, env = execve.call_args.args[1], execve.call_args.args[2]
        self.assertEqual(command, [str(program), 'heroic://launch?appName=Sugar&runner=legendary'])
        self.assertTrue(env['PATH'].startswith('/usr/local/lib/portwyn/heroic' + os.pathsep))
        self.assertNotIn('GTK_THEME', env)


class ProtonBuiltins(unittest.TestCase):
    def launcher(self, root):
        proton = root / 'proton'
        proton.mkdir()
        (proton / 'proton').write_text('import json,os,sys\nprint(json.dumps(dict(argv=sys.argv[1:], '
                                       'arm64=os.environ.get("PROTON_USE_ARM64"))))\n')
        source = (RUNTIME / 'proton-run').read_text().replace('proton=/opt/portwyn/proton', 'proton=' + str(proton))
        path = root / 'proton-run'
        path.write_text(source)
        return path

    def test_heroic_prefix_commands_reach_proton_with_the_base_environment(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            launcher = self.launcher(root)
            env = dict(PATH=os.environ['PATH'], HOME=name, STEAM_COMPAT_DATA_PATH=str(root / 'pfx'))
            for argv in (['run', 'wineboot', '--init'], ['runinprefix', 'cmd', '/c', 'winepath', '-u', 'C:\\x'],
                         ['run', 'reg', 'add', 'HKCU\\x']):
                result = subprocess.run(['sh', str(launcher), '--steam', *argv], cwd=name, env=env,
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
                output = json.loads(result.stdout.splitlines()[-1])
                self.assertEqual(output, dict(argv=argv, arm64='1'))

    def test_a_missing_game_is_still_an_error(self):
        with tempfile.TemporaryDirectory() as name:
            launcher = self.launcher(Path(name))
            result = subprocess.run(['sh', str(launcher), '--steam', 'run', 'Missing.exe'], cwd=name,
                                    env=dict(PATH=os.environ['PATH'], HOME=name), capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertIn('program not found', result.stderr)

    def test_heroic_store_setup_uses_direct_wine_without_game_state(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            launcher = self.launcher(root)
            prefix = root / 'Prefixes/Beneath a Steel Sky'
            prefix.joinpath('pfx').mkdir(parents=True)
            prefix.joinpath('pfx/system.reg').touch()
            policy = root / 'portwyn-steam-policy'
            for helper in ('portwyn-title-key', 'portwyn-game-diagnostics'):
                (root / helper).write_text((RUNTIME / helper).read_text())
            (root / 'steam-runtime-packages.json').write_bytes((ROOT / 'config/steam-runtime-packages.json').read_bytes())
            # Use the real entry point and a stub where Proton enters Wine.
            policy.write_text((RUNTIME / policy.name).read_text()
                              .replace("'/usr/local/bin/proton-run'", repr(str(launcher))))
            launcher.chmod(0o755)
            env = dict(PATH=os.environ['PATH'], HOME=name, STEAM_COMPAT_DATA_PATH=str(prefix),
                       PORTWYN_HEROIC='1', PROTON_LOG='1', SteamAppId='0', SteamGameId='heroic-0')
            args = ['/tools/redist/gog/__redist/ISI/scriptinterpreter.exe', '/VERYSILENT',
                    '/DIR=/home/portwyn/Games/Heroic/Beneath a Steel Sky']
            result = subprocess.run([sys.executable, str(policy), 'run', 'run', *args],
                                    cwd=root, env=env, capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout), dict(argv=['runinprefix', *args], arm64='1'))
            self.assertEqual(result.stderr, '')


class Desktop(unittest.TestCase):
    def test_menu_dock_and_desktop_entry_agree(self):
        entry = (RUNTIME / 'heroic/heroic.desktop').read_text()
        # Heroic's Electron window and the progress window both report the
        # app_id `heroic`; the pin is named after it so they share one entry.
        pin = (RUNTIME / 'portwyn-dock-pins/heroic.desktop').read_text()
        self.assertIn('heroic.desktop', os.listdir(RUNTIME / 'portwyn-dock-pins'))
        for text in (entry, pin):
            self.assertIn('/usr/local/bin/portwyn-heroic start', text)
            self.assertIn('StartupWMClass=heroic\n', text)
            self.assertIn('Icon=/usr/local/share/icons/hicolor/256x256/apps/heroic.png', text)
        self.assertTrue((RUNTIME / 'heroic/heroic.png').read_bytes().startswith(b'\x89PNG'))
        self.assertIn('Name=Heroic\n', entry)
        self.assertIn('Comment=Epic, GOG and Amazon games\n', entry)
        self.assertIn('MimeType=x-scheme-handler/heroic;', entry)
        self.assertIn('"heroic"', (RUNTIME / 'portwyn-dock.config').read_text())
        self.assertEqual(HEROIC['APP_ID'], 'heroic')
        for menu in ('labwc-menu.xml', 'openbox-menu.xml'):
            self.assertIn('label="Heroic"', (RUNTIME / menu).read_text())


class Discovery(unittest.TestCase):
    """Heroic's records are the player's files: read them defensively."""
    def test_json_reads_refuse_links_fifos_oversize_and_deep_nesting(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            good = root / 'good.json'
            good.write_text('{"a": [1, 2]}')
            self.assertEqual(STORE['read_json'](good), {'a': [1, 2]})
            link = root / 'link.json'
            link.symlink_to(good)
            self.assertIsNone(STORE['read_json'](link))
            fifo = root / 'fifo.json'
            os.mkfifo(fifo)
            self.assertIsNone(STORE['read_json'](fifo))
            deep = root / 'deep.json'
            deep.write_text('[' * 40 + ']' * 40)
            self.assertIsNone(STORE['read_json'](deep))
            deeper = root / 'deeper.json'
            deeper.write_text('[' * 100000 + ']' * 100000)
            self.assertIsNone(STORE['read_json'](deeper))
            with mock.patch.dict(STORE['read_json'].__globals__, FILE_LIMIT=4):
                self.assertIsNone(STORE['read_json'](good))
            self.assertIsNone(STORE['art_file'](root, 'https://x/a.png'))

    def write(self, home, relative, value):
        path = Path(home) / '.config/heroic' / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(value))

    def test_one_damaged_store_keeps_the_other_stores_games(self):
        with tempfile.TemporaryDirectory() as home:
            game = Path(home) / 'Games/Sugar'
            game.mkdir(parents=True)
            self.write(home, 'legendaryConfig/legendary/installed.json',
                       {'Sugar': {'install_path': str(game), 'platform': 'Windows', 'title': 'Sugar'}})
            # A GOG list of the wrong shape and an Amazon file nested too deep.
            self.write(home, 'gog_store/installed.json', {'installed': [1, None, 'x']})
            (Path(home) / '.config/heroic/nile_config/nile').mkdir(parents=True)
            (Path(home) / '.config/heroic/nile_config/nile/installed.json').write_text('[' * 50 + ']' * 50)
            self.write(home, 'store_cache/legendary_library.json', {'library': [{'app_name': 'Sugar', 'title': 7}]})
            STORE['_CACHE'].clear()
            games = STORE['installed_games'](home, lambda store, app: True)
            self.assertEqual([(g['store'], g['app'], g['title']) for g in games], [('epic', 'Sugar', '7')])
            with mock.patch.dict(STORE['read_games'].__globals__,
                                 installed_records=mock.Mock(side_effect=[RuntimeError('odd'), {}, {}])):
                with mock.patch('sys.stderr'):
                    self.assertEqual(STORE['read_games'](home, lambda store, app: True), [])

    def test_cached_install_paths_keep_validation_and_other_stores(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home)
            live = root / 'Game'
            live.mkdir()
            self.write(home, 'legendaryConfig/legendary/installed.json', {
                'GoodEpic': {'install_path': str(live), 'platform': 'Windows'},
                'BadEpic': {'install_path': '.', 'platform': 'Windows'},
            })
            self.write(home, 'gog_store/installed.json', {'installed': [
                {'appName': 'GoodGog', 'install_path': str(live), 'platform': 'Windows'},
                {'appName': 'BadGog', 'install_path': {'bad': True}, 'platform': 'Windows'},
            ]})
            self.write(home, 'nile_config/nile/installed.json', [
                {'id': 'GoodAmazon', 'path': str(live)},
                {'id': 'BadAmazon', 'path': ['bad']},
                {'id': 'BadFd', 'path': 1},
            ])
            STORE['_CACHE'].clear()
            valid = lambda store, app: True
            expected = {name: name.startswith('Good') for name in (
                'GoodEpic', 'BadEpic', 'GoodGog', 'BadGog',
                'GoodAmazon', 'BadAmazon', 'BadFd')}
            def statuses():
                return {row['app']: row['installed']
                        for row in STORE['installed_games'](home, valid)}
            self.assertEqual(statuses(), expected)
            # The warm path must still enforce path validity, and must poll real
            # folder state even when a platform hasn't rewritten its manifest.
            self.assertEqual(statuses(), expected)
            live.rmdir()
            self.assertEqual(statuses(), dict.fromkeys(expected, False))
            live.mkdir()
            self.assertEqual(statuses(), expected)

    def test_library_rows_survive_a_failing_launcher_and_the_row_limit(self):
        from importlib.machinery import SourceFileLoader
        from importlib.util import module_from_spec, spec_from_loader
        loader = SourceFileLoader('discovery_heroic', str(RUNTIME / 'portwyn-app-discovery'))
        discovery = module_from_spec(spec_from_loader(loader.name, loader))
        loader.exec_module(discovery)
        keys = dict(make=lambda store, app: f'{store}-{app}', file_name=lambda title: title)
        broken = dict(SOURCE='broken', installed_games=mock.Mock(side_effect=OSError('bad')))
        many = dict(SOURCE='heroic', installed_games=lambda home, valid: [
            dict(store='epic', app=str(n), title=f'Game {n}', installed=True, art=None) for n in range(1500)])
        discovery._LAUNCHERS[:] = [(keys, [broken, many])]
        with tempfile.TemporaryDirectory() as icons, mock.patch('sys.stderr'):
            rows = discovery.launcher_apps('/home/portwyn', Path(icons) / 'title-icons')
        self.assertEqual(len(rows), discovery.LAUNCHER_ROWS)
        self.assertEqual(rows[0]['title_id'], 'epic-0')

    def test_launch_preserves_the_store_title_and_replaces_an_engine_icon(self):
        routes = runpy.run_path(str(RUNTIME / 'portwyn-title-routes'))
        with tempfile.TemporaryDirectory() as name, mock.patch.dict(os.environ, HOME=name):
            root = Path(name)
            config = root / '.config/heroic'
            (config / 'store_cache').mkdir(parents=True)
            (config / 'store_cache/gog_library.json').write_text(json.dumps({
                'games': [{'app_name': '123', 'title': 'Beneath a Steel Sky'}]}))
            (config / 'icons').mkdir()
            (config / 'icons/123.png').write_bytes(b'art')
            icons = root / 'title-icons'
            icons.mkdir()
            target = icons / 'gog-123.png'
            target.write_bytes(b'engine')
            gi = mock.Mock()
            pixbuf = gi.repository.GdkPixbuf.Pixbuf
            pixbuf.new_from_file_at_scale.return_value.save_to_bufferv.return_value = (True, b'cover')
            with mock.patch.dict(sys.modules, {'gi': gi, 'gi.repository': gi.repository}):
                routes['observe'](root / 'scummvm.exe', 'gog-123', root)
            self.assertEqual(target.read_bytes(), b'cover')
            observed = json.loads((root / 'titles/gog-123.json').read_text())
            self.assertEqual(observed['name'], 'Beneath a Steel Sky')

    def test_art_is_written_through_a_fresh_file_never_a_planted_link(self):
        from importlib.machinery import SourceFileLoader
        from importlib.util import module_from_spec, spec_from_loader
        loader = SourceFileLoader('discovery_art', str(RUNTIME / 'portwyn-app-discovery'))
        discovery = module_from_spec(spec_from_loader(loader.name, loader))
        loader.exec_module(discovery)
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            icons = root / 'title-icons'
            icons.mkdir()
            victim = root / 'victim'
            victim.write_bytes(b'keep')
            (icons / '.epic-+sugar.tmp').symlink_to(victim)
            (icons / 'epic-+sugar.png').symlink_to(victim)
            art = root / 'art.png'
            art.write_bytes(b'art')
            pixbuf = mock.Mock()
            pixbuf.new_from_file_at_scale.return_value.save_to_bufferv.return_value = (True, b'\x89PNG fake')
            gi = mock.Mock()
            gi.repository.GdkPixbuf.Pixbuf = pixbuf
            with mock.patch.dict(sys.modules, {'gi': gi, 'gi.repository': gi.repository}):
                discovery.publish_title_icon(icons, 'epic-+sugar', art)
            self.assertEqual(victim.read_bytes(), b'keep')
            self.assertFalse((icons / 'epic-+sugar.png').is_symlink())
            self.assertEqual((icons / 'epic-+sugar.png').read_bytes(), b'\x89PNG fake')


class LibraryLaunch(unittest.TestCase):
    """The Mac Library's Play for a Heroic game: listed row -> launcher URL."""
    def setUp(self):
        from importlib.machinery import SourceFileLoader
        from importlib.util import module_from_spec, spec_from_loader
        loader = SourceFileLoader('window_control_heroic', str(RUNTIME / 'portwyn-window-control'))
        self.control = module_from_spec(spec_from_loader(loader.name, loader))
        loader.exec_module(self.control)

    def launcher(self, apps, ready=True):
        catalogue = mock.Mock()
        # The report already consumed the change; snapshot() no longer lists apps.
        catalogue.snapshot.return_value = dict(ready=True)
        catalogue.installed.side_effect = lambda title: any(
            app['title_id'] == title and app['installation_state'] == 'installed' for app in apps)
        launcher = self.control.StoreLauncher(catalogue)
        launcher.adapters = [dict(adapter, launcher_ready=lambda: ready) for adapter in launcher.adapters]
        return launcher

    def test_play_needs_heroic_installed(self):
        self.assertTrue(STORE['launcher_ready'](sys.executable))
        self.assertFalse(STORE['launcher_ready']('/nonexistent/heroic'))
        self.assertEqual(STORE['PROGRAM'], '/var/lib/portwyn/heroic/current/heroic')
        with mock.patch('os.getuid', return_value=1000):
            self.assertFalse(self.launcher([], ready=False).supported())
            self.assertFalse(self.launcher([], ready=False).handles('epic-Sugar'))
            self.assertTrue(self.launcher([]).supported())

    def test_a_listed_heroic_game_starts_through_its_launch_url(self):
        launcher = self.launcher([dict(title_id='gog-1207658924', installation_state='installed')])
        with tempfile.TemporaryDirectory() as runtime, mock.patch.dict(os.environ, XDG_RUNTIME_DIR=runtime), \
                mock.patch('os.getuid', return_value=1000), mock.patch('subprocess.Popen') as popen:
            popen.return_value.poll.return_value = None
            self.assertTrue(launcher.handles('gog-1207658924'))
            self.assertFalse(launcher.handles('steam-570'))
            self.assertFalse(launcher.handles('exe-' + 'a' * 64))
            launcher.launch(dict(title_id='gog-1207658924', request_id=7))
            launcher.launch(dict(title_id='gog-1207658924', request_id=7))  # a retry starts nothing new
        self.assertEqual(popen.call_count, 1)
        self.assertEqual(popen.call_args.args[0], ['/usr/local/bin/portwyn-heroic', 'start',
                                                    'heroic://launch?appName=1207658924&runner=gog'])
        self.assertEqual(launcher.result['title_id'], 'gog-1207658924')
        self.assertFalse(launcher.result['error'])

    def test_catalogue_reports_installed_apps_after_the_report_took_the_change(self):
        discovery = runpy.run_path(str(RUNTIME / 'portwyn-app-discovery'))
        catalogue = discovery['Catalogue'](Path(tempfile.mkdtemp()))
        catalogue.public = [dict(title_id='gog-1', installation_state='installed', sources=[])]
        catalogue.changed = True
        self.assertIn('apps', catalogue.snapshot())
        self.assertNotIn('apps', catalogue.snapshot())
        self.assertTrue(catalogue.installed('gog-1'))
        self.assertFalse(catalogue.installed('gog-2'))

    def test_refusal_becomes_the_requests_result(self):
        launcher = self.launcher([])
        self.assertTrue(launcher.refuse(dict(title_id='gog-1', request_id=9), 'This app is missing.'))
        self.assertEqual(launcher.result, dict(request_id=9, title_id='gog-1', error=True,
                                               message='This app is missing.'))
        self.assertFalse(launcher.refuse(dict(title_id='gog-1', request_id='9'), 'x'))

    def test_unlisted_or_missing_games_are_refused(self):
        launcher = self.launcher([dict(title_id='epic-Sugar', installation_state='missing')])
        with mock.patch('os.getuid', return_value=1000), mock.patch('subprocess.Popen') as popen:
            for title in ('epic-Sugar', 'epic-Other'):
                with self.assertRaises(ValueError):
                    launcher.launch(dict(title_id=title, request_id=3))
        popen.assert_not_called()


if __name__ == '__main__':
    unittest.main()
