
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import hashlib
import importlib.util
import json
from pathlib import Path
import re
import runpy
import shlex
import shutil
import struct
import tempfile
import subprocess
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
deps = runpy.run_path(str(ROOT / 'guest/runtime/portwyn-deps'))
spec = importlib.util.spec_from_file_location('payload', ROOT / 'tools/build/build_dependency_payload.py')
payload = importlib.util.module_from_spec(spec)
spec.loader.exec_module(payload)


def pe(dlls, machine=0x8664, delay=False):
    data = bytearray(2048)
    data[:2] = b'MZ'
    struct.pack_into('<I', data, 60, 128)
    data[128:132] = b'PE\0\0'
    struct.pack_into('<HH', data, 132, machine, 1)
    size = 224 if machine == 0x14c else 240
    directories = 248 if machine == 0x14c else 264
    struct.pack_into('<H', data, 148, size)
    struct.pack_into('<H', data, 152, 0x10b if machine == 0x14c else 0x20b)
    struct.pack_into('<I', data, directories - 4, 16)
    struct.pack_into('<II', data, directories + (13 if delay else 1) * 8, 0x1000, 128)
    struct.pack_into('<IIII', data, 152 + size + 8, 1536, 0x1000, 1536, 512)
    for index, name in enumerate(dlls):
        name_at = 1024 + index * 100
        data[name_at:name_at + len(name) + 1] = name.encode() + b'\0'
        if delay:
            struct.pack_into('<II', data, 512 + index * 32, 1, 0x1000 + name_at - 512)
        else:
            struct.pack_into('<I', data, 512 + index * 20 + 12, 0x1000 + name_at - 512)
    return data


def shell_functions(script):
    lines, functions, index = script.split('\n'), {}, 0
    while index < len(lines):
        match = re.fullmatch(r'([A-Za-z_]\w*)\(\)\s*\{?\s*', lines[index])
        if match:
            end = lines.index('}', index)
            functions[match[1]] = '\n'.join(lines[index:end + 1])
            index = end
        index += 1
    return functions


def reachable(functions, roots):
    seen, pending = set(), list(roots)
    while pending:
        name = pending.pop()
        if name in seen or name not in functions:
            continue
        seen.add(name)
        for line in functions[name].split('\n')[1:]:
            if line.lstrip().startswith('#'):
                continue
            pending += ['load_' + verb for verb in re.findall(r'\bw_call\s+(\w+)', line)]
            pending += [word for word in re.findall(r'[A-Za-z_]\w*', line) if word in functions]
    return seen


class DependenciesTests(unittest.TestCase):
    def test_xna_installer_uses_pe32_host_without_rerouting_other_packages(self):
        host = runpy.run_path(str(ROOT / 'guest/runtime/portwyn_deps_host.py'))['installer_arguments']
        command = ['msiexec', '/quiet', '/i', '/downloads/xnafx40_redist.msi']
        self.assertEqual(host(command), [r'C:\windows\syswow64\msiexec.exe', *command[1:]])
        self.assertEqual(command[0], 'msiexec')
        for other in (['msiexec', '/i', 'core.msi'], ['msiexec', '/x', 'xnafx40_redist.msi'], ['reg', '/i', 'xnafx40_redist.msi']):
            self.assertEqual(host(other), other)

    def test_native_dotnet_removes_exact_mono_core_templates_including_gac_copies(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            prefix, proton = root / 'prefix', root / 'proton'
            template = proton / 'files/share/default_pfx_arm64/drive_c/windows/Microsoft.NET/Framework/v4.0.30319/mscorlib.dll'
            template.parent.mkdir(parents=True)
            template.write_bytes(b'pinned Mono core facade')
            framework = prefix / 'pfx/drive_c/windows/Microsoft.NET'
            for name in ('Framework/v4.0.30319/mscorlib.dll', 'assembly/GAC_MSIL/mscorlib/version/mscorlib.dll'):
                path = framework / name
                path.parent.mkdir(parents=True)
                path.write_bytes(template.read_bytes())
            native = framework / 'Framework64/v4.0.30319/mscorlib.dll'
            native.parent.mkdir(parents=True)
            native.write_bytes(b'genuine native core library with the same version')
            removed = deps['detach_shared_dotnet'](prefix, proton)
            self.assertEqual(len(removed), 2)
            self.assertEqual(native.read_bytes(), b'genuine native core library with the same version')
            self.assertEqual(template.read_bytes(), b'pinned Mono core facade')

    def test_pre_vendor_registry_repair_addresses_x86_and_preserves_native_clr(self):
        with tempfile.TemporaryDirectory() as temp:
            prefix = Path(temp)
            native = prefix / 'pfx/drive_c/windows/Microsoft.NET/Framework64/v4.0.30319/clr.dll'
            native.parent.mkdir(parents=True)
            native.write_bytes(b'native x64 CLR')
            calls = []
            def run(command, **kwargs):
                calls.append(command)
                return subprocess.CompletedProcess(command, 0)
            deps['repair_framework_registration'](prefix, {}, '/wine', 'before-vendor-setup', run)
            self.assertEqual(len(calls), 2)
            self.assertEqual(calls[0][1:3], ['reg', 'query'])
            self.assertEqual(calls[1][1:3], ['reg', 'delete'])
            self.assertIn('Wow6432Node', calls[0][3])
            self.assertEqual(calls[0][3], calls[1][3])
            self.assertEqual(calls[0][-1], '/reg:64')
            events = [json.loads(line) for line in (prefix / 'portwyn-dependencies.jsonl').read_text().splitlines()]
            self.assertEqual(events[-1]['views'], ['32'])
            self.assertEqual(events[-1]['stage'], 'before-vendor-setup')

    def test_framework_registry_repair_preserves_each_installed_native_clr_view(self):
        with tempfile.TemporaryDirectory() as temp:
            prefix = Path(temp)
            self.assertEqual(deps['framework_registration_views'](prefix), ['32', '64'])
            native = prefix / 'pfx/drive_c/windows/Microsoft.NET/Framework/v4.0.30319/clr.dll'
            native.parent.mkdir(parents=True)
            native.write_bytes(b'native x86 CLR')
            self.assertEqual(deps['framework_registration_views'](prefix), ['64'])
            native = prefix / 'pfx/drive_c/windows/Microsoft.NET/Framework64/v4.0.30319/clr.dll'
            native.parent.mkdir(parents=True)
            native.write_bytes(b'native x64 CLR')
            self.assertEqual(deps['framework_registration_views'](prefix), [])

    def test_native_dotnet_unlinks_only_framework_links_to_shared_proton(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            prefix, proton = root / 'prefix', root / 'proton'
            mono = proton / 'files/share/wine/mono'
            mono.mkdir(parents=True)
            target = mono / 'diasymreader.dll'
            target.write_bytes(b'read-only shared Mono')
            target.chmod(0o444)
            framework = prefix / 'pfx/drive_c/windows/Microsoft.NET/Framework64/v4.0.30319'
            framework.mkdir(parents=True)
            link = framework / 'diasymreader.dll'
            link.symlink_to(target)
            native = framework / 'clr.dll'
            native.write_bytes(b'native Microsoft CLR')
            other = root / 'other.dll'
            other.write_bytes(b'other state')
            (framework / 'other.dll').symlink_to(other)
            (framework / 'mono-directory').symlink_to(mono, target_is_directory=True)
            builtin = proton / 'files/lib/wine/aarch64-windows/diasymreader.dll'
            builtin.parent.mkdir(parents=True)
            builtin.write_bytes(b'shared Wine builtin')
            (framework / 'builtin.dll').symlink_to(builtin)
            removed = deps['detach_shared_dotnet'](prefix, proton)
            self.assertEqual(len(removed), 3)
            self.assertFalse(link.is_symlink())
            self.assertEqual(target.read_bytes(), b'read-only shared Mono')
            self.assertEqual(native.read_bytes(), b'native Microsoft CLR')
            self.assertTrue((framework / 'other.dll').is_symlink())
            link.write_bytes(b'Microsoft replacement')
            self.assertEqual(builtin.read_bytes(), b'shared Wine builtin')
            self.assertEqual(deps['detach_shared_dotnet'](prefix, proton), [])

    def test_native_dotnet_detaches_only_its_linked_wpf_system_components(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            prefix, proton = root / 'prefix', root / 'proton'
            payload = proton / 'files/lib/wine'
            payload.mkdir(parents=True)
            target = payload / 'builtin.dll'
            target.write_bytes(b'read-only shared Wine builtin')
            target.chmod(0o444)
            for arch in ('system32', 'syswow64'):
                directory = prefix / 'pfx/drive_c/windows' / arch
                directory.mkdir(parents=True)
                for name in ('dxva2.dll', 'evr.dll', 'UIAutomationCore.dll', 'd3d11.dll'):
                    (directory / name).symlink_to(target)
            removed = deps['detach_shared_dotnet'](prefix, proton)
            self.assertEqual(len(removed), 6)
            self.assertTrue((prefix / 'pfx/drive_c/windows/system32/d3d11.dll').is_symlink())
            native = prefix / 'pfx/drive_c/windows/system32/dxva2.dll'
            native.write_bytes(b'native vendor DLL')
            self.assertEqual(deps['detach_shared_dotnet'](prefix, proton), [])
            self.assertEqual(native.read_bytes(), b'native vendor DLL')
            self.assertEqual(target.read_bytes(), b'read-only shared Wine builtin')

    def test_native_dotnet_refuses_an_external_framework_directory(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            windows = root / 'prefix/pfx/drive_c/windows'
            windows.mkdir(parents=True)
            external = root / 'external'
            external.mkdir()
            (windows / 'Microsoft.NET').symlink_to(external, target_is_directory=True)
            with self.assertRaisesRegex(ValueError, 'outside'):
                deps['detach_shared_dotnet'](root / 'prefix', root / 'proton')

    def test_known_native_failures_are_explained_but_never_offered_as_installable(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'dependency-table.json').write_text(json.dumps({'steam': {}, 'direct': {}, 'prerequisites': {}}))
            globals_ = deps['selection'].__globals__
            with patch.dict(globals_, PAYLOAD=root, scan=lambda *args, **_: ({'dotnet48': 'CLR failure', 'physx': 'missing DLL', 'vcrun2022': 'missing CRT'}, [], []), installed=lambda *args: set()):
                plan = deps['selection'](root / 'prefix', root / 'game.exe')
            self.assertEqual(set(plan['proposals']), {'vcrun2022', 'dotnet48'})
            self.assertNotIn('dotnet48', plan['unavailable'])
            self.assertIn('exits 4', plan['unavailable']['physx'])
    def test_mac_reset_is_bound_to_observed_prefix_and_keeps_saves(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cache = root / 'cache'
            (cache / 'requests').mkdir(parents=True)
            prefix = root / 'prefix'
            (prefix / 'pfx/drive_c/game').mkdir(parents=True)
            (prefix / 'pfx/drive_c/game/save').write_text('saved game')
            request = cache / 'requests/123.json'
            row = {'format': 1, 'appid': 123, 'prefix_id': 'a' * 64, 'action': 'reset', 'verbs': []}
            request.write_text(json.dumps(row))
            globals_ = deps['request_action'].__globals__
            with patch.dict(globals_, CACHE=cache, prefix_busy=lambda *a: False):
                deps['request_action'](prefix, '123')
                self.assertTrue(request.exists())
                self.assertTrue((prefix / 'pfx/drive_c/game/save').exists())
                row['prefix_id'] = deps['prefix_id'](prefix)
                request.write_text(json.dumps(row))
                deps['request_action'](prefix, '123')
                self.assertFalse(request.exists())
                backup = next(prefix.glob('pfx.before-reset-*'))
                self.assertEqual((backup / 'drive_c/game/save').read_text(), 'saved game')
                report = json.loads((cache / 'titles/123.json').read_text())
                self.assertNotIn('prefix', report)
                self.assertEqual(report['installed'], [])
                self.assertIn('saves kept', report['last_result'])

    def test_a_prefix_in_use_is_neither_reset_nor_installed_into(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            proc, cache, prefix = root / 'proc', root / 'cache', root / 'prefix'
            (cache / 'requests').mkdir(parents=True)
            (prefix / 'pfx/save').mkdir(parents=True)
            process = proc / '41'
            process.mkdir(parents=True)
            (proc / 'meminfo').touch()
            for binary, environment, busy in (
                    ('wine', f'WINEPREFIX={prefix}/pfx', True),
                    ('wine-preloader', f'STEAM_COMPAT_DATA_PATH={prefix}', True),
                    ('FEXInterpreter', f'WINEPREFIX={prefix}/pfx', True),
                    ('wine', f'WINEPREFIX={root}/other', False),
                    ('bash', f'WINEPREFIX={prefix}/pfx', False)):
                with self.subTest(binary=binary, environment=environment):
                    (process / 'exe').unlink(missing_ok=True)
                    (process / 'exe').symlink_to(root / binary)
                    (process / 'environ').write_bytes(b'HOME=/\0' + environment.encode() + b'\0')
                    self.assertEqual(deps['prefix_busy'](prefix, proc), busy)

            request = cache / 'requests/123.json'
            request.write_text(json.dumps({'format': 1, 'appid': 123, 'prefix_id': deps['prefix_id'](prefix),
                                           'action': 'reset', 'verbs': []}))
            with (patch.dict(deps['install'].__globals__, CACHE=cache, PAYLOAD=root, prefix_busy=lambda *_: True,
                             record=lambda *_a, **_k: None, details=lambda *_: []),
                  patch.object(subprocess, 'run') as ran):
                (root / 'dependency-table.json').write_text(json.dumps({'supported': ['vcrun2022']}))
                with self.assertRaisesRegex(ValueError, 'still has Wine/FEX processes'):
                    deps['install'](prefix, ['vcrun2022'], yes=True)
                with self.assertRaisesRegex(ValueError, 'still busy'):
                    deps['request_action'](prefix, '123')
                ran.assert_not_called()
            self.assertTrue((prefix / 'pfx/save').is_dir())
            self.assertFalse(list(prefix.glob('pfx.before-reset-*')))

    def test_mac_confirmed_install_skips_the_guest_question(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cache = root / 'cache'
            (cache / 'requests').mkdir(parents=True)
            prefix = root / 'prefix'
            prefix.mkdir()
            request = cache / 'requests/123.json'
            verbs = ['vcrun2022']
            request.write_text(json.dumps({'format': 1, 'appid': 123,
                                           'prefix_id': deps['prefix_id'](prefix),
                                           'action': 'install', 'verbs': verbs}))
            globals_ = deps['request_action'].__globals__
            calls = []

            def install(*args, **kwargs):
                calls.append((args, kwargs))

            with patch.dict(globals_, CACHE=cache, install=install):
                deps['request_action'](prefix, '123')
            self.assertEqual(calls, [((prefix, verbs), {'yes': True})])
            self.assertFalse(request.exists())
            report = json.loads((cache / 'titles/123.json').read_text())
            self.assertEqual(report['last_result'], 'Components installed')

    def test_mac_report_records_steam_redists_without_exporting_registry(self):
        with tempfile.TemporaryDirectory() as temp:
            prefix = Path(temp)
            (prefix / 'pfx').mkdir()
            (prefix / 'pfx/system.reg').write_text('[Software\\\\Valve\\\\Steam\\\\Apps\\\\CommonRedist\\\\vcredist\\\\2012]\n"x86 Update 4"=dword:00000001\n\n[Account]\n"private"="secret"\n')
            self.assertEqual(deps['reported_components'](prefix), ['steam:vcredist/2012'])
            with (prefix / 'pfx/system.reg').open('a') as output:
                output.write('\n[Software\\\\Wow6432Node\\\\Valve\\\\Steam\\\\Apps\\\\CommonRedist\\\\.NET\\\\4.8]\n"4.8"=dword:00000001\n\n[Software\\\\Wow6432Node\\\\Valve\\\\Steam\\\\Apps\\\\CommonRedist\\\\XNA\\\\4.0]\n"4.0"=dword:00000001\n')
            self.assertEqual(deps['reported_components'](prefix), ['steam:vcredist/2012'])

    def test_selection_merges_conflicting_shared_crt_and_directx_verbs(self):
        result = deps['combine']({'vcrun2019': 'title recipe', 'vcrun2022': 'missing vcruntime140',
                                  'vcrun2012': 'older ABI', 'd3dx9': 'title recipe', 'd3dx9_43': 'missing DLL'})
        self.assertEqual(set(result), {'vcrun2022', 'vcrun2012', 'd3dx9'})
        self.assertIn('title recipe', result['vcrun2022'])
        self.assertIn('d3dx9_43', result['d3dx9'])
    def test_hardened_checksum_cannot_be_forced_or_accepted(self):
        script = payload.harden((ROOT / 'vendor/windows-dependencies/winetricks').read_text())
        function = script[script.index('w_verify_sha256sum()'):script.index('# verify any kind')]
        harness = ('w_die() { echo "$*"; exit 19; }\n'
                   'w_get_sha256sum() { _W_gotsha256sum=bad; }\n'
                   'w_askpermission() { exit 0; }\n' + function +
                   '\nWINETRICKS_FORCE=1\nw_verify_sha256sum expected cached.exe\n')
        result = subprocess.run(['/bin/sh'], input=harness, capture_output=True, text=True)
        self.assertEqual(result.returncode, 19)
        self.assertIn('PORTWYN_DEPS_CHECKSUM_REJECTED', result.stdout)

    def test_offered_verbs_only_download_pinned_sha256_over_https(self):
        functions = shell_functions(payload.harden((ROOT / 'vendor/windows-dependencies/winetricks').read_text()))
        reached = reachable(functions, ['load_' + verb for verb in payload.SUPPORTED])
        self.assertTrue({'load_dotnet40', 'load_remove_mono', 'load_7zip', 'helper_directx_Jun2010'} <= reached)
        downloads = []
        for name in sorted(reached - {'w_download', 'w_download_to', 'w_download_manual', 'w_download_manual_to',
                                      'winetricks_download_setup', 'winetricks_wget_progress'}):
            for line in functions[name].split('\n')[1:]:
                if line.lstrip().startswith('#'):
                    continue
                self.assertNotRegex(line, r'\bw_download_(manual|torrent)', name)
                self.assertNotRegex(line, r'\b(curl|wget|aria2c|winetricks_dl_url_to_stdout)\b', name)
                words = shlex.split(line) if re.search(r'\bw_download(_to)?\b', line) else []
                if words[:1] in (['w_download'], ['w_download_to']):
                    url, digest = words[-2:] if words[0] == 'w_download' else words[2:4]
                    self.assertEqual(len(words), 3 if words[0] == 'w_download' else 4, line)
                    self.assertTrue(url.startswith('https://') and 'web.archive.org' not in url, line)
                    self.assertRegex(digest, r'^[0-9a-f]{64}$', name + ': ' + url)
                    downloads.append(url)
        self.assertEqual(len(downloads), 30)

    def test_hardened_download_refuses_unverified_cache_and_fallbacks(self):
        functions = shell_functions(payload.harden((ROOT / 'vendor/windows-dependencies/winetricks').read_text()))
        names = ('w_download_to', 'w_download_manual_to', 'w_get_sha256sum', 'w_get_shatype',
                 'w_verify_shasum', 'w_verify_sha256sum')
        prelude = ('w_die() { echo "$*"; exit 19; }\nw_warn() { :; }\nw_askpermission() { exit 0; }\n'
                   'w_try_mkdir() { mkdir -p "$1"; }\nw_try_cd() { cd "$1" || exit 18; }\n'
                   'w_open_folder() { :; }\nw_open_webpage() { :; }\n'
                   'winetricks_download_setup() { WINETRICKS_DOWNLOADER=curl; torify=; }\n'
                   + '\n'.join(functions[name] for name in names) + '\n')
        good = b'pinned installer'
        digest = hashlib.sha256(good).hexdigest()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'bin').mkdir()
            (root / 'bin/curl').write_text('#!/bin/sh\necho curl >> "$CURL_LOG"\n'
                                           'while [ $# -gt 0 ]; do [ "$1" = -o ] && { shift; printf fresh > "$1"; }; shift; done\n')
            (root / 'bin/curl').chmod(0o755)
            sha = shutil.which('sha256sum') or shutil.which('shasum') + ' -a 256'
            def run(command, cached):
                cache = root / 'cache'
                shutil.rmtree(cache, ignore_errors=True)
                (cache / 'verb').mkdir(parents=True)
                (root / 'curl.log').write_text('')
                if cached is not None:
                    (cache / 'verb/x.cab').write_bytes(cached)
                env = {'PATH': str(root / 'bin') + ':/usr/bin:/bin', 'W_CACHE': str(cache), 'LANG': 'C',
                       'CURL_LOG': str(root / 'curl.log'), 'WINETRICKS_SHA256SUM': sha, 'WINETRICKS_FORCE': '1'}
                result = subprocess.run(['/bin/sh', '-c', prelude + command], env=env, cwd=root,
                                        capture_output=True, text=True)
                return result.returncode, result.stdout, (root / 'curl.log').read_text().count('curl')
            url = 'https://example.invalid/x.cab'
            code, out, fetched = run('w_download_to verb ' + url, b'game-planted')
            self.assertEqual((code, fetched), (19, 0))
            self.assertIn('PORTWYN_DEPS_CHECKSUM_REQUIRED', out)
            code, out, fetched = run('w_download_manual_to verb ' + url + ' x.cab', b'game-planted')
            self.assertEqual(code, 19)
            self.assertIn('PORTWYN_DEPS_CHECKSUM_REQUIRED', out)
            code, out, fetched = run('w_download_to verb ' + url + ' ' + digest, b'game-planted')
            self.assertEqual((code, fetched), (19, 1))
            self.assertIn('PORTWYN_DEPS_CHECKSUM_REJECTED', out)
            code, out, fetched = run('w_download_to verb ' + url + ' ' + digest, good)
            self.assertEqual((code, fetched), (0, 0), out)
            for bad, error in (('http://example.invalid/x.cab', 'HTTPS_REQUIRED'),
                               ('https://web.archive.org/web/2000/' + url, 'VENDOR_SOURCE_REQUIRED')):
                code, out, fetched = run('w_download_to verb ' + bad + ' ' + digest, good)
                self.assertEqual((code, fetched), (19, 0))
                self.assertIn(error, out)

    def test_classifier_requires_actual_failures_and_versions(self):
        classify = deps['classify']
        verbs, unknown = classify('err:module:import_dll Library VCRUNTIME140_1.dll (which is needed by x) not found\n'
                                  'err:mscoree:CLRRuntimeInfo_GetRuntime v4.0.30319 not installed\n'
                                  'Could not load Microsoft.Xna.Framework, Version=4.0.0.0\n'
                                  'err:module:import_dll Library PhysXLoader.dll not found\n'
                                  'codec initialization failed')
        self.assertEqual(set(verbs), {'vcrun2022', 'dotnet48', 'xna40', 'physx'})
        self.assertTrue(unknown)
        self.assertFalse(classify('trace:mscoree:loaded version v4.0\nXNA 4.0\nPhysX initialized')[0])
        verbs, unknown = classify('err:mscoree:v2.0 not installed\nCould not load Microsoft.Xna.Framework, Version=3.1.0.0')
        self.assertFalse(verbs)
        self.assertEqual(len(unknown), 2)
        self.assertIsNone(deps['dll_verb']('myphysx.dll'))

    def test_scan_local_builtin_namespace_delay_import_and_bad_pe(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            game = root / 'game'
            game.mkdir()
            prefix, proton = root / 'prefix', root / 'proton'
            builtins = proton / 'files/lib/wine/aarch64-windows'
            builtins.mkdir(parents=True)
            (builtins / 'msvcp140.dll').touch()
            (game / 'LOCAL.DLL').touch()
            (game / 'game.exe').write_bytes(pe(['local.dll', 'msvcp140.dll', 'd3dx9_43.dll']))
            (game / 'plugin.dll').write_bytes(pe(['PhysXLoader.dll'], delay=True))
            (game / 'wow.exe').write_bytes(pe(['msvcp140.dll'], machine=0x14c))
            (game / 'broken.dll').write_bytes(b'MZ')
            (game / 'outside.dll').symlink_to('/does/not/exist')
            proposals, missing, errors = deps['scan'](game / 'game.exe', prefix, proton)
            self.assertEqual(set(proposals), {'d3dx9_43', 'physx', 'vcrun2022'})
            self.assertFalse(any('game.exe imports msvcp' in row for row in missing))
            self.assertTrue(any('broken.dll' in row for row in errors))

    def test_program_in_a_shared_folder_is_checked_alone(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            downloads, prefix, proton = root / 'Downloads', root / 'prefix', root / 'proton'
            (downloads / 'Game B/bin').mkdir(parents=True)
            (downloads / 'puzzle.exe').write_bytes(pe(['Engine.dll']))
            (downloads / 'engine.DLL').write_bytes(pe(['d3dx9_43.dll', 'puzzle.exe']))
            (downloads / 'Game B/bin/other.exe').write_bytes(pe(['openal32.dll']))
            (downloads / 'neighbour.exe').write_bytes(pe(['physxloader.dll']))
            whole, _, _ = deps['scan'](downloads / 'puzzle.exe', prefix, proton)
            self.assertEqual(set(whole), {'d3dx9_43', 'openal', 'physx'})
            payload_folder = root / 'payload'
            payload_folder.mkdir()
            (payload_folder / 'dependency-table.json').write_text(json.dumps(
                dict(steam={}, direct={}, revision='r', supported=[])))
            with patch.dict(deps['selection'].__globals__, PAYLOAD=payload_folder):
                for title, found in (('exe-' + 'a' * 64, {'d3dx9_43'}), ('steam-7', {'d3dx9_43', 'openal'}),
                                     ('gog-7', {'d3dx9_43', 'openal'})):
                    with self.subTest(title=title):
                        plan = deps['selection'](prefix, downloads / 'puzzle.exe', None, title)
                        self.assertEqual(set(plan['proposals']), found)

    def offers(self, prefix, log=None, answer=False, scan=(), reported=()):
        """The questions one start asks, with the scan and the dialog replaced."""
        asked = []

        def confirm(message, notice_only=False, title='Install Missing Components?'):
            asked.append((title, message))
            return answer
        plan = lambda *_: dict(prefix=str(prefix), proposals={v: 'r' for v in scan if v != 'physx'},
                               unavailable={v: 'r' for v in scan if v == 'physx'}, reported=list(reported))
        with patch.dict(deps['offer'].__globals__, confirm=confirm, selection=plan, install=lambda *_, **__: True):
            result = deps['offer'](prefix, Path('Game.exe'), log)
        return result, asked

    def test_a_refused_component_is_not_offered_at_every_start(self):
        with tempfile.TemporaryDirectory() as temp:
            prefix, log = Path(temp) / 'prefix', Path(temp) / 'log'
            self.assertEqual(len(self.offers(prefix, scan=['openal'])[1]), 1)
            self.assertEqual(self.offers(prefix, scan=['openal'])[1], [])
            # Only a new one is offered, not the refused one with it.
            _, asked = self.offers(prefix, scan=['openal', 'xact'])
            self.assertIn('XACT', asked[0][1])
            self.assertNotIn('OpenAL', asked[0][1])
            # A failed start that names it asks once more.
            self.assertEqual(self.offers(prefix, log, scan=['openal', 'xact'])[1], [])
            self.assertEqual(len(self.offers(prefix, log, scan=['openal'], reported=['openal'])[1]), 1)
            self.assertEqual(self.offers(prefix, log, scan=['openal'], reported=['openal'])[1], [])
            # Another prefix has its own answers.
            self.assertTrue(self.offers(Path(temp) / 'other', scan=['openal'], answer=True)[0])

    def test_an_unavailable_component_is_mentioned_once(self):
        with tempfile.TemporaryDirectory() as temp:
            prefix = Path(temp)
            _, asked = self.offers(prefix, scan=['physx'])
            self.assertEqual([title for title, _ in asked], ['Component Not Available'])
            self.assertEqual(self.offers(prefix, scan=['physx'])[1], [])
            self.assertEqual(len(self.offers(prefix, scan=['physx', 'openal'])[1]), 1)

    def test_a_question_nobody_saw_is_asked_again(self):
        with tempfile.TemporaryDirectory() as temp:
            for scan in (['openal'], ['physx']):
                self.offers(Path(temp), scan=scan, answer=None)
                self.assertEqual(len(self.offers(Path(temp), scan=scan)[1]), 1)
            (Path(temp) / 'portwyn-dependencies-answers.json').write_text('{broken')
            self.assertEqual(len(self.offers(Path(temp), scan=['openal'])[1]), 1)

    def test_a_disk_that_fills_up_does_not_stop_the_game(self):
        full = OSError(28, 'full')
        with tempfile.TemporaryDirectory() as temp:
            # Full before the question: nothing is asked, since nothing could be installed.
            with patch.object(Path, 'open', side_effect=full):
                self.assertEqual(self.offers(Path(temp), scan=['openal']), (False, []))
            # Full while the question is open.
            record = deps['record']

            def filling(prefix, event, **fields):
                if event == 'declined':
                    raise full
                record(prefix, event, **fields)
            with patch.dict(deps['offer'].__globals__, record=filling):
                result, asked = self.offers(Path(temp), scan=['openal'])
            self.assertFalse(result)
            self.assertEqual(len(asked), 1)

    def test_a_full_mac_folder_does_not_stop_the_game(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'game.exe').write_bytes(pe(['physxloader.dll']))
            cache = root / 'cache'
            cache.mkdir()
            (cache / 'titles').write_text('not a folder')
            with patch.dict(deps['offer'].__globals__, CACHE=cache):
                self.assertFalse(deps['offer'](root / 'prefix', root / 'game.exe', appid='steam-7'))

    def test_umu_lookup_never_executes_or_flattens_conditions(self):
        recipe = payload.recipe("""
from protonfixes import util
raise Exception('must never execute')
def main():
    util.protontricks('physx')
    util.protontricks('renderer=gdi')
""")
        self.assertEqual(recipe['verbs'], ['physx'])
        self.assertEqual(len(recipe['skipped']), 1)
        branching = payload.recipe("def main():\n    if skip():\n        return\n    util.protontricks('dotnet48')\n")
        self.assertEqual(branching['verbs'], [])
        self.assertEqual(len(branching['skipped']), 1)
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)
            payload.build(ROOT / 'vendor/windows-dependencies', output)
            table = json.loads((output / 'dependency-table.json').read_text())
            self.assertIn('physx', table['steam']['49520']['verbs'])
            self.assertEqual(table['direct']['gtaiv.exe']['verbs'], ['vcrun2012', 'd3dx9'])
            self.assertEqual(table['prerequisites']['dotnet48'], ['dotnet40', 'remove_mono', 'winxp'])
            self.assertEqual(table['prerequisites']['xna40'], ['dotnet40', 'remove_mono', 'winxp'])
            script = (output / 'winetricks').read_text()
            self.assertIn('PORTWYN_DEPS_CHECKSUM_REJECTED', script)
            self.assertIn('PORTWYN_DEPS_CHECKSUM_REQUIRED', script)
            self.assertNotIn('Continue anyway?', script[script.index('w_verify_sha256sum()'):script.index('# verify any kind')])

    def test_selection_skips_installed_and_unknown_title(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            payload.build(ROOT / 'vendor/windows-dependencies', root / 'payload')
            (root / 'prefix/pfx').mkdir(parents=True)
            (root / 'prefix/pfx/winetricks.log').write_text('physx\n')
            globals_ = deps['selection'].__globals__
            with patch.dict(globals_, PAYLOAD=root / 'payload', scan=lambda *a, **_: ({}, [], [])):
                self.assertEqual(deps['selection'](root / 'prefix', root / 'game.exe', appid='49520')['proposals'], {})
                self.assertEqual(deps['selection'](root / 'prefix', root / 'game.exe', appid='999999999')['proposals'], {})
                direct = deps['selection'](root / 'prefix', root / 'GTAIV.exe', appid='480')
                self.assertEqual(set(direct['proposals']), {'vcrun2012', 'd3dx9'})
            with patch.dict(os_environ(), {}, clear=True):
                self.assertFalse(deps['confirm']('headless does not consent'))


def os_environ():
    import os
    return os.environ
