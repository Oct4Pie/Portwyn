"""The A/B selector must remove a previously applied 0008 in either direction."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

from pathlib import Path
import re
import subprocess
import unittest

from tools.lib import patch_manifest

ROOT = Path(__file__).resolve().parents[2]


class FexBufferTests(unittest.TestCase):
    def test_exp11_uses_upstream_processor_count_without_experimental_bridges(self):
        source = (ROOT / 'scripts/build-proton-guest').read_text()
        selection = 'fex_smc_patches=\n' + source.split('fex_smc_patches=\n', 1)[1].split('wine_vao_patch=', 1)[0]
        script = f"set -eu\nproject_dir='{ROOT}'\nprofile=exp11-candidate\ncandidate=1\n"
        script += 'fex_cache_patch="$project_dir/patches/fex/0002-2610-drain-cache-and-account-records.patch"\n'
        script += 'fex_recovery_patch="$project_dir/patches/fex-exp11/0003-damaged-cache-recovery.patch"\n'
        script += selection + '\nprintf "%s\\n" "$fex_smc_patches" "$fex_smc_patches_reversed"\n'
        result = subprocess.run(['sh'], input=script, text=True, capture_output=True, check=True)
        selected, cleanup = result.stdout.strip().splitlines()
        fix = ROOT / 'patches/fex-exp11/0020-upstream-wine-processor-count.patch'
        self.assertIn(str(fix), selected.split())
        self.assertIn(str(fix), cleanup.split())
        zero = ROOT / 'patches/fex-exp11/0021-zero-target-dispatch.patch'
        self.assertEqual(selected.split().count(str(zero)), 1)
        self.assertEqual(cleanup.split().count(str(zero)), 1)
        self.assertIn('0021-zero-target-dispatch.patch',
                      subprocess.check_output([sys.executable, str(ROOT / 'tools/lib/patch_manifest.py'),
                                               'emit', 'build-fex-guest'], text=True))
        self.assertNotIn('/candidates/', selected)
        self.assertIn('0188aff2b51a484caf6f532477ca3b642352d1e1', fix.read_text())

    def test_wine_patches_need_their_fex_half(self):
        source = (ROOT / 'scripts/build-proton-guest').read_text()
        selection = 'fex_smc_patches=\n' + source.split('fex_smc_patches=\n', 1)[1].split('wine_vao_patch=', 1)[0]
        for wine, fex in [('0043-wine-flush-instruction-cache', '0037'), ('0053-wine-write-through-emulator-traps', '0041')]:
            for removed in (False, True):
                with self.subTest(wine=wine, removed=removed):
                    text = selection.replace(f' {fex} ', ' ', 1) if removed else selection
                    self.assertEqual(text != selection, removed)
                    script = f"set -eu\nproject_dir='{ROOT}'\nprofile=exp11-candidate\ncandidate=1\n"
                    script += f'wine_fix_patches=" $project_dir/patches/proton-exp11/{wine}.patch"\n'
                    script += 'fex_cache_patch="$project_dir/patches/fex/0002-2610-drain-cache-and-account-records.patch"\n'
                    script += 'fex_recovery_patch="$project_dir/patches/fex-exp11/0003-damaged-cache-recovery.patch"\n'
                    result = subprocess.run(['sh'], input=script + text, text=True, capture_output=True)
                    self.assertEqual(result.returncode != 0, removed, result.stderr)
                    if removed:
                        self.assertIn(f'needs FEX patch {fex}', result.stderr)

    def test_runtime_records_the_fex_patches_that_proton_applies(self):
        proton = (ROOT / 'scripts/build-proton-guest').read_text()
        runtime = (ROOT / 'scripts/build-runtime-guest').read_text()
        applied = proton.split("test \"$profile\" != exp11-candidate || smc_numbers='", 1)[1].split("'", 1)[0]
        self.assertIn(f'for number in {applied}; do', runtime)

    def test_runtime_records_the_fex_patches_that_linux_programs_get(self):
        applied = [path for path, _, use in patch_manifest.uses('build-fex-guest') if use.get('var') != 'recovery_patch']
        for number in ('0028', 'linux/0032', '0034', '0035', '0045', '0048', '0051', '0055', '0065', '0066', 'linux/0067',
                       'linux/0068', '0069', '0070', '0071', '0072', 'linux/0073', 'linux/0074', '0080', 'linux/0081', '0082', 'linux/0084', 'linux/0085', '0086', '0087', 'linux/0089', '0090'):
            self.assertTrue([path for path in applied if f'/fex-exp11/{number}-' in path], number)
        runtime = (ROOT / 'scripts/build-runtime-guest').read_text()
        record = runtime.split('write_component_patches fex-linux', 1)[1].split('\n    fi', 1)[0]
        self.assertEqual(sorted(re.findall(r'\$project_dir/(patches/\S+\.patch)"', record)), sorted(applied))
        lock = runtime.split('    for patch in 0028-', 1)[1].split('; do', 1)[0]
        fixes = [path.split('/fex-exp11/')[1].removesuffix('.patch') for path, _, use in patch_manifest.uses('build-fex-guest') if 'list' in use]
        self.assertEqual(('0028-' + lock.replace('\\', ' ')).split(), fixes)

    def test_control_changes_inputs_and_keeps_cleanup_complete(self):
        source = (ROOT / 'scripts/build-proton-guest').read_text()
        selection = 'fex_smc_patches=\n' + source.split('fex_smc_patches=\n', 1)[1].split('wine_vao_patch=', 1)[0]
        hashes = []
        for cap in ['128', '512', '', '256']:
            with self.subTest(cap=cap):
                script = f"set -eu\nproject_dir='{ROOT}'\nprofile=fex-2610-candidate\ncandidate=1\n"
                script += 'fex_cache_patch="$project_dir/patches/fex/0002-2610-drain-cache-and-account-records.patch"\n'
                script += 'fex_recovery_patch="$project_dir/patches/fex/0003-2610-damaged-cache-recovery.patch"\n'
                if cap:
                    script += f'PORTWYN_PROTON_FEX_CODE_BUFFER_MIB={cap}\n'
                script += selection + '\nprintf "%s\\n" "$fex_code_buffer_mib" "$fex_smc_patches_sha256" "$fex_smc_patches" "$fex_smc_patches_reversed"\n'
                result = subprocess.run(['sh'], input=script, capture_output=True, text=True)
                if cap == '256':
                    self.assertNotEqual(result.returncode, 0)
                    continue
                self.assertEqual(result.returncode, 0, result.stderr)
                value, digest, selected, reversed_known = result.stdout.strip().splitlines()
                self.assertEqual(value, cap or '512')
                self.assertEqual('0008-2610-' in selected, cap != '128')
                self.assertIn('0008-2610-', reversed_known)
                hashes.append(digest)
        self.assertNotEqual(hashes[0], hashes[1])
        self.assertEqual(hashes[1], hashes[2])


if __name__ == '__main__':
    unittest.main()
