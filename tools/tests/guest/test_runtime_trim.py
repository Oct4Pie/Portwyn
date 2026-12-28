"""The guest trims its disk at boot and periodically, and shutdown stops it."""

import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

from pathlib import Path
import subprocess
import tempfile
import unittest

INIT = (Path(__file__).resolve().parents[3] / "guest/runtime/portwyn-runtime-init").read_text()


def trim_block() -> str:
    start = INIT.index("root_trim_pid=\nif test -b /dev/vda; then")
    end = INIT.index("\nfi\n", start) + len("\nfi\n")
    return INIT[start:end]


def remount_function() -> str:
    body = INIT.split("remount_runtime_readonly() {", 1)[1].split("\n}\n", 1)[0]
    return "remount_runtime_readonly() {" + body + "\n}\n"


class RuntimeTrimTests(unittest.TestCase):
    def test_trims_repeatedly_and_shutdown_stops_the_loop_first(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            log = root / "trims"
            stubs = {
                # nice/ionice pass through to the command they wrap.
                "nice": 'shift 2; exec "$@"\n',
                "ionice": 'shift 2; exec "$@"\n',
                "fstrim": f'echo "$*" >> {log}\n',
            }
            for name, body in stubs.items():
                path = bin_dir / name
                path.write_text("#!/bin/sh\n" + body)
                path.chmod(0o755)
            block = trim_block().replace("test -b /dev/vda", "true")
            script = f'''
PATH={bin_dir}:$PATH
PORTWYN_TRIM_INTERVAL=0.05
export PORTWYN_TRIM_INTERVAL
sync() {{ :; }}
mount() {{ echo "remount $*" >> {log}; }}
{remount_function()}
{block}
tries=0
while test "$(cat {log} 2>/dev/null | wc -l)" -lt 3 && test "$tries" -lt 100; do
    sleep 0.05; tries=$((tries + 1))
done
remount_runtime_readonly
test -z "$root_trim_pid"
echo done >> {log}
'''
            result = subprocess.run(["sh", "-eu"], input=script, text=True,
                                    capture_output=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            lines = log.read_text().splitlines()
            self.assertGreaterEqual(lines.count("-v /"), 3)
            # The loop is gone before the read-only remount, and nothing
            # trims after it.
            remount = lines.index("remount -o remount,ro /")
            self.assertNotIn("-v /", lines[remount:])
            self.assertEqual(lines[-1], "done")


if __name__ == "__main__":
    unittest.main()
