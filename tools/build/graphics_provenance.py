#!/usr/bin/env python3
"""Fail closed on stale graphics patches before packaging host or guest bytes.

Existing component locks are build records, not proof that today's patch stack
was used. Compare their digests with the selected recipe, then verify the actual
artifacts. Paths in old locks may name another checkout; a patch is identified
by its repository-relative name and diff-body SHA-256 (tools/lib/patch_identity.py),
never its mtime, absolute directory or header text. Locks written before patch
identities recorded whole-file hashes and read as stale.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import posixpath
import re
import subprocess
import sys
import tempfile
import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.build.runtime_requirement import read_package_manifest
from tools.lib import patch_identity, patch_manifest
from tools.graphics import shader_runtime

ROOT = Path(__file__).resolve().parents[2]
HEX = re.compile(r"(?<![a-f0-9])[a-f0-9]{64}(?![a-f0-9])")
VENUS_EXPERIMENTS = (
    '0038-venus-internal-present-marker.patch',
    '0039-venus-short-ring-idle.patch',
)


def sha(path: Path) -> str:
    h = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


def pid(path: Path) -> str:
    """Identity of a recipe input: a patch's diff body, any other file whole."""
    return patch_identity.sha256(path)


def tracked_patches(untracked: bool = False) -> list[Path]:
    # An extracted source archive can sit inside an unrelated checkout.
    # Its own manifests must account for every patch, even in developer mode.
    if not (ROOT / '.git').exists():
        manifests = patch_manifest.load(ROOT)
        expected = {ROOT / 'patches' / project / entry['file']: entry['digest']
                    for project, data in manifests.items() for entry in data.get('patch', [])
                    if entry['file'].endswith('.patch')}
        actual = sorted((ROOT / 'patches').rglob('*.patch'))
        if not actual or set(actual) != expected.keys():
            raise ValueError('source archive patch inventory differs from the manifests')
        for path in actual:
            if path.is_symlink() or not path.is_file() or pid(path) != expected[path]:
                raise ValueError(f'source archive patch mismatch: {path.name}')
        return actual
    # A candidate built from the checkout may record a patch that is not yet
    # committed (but not ignored); it still names a real file with a known hash.
    extra = ['--others', '--exclude-standard'] if untracked else []
    return [ROOT / name for name in subprocess.check_output(
        ['git', '-C', str(ROOT), 'ls-files', '--cached', *extra, 'patches/*.patch'],
        text=True).splitlines()]


def recipe_patches(builder: str) -> list[Path]:
    """The patches the default recipe of `builder` applies, from the manifests."""
    exclude = ()
    if builder == 'build-dxvk-compat':
        # Only the product-pin comparison profiles apply these.
        exclude = ('0005-dxvk-reject-unsupported-pipeline-statistics.patch',
                   '0008-dxvk-flush-cache-on-last-reference.patch',
                   '0004-presenter-deadline-wait.patch',
                   '0024-dxvk-drain-partial-cache-batch.patch')
    found = [(use.get('order', 0), f"patches/{project}/{patch['file']}")
             for project, data in patch_manifest.load(ROOT).items()
             for patch in data.get('patch', []) if patch['state'] == 'applied'
             for use in patch.get('use', []) if use['builder'] == builder]
    return list(dict.fromkeys(ROOT / name for _, name in sorted(found) if Path(name).name not in exclude))


# Host component: builder, lock file, source pin and the other files its lock names.
HOST_COMPONENTS = {
    'virglrenderer': ('build-venus-host', 'portwyn-artifacts.lock', 'revision', (
        'tools/portwyn_compilation_policy.h', 'tools/portwyn_host_compilation_policy.h',
        'tools/portwyn_thread_qos.h')),
    'kosmickrisp': ('build-kosmickrisp-host', 'build.lock', 'mesa_revision', (
        'tools/build/kk_entrypoints.py', 'tools/msc_compile_worker.c')),
    'moltenvk': ('build-moltenvk-host', 'build.lock', 'revision', ()),
    'epoxy': ('build-epoxy-host', 'build.lock', 'revision', ()),
    'dxmt': ('build-dxmt-host', 'build.lock', 'revision', ()),
    'vulkan-loader': ('build-vulkan-loader-host', 'build.lock', 'loader_revision', ()),
    'virgl-cgl': ('build-virgl-cgl-host', 'build.lock', 'revision', ('tools/portwyn_thread_qos.h',)),
}
SOURCED = re.compile(r'^\s*\. "\$project_dir/([\w./-]+)"', re.MULTILINE)
NAMED = re.compile(r'\$project_dir/((?:tools|config)/[\w./-]+\.(?:h|c|m|json|txt))\b')


def recipe(builder: str) -> str:
    """One hash of all that decides a build: ordered patches, pins, flags and named files.

    The builder and the scripts it sources count without comments and blank lines.
    """
    scripts, named = [patch_manifest.builder_path(builder, ROOT)], set()
    for script in scripts:
        text = script.read_text()
        scripts += [path for name in SOURCED.findall(text) if (path := ROOT / name) not in scripts]
        named |= {ROOT / name for name in NAMED.findall(text)}
    named |= {ROOT / name for known, _, _, extra in HOST_COMPONENTS.values() if known == builder for name in extra}
    lines = [f'{path.relative_to(ROOT)} {pid(path)}' for path in [*recipe_patches(builder), *sorted(named)]]
    for script in scripts:
        lines += [line for raw in script.read_text().splitlines()
                  if (line := raw.strip()) and not line.startswith('#')]
    return hashlib.sha256('\n'.join(lines).encode()).hexdigest()


def check_component(name: str, lock: Path) -> dict:
    """The one rule for a host component: its lock names this tree's patches, pins and flags, no others."""
    builder, _, source_key, extra = HOST_COMPONENTS[name]
    required = [*recipe_patches(builder), *(ROOT / path for path in extra)]
    record = check_lock(name, lock, required)
    current = {pid(path) for path in required}
    foreign = [line.strip()[:120] for line in record['lock_text'].splitlines()
               if '.patch' in line or 'patch_sha256' in line
               if set(HEX.findall(line)) - current]
    if foreign:
        raise ValueError(f'{name}: {lock} has a patch this recipe does not apply: {foreign[0]}')
    pin = re.search(rf'^{source_key}=([a-f0-9]{{40}})$',
                    patch_manifest.builder_path(builder, ROOT).read_text(), re.MULTILINE)
    if pin is None or pin[1] not in record['lock_text']:
        raise ValueError(f'{name}: build lock does not match current source pin')
    if recipe(builder) not in HEX.findall(record['lock_text']):
        raise ValueError(f'{name}: {lock} was built with other pins or flags; run {builder}')
    record.update(source_revision=pin[1], builder=builder)
    return record


def check_lock(name: str, lock: Path, required: list[Path]) -> dict:
    text = lock.read_text()
    hashes = set(HEX.findall(text))
    if name == 'embedded guest venus':
        for trial in VENUS_EXPERIMENTS:
            if trial in text or pid(ROOT / 'patches/mesa' / trial) in hashes:
                raise ValueError(f'{name}: experimental Venus patch {trial} in {lock}')
    missing = [str(p.relative_to(ROOT)) for p in required if pid(p) not in hashes]
    if missing:
        raise ValueError(f'{name}: stale build {lock}; rebuild with current patches: {", ".join(missing)}')
    # Record a local patch validated above even before it enters the index.
    # Two projects can carry the same change; this component has its own.
    own = {pid(p) for p in required}
    patches = {str(p.relative_to(ROOT)): digest for p in tracked_patches(untracked=True)
               if (digest := pid(p)) in hashes and (p in required or digest not in own)}
    return {'lock_sha256': sha(lock), 'lock_text': text, 'patches': patches,
            'patch_set_sha256': hashlib.sha256(json.dumps(patches, sort_keys=True).encode()).hexdigest()}


def check_artifacts(manifest: Path, base: Path) -> dict:
    records = {}
    for line in manifest.read_text().splitlines():
        digest, name = line.split(maxsplit=1)
        path = Path(name.lstrip('*'))
        if not path.is_absolute():
            path = base / path
        if sha(path) != digest:
            raise ValueError(f'graphics artifact changed: {path}')
        records[str(path)] = digest
    if not records:
        raise ValueError(f'empty graphics artifact manifest: {manifest}')
    return records


def check_renderer_artifacts(lock: Path, directory: Path) -> dict:
    records = {}
    lines = lock.read_text().splitlines()
    for relative in ('src/libvirglrenderer.1.dylib', 'server/virgl_render_server'):
        path = directory / relative
        matches = [line.split(maxsplit=1)[0] for line in lines
                   if re.fullmatch(r'[a-f0-9]{64}  ' + re.escape(str(path)), line)]
        if len(matches) != 1 or sha(path) != matches[0]:
            raise ValueError(f'renderer artifact missing or changed: {path}')
        records[str(path)] = matches[0]
    return records


def check_built(name: str, directory: Path) -> dict:
    """check_component, and the built files are the ones the lock was written for."""
    lock = directory / HOST_COMPONENTS[name][1]
    record = check_component(name, lock)
    if name == 'virglrenderer':
        artifacts = check_renderer_artifacts(lock, directory)
    elif name == 'dxmt':
        artifact = directory / 'lib/libdxmt-native.dylib'
        digest = json.loads(lock.read_text())['artifact_sha256']
        if sha(artifact) != digest:
            raise ValueError(f'graphics artifact changed: {artifact}')
        artifacts = {str(artifact): digest}
    else:
        artifacts = check_artifacts(directory / 'artifacts.sha256', directory)
    record['artifacts'] = artifacts
    return record


def host(virgl: Path, kk: Path, mvk: Path, cgl: Path | None = None) -> dict:
    runtime = ROOT / 'build/runtime'
    directories = {'virglrenderer': virgl, 'kosmickrisp': kk, 'moltenvk': mvk, 'epoxy': runtime / 'epoxy',
                   'dxmt': runtime / 'dxmt', 'vulkan-loader': kk / 'loader'}
    if cgl:
        directories['virgl-cgl'] = cgl
    result = {name: check_built(name, directory) for name, directory in directories.items()}
    return {'schema_version': 1, 'components': result}


GUEST_GRAPHICS = ('venus', 'zink', 'zink-desktop', 'neptune', 'proton',
                  'vkd3d-proton', 'wine-vkd3d', 'dxvk-compat', 'legacy-compat')


def guest_patch_index() -> dict[tuple[str, str], Path]:
    # A local candidate can be built before git add. Two component series
    # can also use the same filename for different patches.
    return {(p.name, pid(p)): p for p in tracked_patches(untracked=True)}


def check_guest_record(record: dict) -> None:
    known = guest_patch_index()
    components = record['components']
    if record.get('schema_version') != 1 or not {'venus', 'zink'} <= components.keys():
        raise ValueError('guest graphics provenance must identify Venus and Zink')
    venus = recipe_patches('build-venus-guest')
    if any(p['id'] in VENUS_EXPERIMENTS for p in components['venus'].get('patches', [])):
        raise ValueError('guest Venus: experimental Venus patch in runtime manifest')
    stable_pin = re.search(
        r'guest_mesa_stable_revision=(\w+)', (ROOT / 'config/guest-mesa-stable.env').read_text())[1]
    baseline_pin = re.search(r'mesa_revision=([a-f0-9]{40})',
                             (ROOT / 'scripts/build/guest/build-venus-guest').read_text())[1]
    pin = components['venus']['source_revision']
    if pin not in (stable_pin, baseline_pin):
        raise ValueError('guest Venus: unknown source revision; rebuild with the current pin')
    stable = pin == stable_pin
    omit = '0010-upstream-venus-tls-unload.patch' if stable else '0011-upstream-venus-sync-fd-signal-payload.patch'
    venus = [p for p in venus if p.name != omit and (
        'zink-desktop' in components or p.name[:4] not in ('0007', '0008'))]
    for name, component in components.items():
        if name == 'proton':
            allowed = set(re.findall(r'^\s*revision=([a-f0-9]{40})$',
                                     (ROOT / 'scripts/build-proton-guest').read_text(), re.MULTILINE))
            if component.get('source_revision') not in allowed:
                raise ValueError('guest Proton: stale source pin')
        if name == 'neptune':
            current = re.search(r'write_component neptune ([a-f0-9]{40})',
                                (ROOT / 'scripts/build-runtime-guest').read_text())[1]
            if component.get('source_revision') != current:
                raise ValueError('guest Neptune: stale source pin')
        hashes = {p['sha256'] for p in component.get('patches', [])}
        required = venus if name == 'venus' else []
        # The runtime assembler defines the frozen Proton/Neptune patch set,
        # including both Neptune ABIs. Do not consult a developer's in-progress
        # build-neptune-guest overrides when validating a frozen user runtime.
        if name not in ('venus', 'zink'):
            recipe = (ROOT / 'scripts/build-runtime-guest').read_text().replace('\\\n', ' ')
            for args in re.findall(r'write_component_patches ' + re.escape(name) + r'\s+([^\n]+)', recipe):
                required += [ROOT / p for p in re.findall(r'patches/[\w./-]+\.patch', args)]
        if name == 'proton':
            proton_recipe = (ROOT / 'scripts/build-proton-guest').read_text()
            stable_proton = re.search(r'^revision=([a-f0-9]{40})$', proton_recipe, re.MULTILINE)[1]
            exp11 = re.search(r'exp11-candidate\)(.*?);;', proton_recipe, re.DOTALL)
            exp11_proton = re.search(r'revision=([a-f0-9]{40})', exp11[1])[1] if exp11 else None
            stable_patches = {'0008-dxvk-flush-cache-on-last-reference.patch',
                              '0005-legacy-limiter-deadline-wait.patch',
                              '0023-vkd3d-bounded-frame-overlap.patch'}
            exp11_patches = {'0024-dxvk-drain-partial-cache-batch.patch',
                             '0004-presenter-deadline-wait.patch',
                             '0023-vkd3d-overlap-frame-limiter.patch',
                             '0025-vkd3d-frame-deadline-wait.patch',
                             '0026-wine-register-first-socket-completion.patch',
                             '0027-wine-coalesce-x11-iconify.patch',
                             '0028-wine-follow-fullscreen-output-resize.patch',
                             '0029-wine-nearest-scaling-whole-ratios.patch',
                             '0030-winebus-idle-controller-wait.patch',
                             '0031-winewayland-vulkan-parent-and-scale.patch',
                             '0032-vkd3d-reuse-independent-stages.patch',
                             '0038-wine-cheaper-arm64ec-calls.patch',
                             '0039-upstream-vkd3d-common-state-transitions.patch',
                             '0040-wine-backports.patch',
                             '0041-wine-free-emulator-stack.patch',
                             '0042-wine-retry-reads-into-code-pages.patch',
                             '0043-wine-flush-instruction-cache.patch',
                             '0044-wine-flush-when-notification-list-is-full.patch',
                             '0045-wine-skip-empty-wait-queues.patch',
                             '0046-wine-arm64-string-functions.patch',
                             '0047-wine-scan-each-import-once.patch',
                             '0048-wine-audio-and-source-reader-fixes.patch',
                             '0049-wine-registry-flush-size.patch',
                             '0050-wine-window-app-id.patch',
                             '0051-wine-missing-memory-budget.patch',
                             '0053-wine-write-through-emulator-traps.patch',
                             '0054-wine-client-surface-double-free.patch',
                             '0055-wine-keep-32-bit-alerts.patch',
                             '0056-wine-fullscreen-monitors-support.patch',
                             '0057-wine-scan-imports-with-a-list.patch',
                             '0060-wine-internal-paint-count.patch',
                             '0061-wine-keyed-mutex-semaphore-values.patch',
                             '0062-upstream-heap-delay-games.patch',
                             '0063-upstream-flipped-text-and-except-target.patch',
                             '0064-wine-keep-x87-state-in-contexts.patch',
                             '0065-wine-pause-stopped-recordings.patch',
                             '0066-wine-protect-large-ranges-faster.patch',
                             '0006-upstream-fixes.patch',
                             '0007-d3d9-fixes-and-automatic-limit.patch',
                             '0008-upstream-december-fixes.patch'}
            fex2610_patches = {'0009-dxvk-seq-cst-cache-flush.patch'}
            revision = component['source_revision']
            if revision == stable_proton:
                omit = exp11_patches | fex2610_patches
            elif revision == exp11_proton:
                omit = stable_patches | fex2610_patches
            else:
                omit = stable_patches | exp11_patches
            required = [p for p in required if p.name not in omit]
            if any(p['id'] in omit for p in component.get('patches', [])):
                raise ValueError('guest Proton: patch belongs to a different source pin')
        if name == 'zink':
            if component.get('source_revision') != pin:
                raise ValueError('guest Zink: source revision differs from the selected Mesa pin')
            required = recipe_patches('build-zink-guest')
            required = [p for p in required if p.name[:4] not in ('0004', '0006') and (
                not stable or p.name[:4] != '0009')]
        if name == 'zink-desktop' and not stable:
            # The 26.2.3 desktop doesn't build the stable pin's slab change.
            slab = '0012-zink-mappable-slab-alignment.patch'
            required = [p for p in required if p.name != slab]
            if any(p['id'] == slab for p in component.get('patches', [])):
                raise ValueError('guest zink-desktop: slab patch belongs to a different source pin')
        if name == 'dxvk-compat':
            required = recipe_patches('build-dxvk-compat')
            current = re.search(r'^revision=([a-f0-9]{40})$',
                                (ROOT / 'scripts/build/guest/build-dxvk-compat').read_text(), re.MULTILINE)[1]
            if component.get('source_revision') != current:
                raise ValueError('guest compatibility DXVK: stale source pin')
        missing = [str(p.relative_to(ROOT)) for p in required if pid(p) not in hashes]
        if missing:
            raise ValueError(f'guest {name}: stale seed; missing current patches: {missing}')
        for patch in component.get('patches', []):
            if (patch['id'], patch['sha256']) not in known:
                raise ValueError(f'guest {name}: unknown or changed patch: {patch}')
    proton = components.get('proton', {})
    links = proton.get('submodules_lock_text', '')
    link_pins = proton.get('submodule_revisions', {})
    for name, path in (('wine-vkd3d', 'wine'), ('vkd3d-proton', 'vkd3d-proton')):
        if name in components and (links or link_pins):
            revision = re.search(r'^\s*([a-f0-9]{40}) ' + re.escape(path) + r' ', links, re.MULTILINE)
            pin = revision[1] if revision else link_pins.get(path)
            if components[name]['source_revision'] != pin:
                raise ValueError(f'guest {name}: source differs from the bundled Proton gitlink')
    if 'distribution_packages' in record:
        recipe = (ROOT / 'tools/containers/runtime-arm64.Dockerfile').read_text()
        for name in ('libgl1-mesa-dri', 'mesa-vulkan-drivers', 'libvulkan1'):
            version = re.search(re.escape(name) + r'=([^\s\\]+)', recipe)[1]
            if record['distribution_packages'].get(name, {}).get('Version') != version:
                raise ValueError(f'guest {name}: stale distribution graphics package')


def guest_tree(stage: Path) -> dict:
    manifest = tomllib.loads((stage / 'usr/local/share/portwyn/runtime-manifest.toml').read_text())
    result = {}
    for name in GUEST_GRAPHICS:
        component = manifest.get('components', {}).get(name)
        if component is None:
            continue
        for artifact in component.get('artifacts', []):
            if sha(stage / artifact['path'].lstrip('/')) != artifact['sha256']:
                raise ValueError(f'guest {name}: artifact changed: {artifact["path"]}')
        result[name] = component
    backends = manifest.get('backends', {})
    for backend in backends.values():
        for artifact in backend.get('artifacts', []):
            if sha(stage / artifact['path'].lstrip('/')) != artifact['sha256']:
                raise ValueError(f'guest backend artifact changed: {artifact["path"]}')
    record = {'schema_version': 1, 'components': result, 'backends': backends}
    check_guest_record(record)
    for component in result.values():
        patches = {p['id']: p['sha256'] for p in component.get('patches', [])}
        component['patch_set_sha256'] = hashlib.sha256(json.dumps(patches, sort_keys=True).encode()).hexdigest()
    return record


def resolve_seed_path(debugfs: Path, seed: Path, guest: str) -> str:
    """Follow guest links inside ext4, without resolving them on the host."""
    path = posixpath.normpath('/' + guest.lstrip('/'))
    for _ in range(16):
        stat = subprocess.run([str(debugfs), '-R', f'stat {path}', str(seed)],
                              check=True, capture_output=True, text=True).stdout
        if not re.search(r'Type:\s+symlink\b', stat):
            return path
        fast = re.search(r'^Fast link dest: "(.*)"$', stat, re.MULTILINE)
        target = fast[1] if fast else subprocess.run(
            [str(debugfs), '-R', f'cat {path}', str(seed)], check=True,
            capture_output=True, text=True).stdout
        path = posixpath.normpath(posixpath.join(posixpath.dirname(path), target))
    raise ValueError(f'too many symbolic links in guest graphics artifact: {guest}')


def seed_debugfs() -> Path:
    """The runtime builder's e2fsprogs, else the app's bundled tools."""
    prefix = os.environ.get('PORTWYN_E2FSPROGS_PREFIX')
    if prefix:
        return Path(prefix) / 'sbin/debugfs'
    bundled = ROOT / 'build/runtime/ext4-tools/dev-bin/debugfs'
    if bundled.is_file():
        return bundled
    return Path('/usr/sbin/debugfs' if sys.platform == 'linux' else '/opt/homebrew/opt/e2fsprogs/sbin/debugfs')


def guest_seed(seed: Path) -> dict:
    # Read-only, offline, and small: extract only the signed manifest and its
    # graphics artifacts, not another full disk. The package gate separately
    # verifies the signature and complete desktop/runtime closure.
    debugfs = seed_debugfs()
    with tempfile.TemporaryDirectory(prefix='portwyn-graphics-') as directory:
        stage = Path(directory)
        manifest = stage / 'usr/local/share/portwyn/runtime-manifest.toml'
        manifest.parent.mkdir(parents=True)
        def dump(guest: str, local: Path) -> None:
            local.parent.mkdir(parents=True, exist_ok=True)
            resolved = resolve_seed_path(debugfs, seed, guest)
            subprocess.run([str(debugfs), '-R', f'dump {resolved} {local}', str(seed)],
                           check=True, capture_output=True)
            if not local.is_file():
                raise ValueError(f'graphics seed missing {guest}')
        dump('/usr/local/share/portwyn/runtime-manifest.toml', manifest)
        data = tomllib.loads(manifest.read_text())
        for name in GUEST_GRAPHICS:
            for artifact in data.get('components', {}).get(name, {}).get('artifacts', []):
                dump(artifact['path'], stage / artifact['path'].lstrip('/'))
        for backend in data.get('backends', {}).values():
            for artifact in backend.get('artifacts', []):
                local = stage / artifact['path'].lstrip('/')
                if not local.exists():
                    dump(artifact['path'], local)
        record = guest_tree(stage)
        # Runtime manifests describe desired patches. Old Mesa reuse could
        # stamp those names onto older binaries, so also inspect the actual
        # embedded component build locks and their artifact manifests.
        known = guest_patch_index()
        for name, prefix in (('venus', '/opt/portwyn/venus-guest'), ('zink', '/opt/portwyn/zink')):
            lock_path = stage / prefix.lstrip('/') / 'build.lock'
            artifact_path = lock_path.with_name('artifacts.sha256')
            for guest, local in ((prefix + '/build.lock', lock_path),
                                 (prefix + '/artifacts.sha256', artifact_path)):
                if not local.exists():
                    dump(guest, local)
            patches = list(record['components'][name].get('patches', []))
            if name == 'zink':
                patches += record['components'].get('zink-desktop', {}).get('patches', [])
            required = [known[p['id'], p['sha256']] for p in patches]
            lock = check_lock('embedded guest ' + name, lock_path, required)
            if f"mesa_revision={record['components'][name]['source_revision']}" not in lock['lock_text']:
                raise ValueError(f'embedded guest {name}: source pin differs from manifest')
            hashes = dict((line.split(maxsplit=1)[1].lstrip('*'), line.split()[0])
                          for line in artifact_path.read_text().splitlines())
            required_artifacts = (
                [('lib/libvulkan_virtio.so', '/usr/lib/aarch64-linux-gnu/libvulkan_virtio.so'),
                 ('icd.d/virtio_icd.json', '/usr/share/vulkan/icd.d/virtio_icd.json')]
                if name == 'venus' else
                [(entry['path'].lstrip('/'), entry['path'])
                 for entry in record['components'][name]['artifacts']
                 if entry['path'].lstrip('/') in hashes])
            for relative, guest in required_artifacts:
                if sha(stage / guest.lstrip('/')) != hashes.get(relative):
                    raise ValueError(f'embedded guest {name}: build artifact mismatch: {guest}')
        for filename, key in (('build.lock', 'build_lock_text'),
                              ('submodules.lock', 'submodules_lock_text')):
            path = stage / 'opt/portwyn/proton' / filename
            if path.is_file():
                record['components']['proton'][key] = path.read_text()
        # Separate ARM64EC compatibility DLLs exist only in developer images.
        # If bundled, they must not be confused with Proton's own DXVK gitlink.
        compat_path = '/opt/portwyn/dxvk-compat/d3d11.dll'
        compat_stat = subprocess.run([str(debugfs), '-R', f'stat {compat_path}', str(seed)],
                                     check=True, capture_output=True, text=True).stdout
        compat_bundled = bool(re.search(r'Type:\s+(regular|symlink)\b', compat_stat))
        record['compatibility_dxvk_bundled'] = compat_bundled
        if compat_bundled:
            directory = ROOT / 'build/runtime/dxvk-compat'
            required = recipe_patches('build-dxvk-compat')
            lock = check_lock('compatibility DXVK', directory / 'build.lock', required)
            artifacts = check_artifacts(directory / 'artifacts.sha256', directory)
            revision = re.search(r'^revision=([a-f0-9]{40})$',
                                 (ROOT / 'scripts/build/guest/build-dxvk-compat').read_text(), re.MULTILINE)[1]
            if f'dxvk_revision={revision}' not in lock['lock_text']:
                raise ValueError('compatibility DXVK build lock has a stale source pin')
            entries = []
            for filename in ('d3d11.dll', 'dxgi.dll'):
                guest = '/opt/portwyn/dxvk-compat/' + filename
                local = stage / guest.lstrip('/')
                dump(guest, local)
                digest = artifacts[str(directory / filename)]
                if sha(local) != digest:
                    raise ValueError(f'guest compatibility DXVK differs from current build: {guest}')
                entries.append({'path': guest, 'sha256': digest})
            patches = {p.name: pid(p) for p in required}
            record['components']['dxvk-compat'] = {
                'source_repository': 'https://github.com/doitsujin/dxvk',
                'source_revision': revision, 'build_lock_sha256': lock['lock_sha256'],
                'build_lock_text': lock['lock_text'],
                'patch_set_sha256': hashlib.sha256(json.dumps(patches, sort_keys=True).encode()).hexdigest(),
                'patches': [{'id': name, 'sha256': digest} for name, digest in patches.items()],
                'artifacts': entries,
            }
        # Distribution graphics have no Portwyn patches. Preserve their actual
        # package/source versions alongside the signed backend library hashes.
        status = stage / 'dpkg-status'
        dump('/var/lib/dpkg/status', status)
        packages = {}
        for paragraph in status.read_text().split('\n\n'):
            fields = dict(re.findall(r'^(Package|Source|Version): (.+)$', paragraph, re.MULTILINE))
            if fields.get('Package') in ('libgl1-mesa-dri', 'mesa-vulkan-drivers', 'libegl-mesa0', 'libgbm1', 'libvulkan1'):
                packages[fields['Package']] = fields
        record['distribution_packages'] = packages
        check_guest_record(record)
        if 'proton' in record['components']:
            record['shader_runtime'] = shader_runtime.identity(record)
        return record


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    h = sub.add_parser('host')
    h.add_argument('--virgl', type=Path, required=True)
    h.add_argument('--kosmickrisp', type=Path, required=True)
    h.add_argument('--moltenvk', type=Path, required=True)
    h.add_argument('--cgl', type=Path)
    g = sub.add_parser('guest')
    g.add_argument('--seed', type=Path, required=True)
    pkg = sub.add_parser('package')
    pkg.add_argument('--package', type=Path, required=True)
    r = sub.add_parser('recipe', help='print the recipe hash a builder writes to its lock')
    r.add_argument('builder')
    for p in (h, g, pkg):
        p.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == 'recipe':
            print(recipe(args.builder))
            return
        if args.command == 'host':
            record = host(args.virgl, args.kosmickrisp, args.moltenvk, args.cgl)
        elif args.command == 'guest':
            record = guest_seed(args.seed)
        else:
            manifest = read_package_manifest(args.package)
            record = manifest['graphics_provenance']
            check_guest_record(record)
            if ('compatibility_dxvk_bundled' not in record or not record.get('backends') or
                    record['compatibility_dxvk_bundled'] != ('dxvk-compat' in record['components']) or
                    not record.get('distribution_packages') or
                    not (record['components'].get('proton', {}).get('submodules_lock_text') or
                         record['components'].get('proton', {}).get('submodule_revisions'))):
                raise ValueError('package lacks complete guest graphics provenance; rebuild the package')
            # Packages from before the identity was recorded get it computed here.
            if 'proton' in record['components']:
                record['shader_runtime'] = shader_runtime.of(record)
        args.output.write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')
    except (OSError, ValueError, KeyError) as exc:
        parser.exit(1, f'Graphics provenance rejected: {exc}\n')


if __name__ == '__main__':
    main()
