"""The runtime builder's media gate, with a made-up container in place of Docker."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from tools.media import media_regression

# Writes the report of one part, unless the part is named in $BROKEN or $KILLED.
CONTAINER = '''
import json, os, sys
from pathlib import Path
part = sys.argv[1]
name, _, arch = part.partition("@")
out = Path(os.environ["PORTWYN_MEDIA_GATE_OUT"], ".run-" + part)
(out / name).mkdir(parents=True)
Path(os.environ["PORTWYN_MEDIA_GATE_LOGS"], part + ".log").write_text("log\\n")
with open(os.environ["STARTED"], "a") as started:
    started.write(part + "\\n")
row = dict(consumer=name, passed=part != os.environ.get("BROKEN"))
report = "results.partial.json" if part == os.environ.get("KILLED") else "results.json"
(out / report).write_text(json.dumps([dict(row, arch=arch) if arch else row]))
sys.exit(not row["passed"] or report != "results.json")
'''


class MediaGateRun(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        media = self.root / "tools/media"
        media.mkdir(parents=True)
        for name in ("media_regression.py", "media_gate_merge.py", "media_progress.py", "media_audio_monitor.py"):
            (media / name).write_bytes((ROOT / "tools/media" / name).read_bytes())
        (media / "container.py").write_text(CONTAINER)
        (media / "media_gate_container.sh").write_text('exec python3 "${0%/*}/container.py" "$1"\n')
        builder = (ROOT / "scripts/build-runtime-guest").read_text()
        start = builder.index('media_gate=$(mktemp -d "$runtime_dir/media-regression.')
        self.gate = builder[start:builder.index('chmod 0755 "$media_gate"\n', start)]

    def run_gate(self, key="k1", **extra):
        started = self.root / "started"
        started.write_text("")
        output = self.root / "runtime"
        output.mkdir(exist_ok=True)
        environment = {name: value for name, value in os.environ.items() if not name.startswith("PORTWYN_")}
        environment |= dict(STARTED=str(started), PYTHONPATH="", PYTHONDONTWRITEBYTECODE="1", **extra)
        result = subprocess.run(
            ["/bin/sh", "-euc", 'project_dir=$1 runtime_dir=$2 media_key=$3 stage=/ arm_dev_image=x media_gate_cpus=1 '
             'media_gate_memory=1g media_gate_jobs=3\nphase() { echo "$1"; }\n' + self.gate + '\necho "$media_gate"',
             "gate", str(self.root), str(output), key], env=environment, capture_output=True, text=True, timeout=120)
        return result, started.read_text().split()

    def test_every_part_runs_once_and_both_halves_are_reported(self):
        result, started = self.run_gate()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(sorted(started), sorted(media_regression.gate_parts()))
        self.assertEqual({part.partition("@")[0] for part in started},
                         set(media_regression.CONSUMERS) - {"steam-client"})
        rows = json.loads(Path(result.stdout.split()[-1], "results.json").read_text())
        for consumer in media_regression.SPLIT:
            self.assertEqual({row["arch"] for row in rows if row["consumer"] == consumer},
                             set(media_regression.ARCHES))

    def test_the_next_try_runs_only_what_did_not_pass(self):
        result, started = self.run_gate(BROKEN="mf@i686")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(started.count("mf@i686"), 2)
        self.assertEqual(self.run_gate()[1], ["mf@i686"])
        # Nothing is left once the gate has passed.
        self.assertEqual(len(self.run_gate()[1]), len(media_regression.gate_parts()))

    def test_other_inputs_and_release_builds_run_everything(self):
        for key, extra in (("k2", {}), ("k1", {"PORTWYN_RELEASE_BUILD": "1"}), ("k1", {"PORTWYN_GATE_CACHE": "0"})):
            with self.subTest(key=key, extra=extra):
                self.run_gate(BROKEN="xact")
                self.assertEqual(len(self.run_gate(key, **extra)[1]), len(media_regression.gate_parts()))

    def test_a_killed_run_does_not_pass(self):
        result, started = self.run_gate(KILLED="seek@x86_64")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(started.count("seek@x86_64"), 2)

    def test_the_key_survives_a_cached_image_build(self):
        # Docker gives an image a new ID each time, also when every layer is cached.
        builder = (ROOT / "scripts/build-runtime-guest").read_text()
        key = builder[builder.index("media_key=$("):builder.index("build_cache.py\" passed media-regression")]
        self.assertNotIn("{{.Id}}", key)
        self.assertIn("{{json .RootFS}} {{json .Config}}", key)


if __name__ == "__main__":
    unittest.main()
