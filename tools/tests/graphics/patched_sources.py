"""Component sources with the patches a build ships, applied by the builder's own lines."""
import atexit
import functools
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
BUILDER = ROOT / 'scripts/build/host/build-venus-host'
VENUS_HOST = Path(os.environ.get('PORTWYN_VENUS_HOST_SOURCE_DIR', ROOT / 'build/upstream/virglrenderer'))


def venus_host_revision():
    return re.search(r'^revision=([0-9a-f]{40})$', BUILDER.read_text(), re.M)[1]


def have_venus_host():
    if not shutil.which('cc') or not (VENUS_HOST / '.git').exists():
        return False
    return subprocess.run(['git', '-C', str(VENUS_HOST), 'cat-file', '-e', venus_host_revision() + '^{commit}'],
                          capture_output=True).returncode == 0


@functools.lru_cache
def venus_host_source():
    """The renderer the build compiles, in a directory shared by the tests of one run."""
    parent = Path(tempfile.mkdtemp(prefix='portwyn-venus-host-')).resolve()
    atexit.register(shutil.rmtree, parent, True)
    tree = parent / 'source'
    tree.mkdir()
    archive = subprocess.run(['git', '-C', str(VENUS_HOST), 'archive', venus_host_revision(), 'src', 'server'],
                             check=True, capture_output=True).stdout
    subprocess.run(['tar', '-xf', '-', '-C', str(tree)], input=archive, check=True)
    builder = BUILDER.read_text()
    headers = '\n'.join(re.findall(r'^\w+_header="\$project_dir/[^"]*"$', builder, re.M))
    apply = builder.split('\nprepare_patched_source ', 1)[1].split('\n', 1)[1]
    apply = apply.split('git -C "$source_dir" diff --check', 1)[0]
    # The parent isn't a repository, so git takes the paths as they are.
    script = f'''set -eu
eval "$(python3 "$project_dir/tools/lib/patch_manifest.py" emit build-venus-host)"
{headers}
git() {{ command git "$1" "$2" "$3" --include='src/*' --include='server/*' "$4"; }}
{apply}'''
    done = subprocess.run(['sh', '-c', script], capture_output=True, text=True, env=dict(
        os.environ, project_dir=str(ROOT), source_dir=str(tree), GIT_CEILING_DIRECTORIES=str(parent)))
    if done.returncode:
        raise RuntimeError(f'the shipped patches do not apply: {done.stderr}')
    return tree


def venus_host_file(name):
    """One file's text; BEFORE=1 gives upstream's, to show what the patches fix."""
    if os.environ.get('BEFORE') == '1':
        return subprocess.check_output(['git', '-C', str(VENUS_HOST), 'show', f'{venus_host_revision()}:{name}'],
                                       text=True)
    return (venus_host_source() / name).read_text()
