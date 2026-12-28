#!/usr/bin/env python3
"""Compile/test the pinned native Linux selector in an ephemeral ARM64 container.

Uses the existing kernel builder's toolchain; builds no runtime/package and
boots no Portwyn VM. Supply the checksum-locked v1.9.0 source archive.
"""
import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from tools.tests.guest.test_guest_memory import DESKTOP, KILL_ORDER, earlyoom_arguments  # noqa: E402

SHA256 = 'b2fe5e1e071a5a000b22fb9602c068fd69d09c057f0ba972dfc5d85daf464b2a'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    args = parser.parse_args()
    if hashlib.sha256(args.archive.read_bytes()).hexdigest() != SHA256:
        parser.error('earlyoom 1.9.0 source checksum mismatch')
    with tempfile.TemporaryDirectory(prefix='earlyoom-test-', dir=ROOT / 'build') as directory:
        temporary = Path(directory)
        with tarfile.open(args.archive) as archive:
            archive.extractall(temporary, filter='data')
        source = temporary / 'earlyoom-1.9.0'
        shutil.copy(ROOT / 'tools/desktop/earlyoom/portwyn-pressure.h', source)
        shutil.copy(ROOT / 'tools/desktop/earlyoom/portwyn-pressure.patch', source)
        shutil.copy(ROOT / 'tools/tests/desktop/earlyoom_selection.c', temporary)
        # PID, comm, pages, oom_score_adj. 12 is Steam's own page, 16 runs as root.
        scenes = [([(1, 'init', 20000000, 0), (10, 'CrRendererMain', 280000, 300),
                    (11, 'Launcher.exe', 100000, 0), (12, 'CrRendererMain', 10000000, -900),
                    (13, 'Xwayland', 5000000, -900), (14, 'portwyn-agent', 5000000, 0),
                    (15, 'game.exe', 15000000, -1000), (16, 'root-worker', 25000000, 0)],
                   ['CrRendererMain', 'Launcher.exe', None])]
        scenes += [([(pid, name, mib * 256, 0) for pid, (name, mib) in enumerate(DESKTOP + programs, 100)],
                    order) for _, programs, order in KILL_ORDER]
        for number, (processes, order) in enumerate(scenes):
            proc = temporary / 'scenes' / f'{number:02}'
            for pid, name, pages, score in processes:
                entry = proc / str(pid)
                entry.mkdir(parents=True)
                fields = ['S', '1', *(['0'] * 15), '1', '0', '0', '0', str(pages)]
                (entry / 'stat').write_text(f'{pid} ({name}) ' + ' '.join(fields) + '\n')
                (entry / 'comm').write_text(name + '\n')
                (entry / 'oom_score').write_text('900\n')
                (entry / 'oom_score_adj').write_text(str(score) + '\n')
            (proc / 'steps').write_text(f'{len(order)}\n')
        (temporary / 'scenes/00/12/exe').symlink_to('/home/portwyn/.local/share/Steam/steamwebhelper')
        (temporary / 'scenes/00/10/exe').symlink_to('/opt/portwyn/proton/files/bin-arm64/wine')
        command = ['docker', 'run', '--rm', '--network', 'none',
                   '--volume', f'{temporary}:/test:ro', '--entrypoint', '/bin/sh',
                   'portwyn-linux-kernel-builder:bookworm-arm64', '-ec', '''
cp -R /test/earlyoom-1.9.0 /tmp/source
cp -R /test/scenes /tmp/scenes
for entry in /tmp/scenes/*/*/; do mkfifo "$entry/cmdline"; done
chown -R 1000:1000 /tmp/scenes
chown -R 0:0 /tmp/scenes/00/16
cd /tmp/source
{
patch --fuzz=0 -p1 < portwyn-pressure.patch
make VERSION=1.9.0-portwyn earlyoom
gcc -Wall -Wextra -I . -o selector-test /test/earlyoom_selection.c globals.c kill.c meminfo.c msg.c proc_pid.c
./earlyoom -v
} >&2
for proc in /tmp/scenes/*; do
    for step in $(seq "$(cat "$proc/steps")"); do
        picked=$(timeout 5 ./selector-test "$proc" "$1" "$2")
        echo "${proc##*/} ${picked#* }"
        test -z "$picked" || rm -r "$proc/${picked%% *}"
    done
done
''', 'earlyoom-test', *earlyoom_arguments()]
        picked = subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout
        expected = ''.join(f"{number:02} {name or ''}\n"
                           for number, (_, order) in enumerate(scenes) for name in order)
        if picked != expected:
            raise SystemExit(f'FAIL: ended\n{picked}\nexpected\n{expected}')
        print(f'PASS: {len(scenes)} scenes end in the right order; no cmdline read')


if __name__ == '__main__':
    main()
