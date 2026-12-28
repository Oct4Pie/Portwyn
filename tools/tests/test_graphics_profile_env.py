import os
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()


ROOT = Path(__file__).resolve().parents[2]
PROFILE_ENV = ROOT / "guest/runtime/graphics-profile-env"


def run_profile(
    lane: str, qualified: str, profile: str = "vkd3d-moltenvk-candidate"
) -> subprocess.CompletedProcess[str]:
    script = f"""
set -eu
PORTWYN_GRAPHICS_PROFILE={profile}
PORTWYN_VULKAN_LANE={lane}
PORTWYN_VULKAN_LANE_QUALIFIED={qualified}
export PORTWYN_GRAPHICS_PROFILE PORTWYN_VULKAN_LANE PORTWYN_VULKAN_LANE_QUALIFIED
. {PROFILE_ENV}
printf 'VK_DRIVER_FILES=%s\n' "$VK_DRIVER_FILES"
printf 'WINEDLLOVERRIDES=%s\n' "${{WINEDLLOVERRIDES-}}"
printf 'VN_PORTWYN_HOST_LANE=%s\n' "${{VN_PORTWYN_HOST_LANE-}}"
"""
    return subprocess.run(
        ("/bin/sh", "-c", script),
        text=True,
        capture_output=True,
        check=False,
        env={"PATH": os.environ.get("PATH", "/usr/bin:/bin")},
    )


class GraphicsProfileEnvironmentTests(unittest.TestCase):
    def test_composed_launch_without_any_configured_lane_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'cmdline').write_text('console=ttyAMA0\n')
            source = root / 'profile'
            source.write_text(PROFILE_ENV.read_text().replace('/proc/cmdline', str(root / 'cmdline')))
            result = subprocess.run(['sh', '-c', '. "$1"', 'profile-test', str(source)],
                env=dict(PATH=os.environ['PATH'], PORTWYN_GRAPHICS_PROFILE='composed'),
                capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn('actual=none:reason=configured-vulkan-lane-missing-or-invalid', result.stderr)
            self.assertNotIn('PORTWYN_GRAPHICS_ROUTES:', result.stderr)

    def test_managed_configs_reach_descendants_of_every_profile_family(self):
        profiles = ('dxvk-kosmickrisp', 'dxvk-moltenvk', 'composed', 'dxmt',
                    'venus-kosmickrisp', 'vkd3d-proton-kosmickrisp',
                    'wine-vkd3d-kosmickrisp', 'vulkan-software', 'wined3d-llvmpipe')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / '.config/portwyn/titles/230410'
            config.mkdir(parents=True)
            dxvk = config / "dxvk config's.conf"
            dxvk.touch()
            (config / 'graphics.json').write_text(json.dumps(dict(
                schema_version=1, dxvk_config_file=dxvk.name, vkd3d_config='dxr')))
            for profile in profiles:
                for explicit in (False, True):
                    with self.subTest(profile=profile, explicit=explicit):
                        env = dict(PATH=os.environ['PATH'], HOME=str(root), SteamAppId='230410',
                                   PORTWYN_STEAM_TOOL_ROOT=str(ROOT / 'guest/runtime'),
                                   PORTWYN_GRAPHICS_PROFILE=profile, PORTWYN_VULKAN_LANE='kosmickrisp')
                        if explicit:
                            env.update(DXVK_CONFIG_FILE='/chosen/user.conf', VKD3D_CONFIG='')
                        result = subprocess.run(
                            ['sh', '-c', '. "$1" || exit $?; /bin/sh -c /usr/bin/env',
                             'config-test', str(PROFILE_ENV)], env=env, cwd=root,
                            text=True, capture_output=True)
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertIn('DXVK_CONFIG_FILE=' + ('/chosen/user.conf' if explicit else str(dxvk.resolve())), result.stdout)
                        self.assertIn('VKD3D_CONFIG=' + ('' if explicit else 'dxr') + '\n', result.stdout)

    def test_stage_reuse_requires_all_draws_and_does_not_change_draw_policy(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / '.config/portwyn/titles/570'
            config.mkdir(parents=True)
            (config / 'graphics.json').write_text(json.dumps(dict(schema_version=1, vkd3d_stage_cache=True)))
            for skip, replay, expected in (('0', 0, '1'), ('1', 0, '0'), (None, 0, '0'), ('0', 1, 'unset')):
                env = dict(PATH=os.environ['PATH'], HOME=directory, SteamAppId='570',
                           PORTWYN_STEAM_TOOL_ROOT=str(ROOT / 'guest/runtime'),
                           PORTWYN_GRAPHICS_PROFILE='composed', PORTWYN_VULKAN_LANE='kosmickrisp')
                if skip is not None:
                    env['VN_PORTWYN_DRAW_SKIP'] = skip
                result = subprocess.run(
                    ['sh', '-c', 'shader_replay=$2; . "$1" || exit $?; /usr/bin/env',
                     'config-test', str(PROFILE_ENV), str(replay)], env=env, text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                child = dict(line.split('=', 1) for line in result.stdout.splitlines() if '=' in line)
                self.assertEqual(child.get('PORTWYN_VKD3D_STAGE_CACHE', 'unset'), expected)
                self.assertEqual(child.get('VN_PORTWYN_DRAW_SKIP'), skip)
                self.assertEqual('all-draws-required' in result.stderr, expected == '0')

    def test_automatic_stage_reuse_is_limited_to_saved_all_draws_route(self):
        with tempfile.TemporaryDirectory() as directory:
            env = dict(PATH=os.environ['PATH'], HOME=directory, PORTWYN_GRAPHICS_PROFILE='composed',
                       PORTWYN_STEAM_TOOL_ROOT=str(ROOT / 'guest/runtime'),
                       PORTWYN_API_D3D12_PROFILE='vkd3d-proton-kosmickrisp',
                       PORTWYN_VULKAN_LANE='kosmickrisp', PORTWYN_GRAPHICS_POLICY_GENERATION='2',
                       PORTWYN_COLD_DRAW_MODE='off', VN_PORTWYN_DRAW_SKIP='0')
            config = Path(directory) / '.config/portwyn/titles/570'
            config.mkdir(parents=True)
            (config / 'graphics.json').write_text(json.dumps(dict(schema_version=1, vkd3d_stage_cache=False)))
            for changes, expected in (
                ({}, '1'),
                (dict(PORTWYN_GRAPHICS_PROFILE='vkd3d-proton-kosmickrisp'), '1'),
                (dict(PORTWYN_GRAPHICS_POLICY_GENERATION=''), 'unset'),
                (dict(PORTWYN_GRAPHICS_PROFILE='dxvk-kosmickrisp'), 'unset'),
                (dict(PORTWYN_API_D3D12_PROFILE='vkd3d-proton-moltenvk'), 'unset'),
                (dict(PORTWYN_COLD_DRAW_MODE='bounded'), 'unset'),
                (dict(VN_PORTWYN_DRAW_SKIP='1'), 'unset'),
                (dict(shader_replay='1'), 'unset'),
                (dict(steam_driver_probe='1'), 'unset'),
                (dict(SteamAppId='570'), '0'),
                (dict(PORTWYN_VKD3D_STAGE_CACHE='trace'), 'trace'),
                (dict(PORTWYN_VKD3D_STAGE_CACHE='0'), '0'),
                (dict(PORTWYN_VKD3D_STAGE_CACHE=''), ''),
            ):
                with self.subTest(changes=changes):
                    result = subprocess.run(
                        ['sh', '-ec', '. "$1"; echo "${PORTWYN_VKD3D_STAGE_CACHE-unset}"',
                         'config-test', str(PROFILE_ENV)], env={**env, **changes}, text=True, capture_output=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout.splitlines()[-1], expected)

    def test_title_config_replay_identity_and_anonymous_appid_fallback(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for appid, value in (('230410', 'dxr'), ('480', 'do-not-inherit')):
                config = root / '.config/portwyn/titles' / appid
                config.mkdir(parents=True)
                (config / 'graphics.json').write_text(json.dumps(dict(schema_version=1, vkd3d_config=value)))
            env = dict(PATH=os.environ['PATH'], HOME=str(root),
                       PORTWYN_STEAM_TOOL_ROOT=str(ROOT / 'guest/runtime'),
                       PORTWYN_GRAPHICS_PROFILE='dxvk-kosmickrisp', PORTWYN_VULKAN_LANE='kosmickrisp')
            for setup, extra, expected in (
                    ('shader_replay=1; title_storage_id=230410;', dict(SteamAppId='7', STEAM_COMPAT_APP_ID='230410'), 'dxr'),
                    ("title_storage_id='';", dict(SteamAppId='480'), 'unset')):
                result = subprocess.run(
                    ['sh', '-c', setup + ' . "$1" || exit $?; printf "CONFIG=%s\\n" "${VKD3D_CONFIG-unset}"',
                     'config-test', str(PROFILE_ENV)], env=dict(env, **extra), text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn('CONFIG=' + expected, result.stdout)

    def test_bad_managed_config_is_reported_and_does_not_stop_the_app(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / '.config/portwyn/titles/230410'
            config.mkdir(parents=True)
            (config / 'graphics.json').write_text(json.dumps(dict(schema_version=1, dxvk_config_file='missing')))
            result = subprocess.run(
                ['sh', '-c', '. "$1"', 'config-test', str(PROFILE_ENV)],
                env=dict(PATH=os.environ['PATH'], HOME=str(root), SteamAppId='230410',
                         PORTWYN_STEAM_TOOL_ROOT=str(ROOT / 'guest/runtime'),
                         PORTWYN_GRAPHICS_PROFILE='dxvk-kosmickrisp', PORTWYN_VULKAN_LANE='kosmickrisp'),
                text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('PORTWYN_GRAPHICS_TITLE_CONFIG_IGNORED:appid=230410:', result.stderr)
            self.assertIn('PORTWYN_GRAPHICS_PROFILE:dxvk', result.stdout)

    def test_zink_desktop_rejects_saved_classic_gl_on_every_process_route(self):
        for profile in ('composed', 'dxmt', 'dxvk-kosmickrisp', 'dxvk-moltenvk',
                        'vkd3d-proton-kosmickrisp', 'wine-vkd3d-kosmickrisp',
                        'venus-kosmickrisp', 'vulkan-software', 'wined3d-llvmpipe'):
            for apis in ('', 'd3d11', 'd3d12'):
                for gl in ('wined3d-gl', 'opengl-virgl', 'virgl-cgl'):
                    with self.subTest(profile=profile, apis=apis, gl=gl):
                        result = subprocess.run(
                            ['sh', '-c', '. "$1"; status=$?; echo "status=$status"; exit "$status"',
                             'profile-test', str(PROFILE_ENV)],
                            env=dict(PATH=os.environ['PATH'], PORTWYN_GRAPHICS_PROFILE=profile,
                                     PORTWYN_DESKTOP_PROFILE='opengl-zink-kosmickrisp',
                                     PORTWYN_VULKAN_LANE='kosmickrisp', PORTWYN_PROCESS_APIS=apis,
                                     PORTWYN_API_OPENGL_PROFILE=gl),
                            text=True, capture_output=True)
                        self.assertEqual(result.returncode, 2, result.stderr)
                        self.assertIn('classic-virgl-export-unavailable-on-zink-desktop', result.stderr)
                        self.assertNotIn('PORTWYN_GRAPHICS_ROUTES:', result.stderr)

    def test_direct_profiles_on_zink_desktop_install_helpers_and_keep_their_vulkan_device(self):
        profiles = {
            'dxvk-moltenvk': ('moltenvk', 'virtio'),
            'dxvk-kosmickrisp': ('kosmickrisp', 'virtio'),
            'venus-moltenvk': ('moltenvk', 'virtio'),
            'venus-kosmickrisp': ('kosmickrisp', 'virtio'),
            'vkd3d-proton-moltenvk': ('moltenvk', 'virtio'),
            'vkd3d-proton-kosmickrisp': ('kosmickrisp', 'virtio'),
            'wine-vkd3d-moltenvk': ('moltenvk', 'virtio'),
            'wine-vkd3d-kosmickrisp': ('kosmickrisp', 'virtio'),
            'vulkan-software': (None, 'lvp'),
            'vkd3d-proton-lavapipe': (None, 'lvp'),
            'wine-vkd3d-lavapipe': (None, 'lvp'),
        }
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'profile'
            # Adapt only the absent guest artifact check. Keep the real loader
            # selections so a no-op guard cannot satisfy the descendant check.
            source.write_text(PROFILE_ENV.read_text().replace(
                'test -r "$zink_root/artifacts.sha256" &&',
                'true &&').replace(
                '(cd / && sha256sum -c "$zink_root/artifacts.sha256")',
                'true'))
            for desktop in ('opengl-zink-moltenvk', 'opengl-zink-kosmickrisp'):
                for profile, (lane, icd) in profiles.items():
                    for saved in (None, 'opengl-zink-moltenvk',
                                  'opengl-zink-kosmickrisp', 'opengl-software'):
                        with self.subTest(desktop=desktop, profile=profile, saved=saved):
                            env = dict(PATH=os.environ['PATH'], HOME=directory,
                                       PORTWYN_GRAPHICS_PROFILE=profile,
                                       PORTWYN_DESKTOP_PROFILE=desktop,
                                       PORTWYN_VULKAN_LANE='kosmickrisp',
                                       MESA_LOADER_DRIVER_OVERRIDE='virtio_gpu',
                                       GALLIUM_DRIVER='virgl',
                                       LD_LIBRARY_PATH='/opt/portwyn/zink/lib/aarch64-linux-gnu:/fixture/lib')
                            if saved is not None:
                                env['PORTWYN_API_OPENGL_PROFILE'] = saved
                            result = subprocess.run(
                                ['sh', '-c', '. "$1" || exit $?; /bin/sh -c /usr/bin/env',
                                 'helper-route', str(source)],
                                env=env, capture_output=True, text=True)
                            self.assertEqual(result.returncode, 0, result.stderr)
                            software_gl = saved == 'opengl-software' or profile == 'wine-vkd3d-lavapipe'
                            expected_gl = 'llvmpipe' if software_gl else 'zink'
                            self.assertIn('GALLIUM_DRIVER=' + expected_gl + '\n', result.stdout)
                            self.assertIn('MESA_LOADER_DRIVER_OVERRIDE=' + expected_gl + '\n', result.stdout)
                            self.assertIn('VK_DRIVER_FILES=/usr/share/vulkan/icd.d/' + icd + '_icd.json\n',
                                          result.stdout)
                            if lane is not None:
                                self.assertIn('VN_PORTWYN_HOST_LANE=' + lane + '\n', result.stdout)
                            requested = saved or desktop
                            device = 'none' if software_gl else (lane or 'lavapipe')
                            self.assertIn('PORTWYN_GRAPHICS_HELPER_OPENGL:requested=' + requested
                                          + ':actual=' + expected_gl + ':vulkan-device=' + device + ':',
                                          result.stderr)
                            if software_gl:
                                self.assertIn('LD_LIBRARY_PATH=/fixture/lib\n', result.stdout)
                                self.assertNotIn('LIBGL_DRIVERS_PATH=', result.stdout)
                                if requested != 'opengl-software':
                                    self.assertIn('opengl=' + requested + '->llvmpipe:reason='
                                                  'wine-d3d12-cpu-adapter-needs-software-gl', result.stderr)
                            else:
                                requested_device = requested.rsplit('-', 1)[-1]
                                if requested_device != device:
                                    self.assertIn('opengl:vulkan-device=' + requested_device + '->' + device
                                                  + ':reason=direct-profile-one-vulkan-device-per-process',
                                                  result.stderr)
                                else:
                                    self.assertNotIn('direct-profile-one-vulkan-device-per-process', result.stderr)

    def test_direct_profile_cannot_fall_back_to_classic_gl_when_helpers_are_disabled(self):
        for saved, reason in (('', 'no-policy-for-helper-opengl'),
                              ('unknown-gl', 'unsupported-helper-opengl')):
            with self.subTest(saved=saved):
                result = subprocess.run(
                    ['sh', '-c', '. "$1"', 'helper-route', str(PROFILE_ENV)],
                    env=dict(PATH=os.environ['PATH'], PORTWYN_GRAPHICS_PROFILE='dxvk-kosmickrisp',
                             PORTWYN_DESKTOP_PROFILE='opengl-zink-kosmickrisp',
                             PORTWYN_VULKAN_LANE='kosmickrisp', PORTWYN_API_OPENGL_PROFILE=saved),
                    capture_output=True, text=True)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(reason, result.stderr)

    def test_zink_desktop_can_start_to_repair_an_incompatible_saved_game_route(self):
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory) / 'profile'
            profile.write_text(PROFILE_ENV.read_text().replace(
                'portwyn_select_zink() {', 'portwyn_select_zink() {\n    return 0'))
            result = subprocess.run(
                ['sh', '-c', '. "$1"', 'profile-test', str(profile)],
                env=dict(PATH=os.environ['PATH'], PORTWYN_GRAPHICS_PROFILE='opengl-zink-kosmickrisp',
                         PORTWYN_DESKTOP_PROFILE='opengl-zink-kosmickrisp',
                         PORTWYN_VULKAN_LANE='kosmickrisp', PORTWYN_API_OPENGL_PROFILE='wined3d-gl'),
                text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_normal_profile_drops_dump_directory_but_explicit_diagnostics_survive(self):
        for extra, expected in (({}, 'unset'), ({'PORTWYN_CRASH_DIAGNOSTICS': '1'}, '/dumps'),
                                ({'PORTWYN_MSC_CAPTURE_SESSION': 'private'}, '/dumps')):
            with self.subTest(extra=extra):
                result = subprocess.run(
                    ['sh', '-c', '. "$1" || exit $?; printf "%s" "${PORTWYN_KK_MSC_DUMP_DIR-unset}"',
                     'profile-test', str(PROFILE_ENV)],
                    env=dict(PATH=os.environ['PATH'], PORTWYN_GRAPHICS_PROFILE='dxvk-kosmickrisp',
                             PORTWYN_VULKAN_LANE='kosmickrisp', PORTWYN_KK_MSC_DUMP_DIR='/dumps', **extra),
                    text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.splitlines()[-1], expected)

    def test_failed_dxmt_install_stops_even_in_an_or_list(self):
        with tempfile.TemporaryDirectory() as temporary:
            tool = Path(temporary)
            adapter = tool / 'portwyn-proton-steam'
            for status in (0, 3):
                adapter.write_text(f'import sys\nprint(sys.argv[1:])\nsys.exit({status})\n')
                result = subprocess.run(['sh', '-c',
                    '. "$1"; WINEDLLOVERRIDES=before; portwyn_install_dxmt_prefix || exit $?; echo "$WINEDLLOVERRIDES"',
                    'profile-test', str(PROFILE_ENV)],
                    env=dict(PATH=os.environ['PATH'], PORTWYN_GRAPHICS_PROFILE='dxmt', PORTWYN_VULKAN_LANE='kosmickrisp',
                             PORTWYN_STEAM_TOOL_ROOT=str(tool)), capture_output=True, text=True)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertIn("['prepareprefix']", result.stdout)
                self.assertEqual('nptunix=b' in result.stdout.splitlines()[-1], status == 0)

    def test_native_opengl_proof_does_not_require_direct3d_libraries(self):
        source = (ROOT / "guest/runtime/portwyn-runtime-init").read_text()
        start = source.index('    if test "$status" = 0 && {')
        end = source.index('    if test "$status" = 0 && test "$d3d12_candidate" = 1;', start)
        script = 'status=0; graphics_profile=wined3d-zink-kosmickrisp; workload_api=$1; proton_log=$2\n'
        script += source[start:end] + '\nexit "$status"\n'
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "proton.log"
            for api, dlls, expected in (
                ("opengl", ("opengl32",), 0),
                ("opengl", ("d3d11", "wined3d", "dxgi"), 125),
                ("d3d11", ("opengl32",), 125),
                ("d3d11", ("d3d11", "wined3d", "dxgi"), 0),
            ):
                for prefix_dir in ("system32", "syswow64"):
                    with self.subTest(api=api, dlls=dlls, prefix_dir=prefix_dir):
                        log.write_text('\n'.join(
                            f'0024:trace:loaddll:build_module Loaded L"C:\\\\windows\\\\{prefix_dir}\\\\{dll}.dll" at 12340000: builtin'
                            for dll in dlls
                        ))
                        result = subprocess.run(("/bin/sh", "-c", script, "proof", api, str(log)),
                                                capture_output=True, text=True, check=False)
                        self.assertEqual(result.returncode, expected, result.stdout + result.stderr)

    def test_candidate_observation_accepts_wine_paths_and_requires_native_pairing(self):
        source = (ROOT / "guest/runtime/portwyn-runtime-init").read_text()
        start = source.index('    if test "$status" = 0 && test "$d3d12_candidate" = 1; then')
        end = source.index('    if test "$status" = 0 && test "$wine_vkd3d" = 1;', start)
        script = 'status=0; d3d12_candidate=1; proton_log=$1\n' + source[start:end]
        script += '\nexit "$status"\n'
        native = '\n'.join(
            '0024:trace:loaddll:build_module Loaded L"C:\\\\windows\\\\system32\\\\'
            + dll + '.dll" at 00006FFFFB000000: native'
            for dll in ("d3d12", "d3d12core", "dxgi")
        ) + '\n'
        cases = (
            (native, True),
            (native.replace('\\\\', '\\'), True),
            (native.replace('dxgi.dll" at 00006FFFFB000000: native',
                            'dxgi.dll" at 00006FFFFB000000: builtin'), False),
            (native.replace('d3d12core.dll', 'other.dll'), False),
            (native.replace('d3d12.dll', 'faked3d12.dll'), False),
        )
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "proton.log"
            for content, accepted in cases:
                with self.subTest(accepted=accepted, content=content):
                    log.write_text(content)
                    result = subprocess.run(
                        ("/bin/sh", "-c", script, "observation-test", str(log)),
                        capture_output=True, text=True, check=False,
                    )
                    self.assertEqual(result.returncode, 0 if accepted else 125)
                    self.assertIn("PORTWYN_VKD3D_CANDIDATE_LOADED:1" if accepted
                                  else "PORTWYN_VKD3D_CANDIDATE_NOT_OBSERVED", result.stdout)

    def test_vkd3d_candidate_selects_native_dxgi_and_explicit_vulkan_route(self):
        result = run_profile("moltenvk", "1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "VK_DRIVER_FILES=/usr/share/vulkan/icd.d/virtio_icd.json",
            result.stdout,
        )
        self.assertIn("WINEDLLOVERRIDES=dxgi=n\n", result.stdout)

    def test_vkd3d_candidate_rejects_unqualified_host_lane(self):
        result = run_profile("moltenvk", "0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            "PORTWYN_GRAPHICS_PROFILE_REJECTED:requested="
            "vkd3d-moltenvk-candidate:actual=none:reason=vulkan-lane-unqualified",
            result.stderr,
        )

    def test_vkd3d_candidate_rejects_other_driver_lane(self):
        result = run_profile("kosmickrisp", "1")
        self.assertNotEqual(result.returncode, 0)

    def test_kosmickrisp_candidate_requires_its_qualified_host_lane(self):
        result = run_profile("kosmickrisp", "1", "vkd3d-kosmickrisp-candidate")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("WINEDLLOVERRIDES=dxgi=n\n", result.stdout)
        for lane, qualified in (("moltenvk", "1"), ("kosmickrisp", "0")):
            result = run_profile(lane, qualified, "vkd3d-kosmickrisp-candidate")
            self.assertNotEqual(result.returncode, 0)

    def test_wine_vkd3d_uses_builtin_dlls_on_matching_lane(self):
        result = run_profile("kosmickrisp", "1", "wine-vkd3d-kosmickrisp")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("WINEDLLOVERRIDES=d3d12,d3d12core,dxgi=b", result.stdout)
        self.assertIn(
            "VK_DRIVER_FILES=/usr/share/vulkan/icd.d/virtio_icd.json", result.stdout
        )

    def test_production_vulkan_profiles_choose_context_lane_independent_of_boot(self):
        for profile in ("dxvk", "wine-vkd3d"):
            for lane, boot in (("moltenvk", "kosmickrisp"), ("kosmickrisp", "moltenvk")):
                result = run_profile(boot, "0", f"{profile}-{lane}")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"VN_PORTWYN_HOST_LANE={lane}\n", result.stdout)


if __name__ == "__main__":
    unittest.main()
