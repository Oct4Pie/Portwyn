"""The parts and files each step is said to read, against what its scripts name."""
from pathlib import Path
import os
import re
import subprocess
import tempfile
import time
import unittest
from unittest import mock

from tools.build import step_inputs
from tools.tests.lib.own_repository import own_repository

ROOT = Path(__file__).resolve().parents[3]
needs_product = unittest.skipUnless((ROOT / "scripts/build/app/build-product").is_file(), "no build-product in this checkout")
HOST, GUEST, APP = "scripts/build/host/", "scripts/build/guest/", "scripts/build/app/"
SCRIPTS = {
    "epoxy": [HOST + "build-epoxy-host"], "loader": [HOST + "build-vulkan-loader-host"],
    "moltenvk": [HOST + "build-moltenvk-host"], "dxmt": [HOST + "build-dxmt-host"],
    "kosmickrisp": [HOST + "build-kosmickrisp-host"], "venus": [HOST + "build-venus-host"],
    "cgl": [HOST + "build-virgl-cgl-host"], "kernel": [GUEST + "build-linux-4k"], "proton": ["scripts/build-proton-guest"],
    "runtime": ["scripts/build-runtime-guest", "tools/containers/runtime-arm64.Dockerfile", APP + "verify-runtime-manifest-image",
                *(GUEST + f"build-{name}" for name in ("fex-guest", "proton-media", "proton-media-plugins", "proton-media-wine",
                  "native-media", "venus-guest", "zink-guest", "neptune-guest", "legacy-compat", "dxvk-compat", "guest-control",
                  "earlyoom", "vkd3d-proton-candidate")),
                *(f"scripts/build/probe/build-{name}" for name in ("native-media-probes", "media-probes", "launcher-process-watch"))],
    "verify": [APP + "verify-runtime-manifest-image", APP + "runtime-manifest-key"],
    "package": [APP + "build-runtime-package"], "app": [APP + "build-macos-app"],
}
# Named in a script, but not read when this step builds the product.
UNREAD = {
    "docs/": "links and paths inside upstream sources",
    "patches/fex/": "the stable profile", "patches/proton/": "the stable profile",
    "scripts/check/": "messages",
}
# Folders in build/runtime that a script names and the step does not record.
NOT_RECORDED = {
    "runtime": {
        **dict.fromkeys(("d3d11-smoke", "d3d12-smoke", "device-smoke"), "developer image only"),
        **dict.fromkeys(("fex", "fex-2610-candidate", "proton-arm64", "proton-fex-2610-candidate", "proton-media-plugins",
                         "proton-media-wine", "venus-guest", "venus-guest-26.2.3", "zink-guest", "zink-desktop-guest"),
                        "other profiles"),
        **dict.fromkeys(("linux-guest", "linux-guest-mesa-26.2.3", "linux-guest-mesa-stable", "linux-guest-vkd3d-3.0.1"),
                        "outputs of other profiles"),
        "gate-cache": "disposable per-input gate results, never a packaged component; release runs ignore these",
        "steam-linuxarm64": "media gate only, checked against its pinned manifest",
        "zink-stable-": "spelled with a variable; zink-stable-1-guest is recorded",
    },
    "app": {"kosmickrisp": "PORTWYN_KOSMICKRISP_OUTPUT_DIR", "moltenvk": "PORTWYN_MOLTENVK_OUTPUT_DIR",
            "virgl-cgl": "PORTWYN_CGL_RENDERER_OUTPUT_DIR"},
}


def recorded(step):
    """What build-product records for a step, from its own functions."""
    text = (ROOT / APP / "build-product").read_text()
    functions = "".join(re.search(rf"^{name}\(\) \{{.*?^\}}\n", text, re.S | re.M)[0] for name in ("parts_of", "result_of"))
    # Variables print as their own names.
    names = set(re.findall(r"\$\{?(PORTWYN_\w+|out|kernel)\b", functions))
    settings = "".join(f"{name}='<{name}>'\n" for name in names)
    result = subprocess.run(["bash", "-euc", settings + functions + f"parts_of {step}; result_of {step}"],
                            capture_output=True, text=True, check=True)
    return result.stdout.split("\n")


class StepInputs(unittest.TestCase):
    @needs_product
    def test_every_tracked_file_a_script_names_is_watched(self):
        tracked = subprocess.run(["git", "-C", ROOT, "ls-files", "-co", "--exclude-standard"],
                                 capture_output=True, text=True, check=True).stdout.splitlines()
        folders = {str(parent) for name in tracked for parent in Path(name).parents}
        self.assertEqual(set(SCRIPTS) | {"drivers"}, set(re.search(
            r"^steps='(.*)'$", (ROOT / APP / "build-product").read_text(), re.M)[1].split()))
        for step, scripts in SCRIPTS.items():
            text = "".join((ROOT / name).read_text() for name in scripts)
            text = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))
            names = set(re.findall(r"\b(?:assets|config|crates|docs|guest|patches|profiles|scripts|tools|vendor)/[\w./+-]*[\w+]", text))
            self.assertTrue(names or step in ("epoxy", "loader"), step)
            for name in sorted(names | set(scripts)):
                if name in folders:
                    files = [path for path in tracked if path.startswith(name + "/")]
                    read = any(step_inputs.reads(step, path) for path in files)
                elif name in tracked:
                    read = step_inputs.reads(step, name)
                else:
                    continue
                with self.subTest(step=step, name=name):
                    self.assertTrue(read or (name + "/").startswith(tuple(UNREAD)), "add it to step_inputs.py")

    @needs_product
    def test_every_part_a_script_names_is_recorded(self):
        for step in ("runtime", "verify", "package", "app"):
            text = "".join((ROOT / name).read_text() for name in SCRIPTS[step][:1])
            named = set(re.findall(r"\build/runtime/([\w.+-]+)", text))
            known = {Path(path).name for path in recorded(step)}
            with self.subTest(step):
                self.assertEqual(sorted(named - known - set(NOT_RECORDED.get(step, ()))), [])
        for setting in ("PORTWYN_KOSMICKRISP_OUTPUT_DIR", "PORTWYN_MOLTENVK_OUTPUT_DIR", "PORTWYN_CGL_RENDERER_OUTPUT_DIR",
                        "PORTWYN_CGL_RENDERER_BUILD_DIR", "PORTWYN_HOST_VIRGL_BUILD_ROOT", "PORTWYN_RUNTIME_PACKAGE"):
            self.assertIn(f"<{setting}>", recorded("app"))

    def test_the_builders_take_the_lock_and_the_app_libraries_stay_current(self):
        for step in ("epoxy", "loader", "moltenvk", "dxmt", "kosmickrisp", "venus", "cgl", "kernel", "proton", "runtime"):
            self.assertIn('. "$project_dir/scripts/lib/build-lock"\n', (ROOT / SCRIPTS[step][0]).read_text(), step)
        # The app step refuses these when their builder's hash changed, and build-product doesn't build them.
        for name in ("glib", "pcre2", "slirp", "xz"):
            self.assertNotIn("build-lock", (ROOT / HOST / f"build-{name}-host").read_text(), name)

    def test_work_beside_a_build_is_not_an_input(self):
        for step in SCRIPTS:
            for name in ("docs/PLAYING_GAMES.md", "services/telemetry/src/index.ts", "tools/tests/build/test_step_inputs.py",
                         "tools/profiling/portwyn_profile.py", "README.md", "guest/AGENTS.md", "scripts/profile-pathway",
                         "scripts/portwyn-ssh", "scripts/run-vmm", "guest/fex-qualification/launch-check.py"):
                with self.subTest(step=step, name=name):
                    self.assertFalse(step_inputs.reads(step, name))
        self.assertFalse(step_inputs.reads("runtime", "crates/portwyn-app/src/lib.rs"))
        self.assertFalse(step_inputs.reads("runtime", "patches/kosmickrisp/0295-brief-waits-skip-queued-compiles.patch"))
        self.assertTrue(step_inputs.reads("app", "crates/portwyn-app/src/lib.rs"))
        for name in ("tools/tests/graphics/test_renderer_limits.py", "tools/tests/probes/transport/venus_copy_sizes.c"):
            self.assertTrue(step_inputs.reads("drivers", name))



class Changes(unittest.TestCase):
    def setUp(self):
        own_repository(self)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        (self.root / "guest").mkdir()
        self.file = self.root / "guest/a"
        self.file.write_text("one\n")
        for command in (["init", "-q"], ["add", "-A"], ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"]):
            subprocess.run(["git", "-C", self.root, *command], check=True)
        patch = mock.patch.object(step_inputs, "ROOT", self.root)
        patch.start()
        self.addCleanup(patch.stop)

    def after(self, action):
        noted = step_inputs.note("runtime")
        time.sleep(0.01)
        action()
        return step_inputs.changed("runtime", noted)

    def test_attributes_and_hard_links_are_no_change(self):
        self.assertEqual(self.after(lambda: os.link(self.file, self.root / "link")), [])
        self.assertEqual(self.after(lambda: (self.file.chmod(0o600), self.file.chmod(0o644))), [])

    def test_edits_are_seen(self):
        def undone():
            self.file.write_text("two\n")
            self.file.write_text("one\n")

        def same_time():
            info = self.file.stat()
            self.file.write_text("two\n")
            os.utime(self.file, ns=(info.st_atime_ns, info.st_mtime_ns))
        for action in (undone, same_time, lambda: self.file.chmod(0o755), self.file.unlink):
            self.assertEqual(self.after(action), ["guest/a"])
        self.assertEqual(self.after(lambda: (self.root / "guest/new").write_text("")), ["guest/new"])

    def test_only_a_deletion_during_the_step_counts(self):
        def restored():
            self.file.unlink()
            self.file.write_text("one\n")
        self.assertEqual(self.after(self.file.unlink), ["guest/a"])
        # Tracked, and missing before the step starts.
        self.assertEqual(self.after(lambda: None), [])
        self.assertEqual(self.after(lambda: self.file.write_text("one\n")), ["guest/a"])
        self.assertEqual(self.after(restored), ["guest/a"])

    def test_the_clock_does_not_matter(self):
        os.utime(self.file, (time.time() + 9e6,) * 2)  # dated in the future before the step
        self.assertEqual(self.after(lambda: None), [])
        noted = step_inputs.note("runtime")
        noted["guest/a"][0] += 3600 * 10**9  # noted before the clock was set back
        self.file.write_text("two\n")
        self.assertEqual(step_inputs.changed("runtime", noted), ["guest/a"])


class Stop(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()

    def run_and_stop(self, cleanup, patience=60):
        """A builder with the real traps, stopped while it waits in a program."""
        script = self.root / "builder.sh"
        script.write_text(f"""#!/bin/sh
set -eu
cleanup() {{
{cleanup}
}}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
touch {self.root}/ready
sleep 60
""")
        parent = subprocess.Popen(["bash", "-c", f"( sh {script} ); :"], stderr=subprocess.DEVNULL)
        self.addCleanup(parent.wait)
        while not (self.root / "ready").exists():
            time.sleep(0.05)
        time.sleep(0.2)
        return step_inputs.stop(parent.pid, "none", patience)

    def test_staging_folder_and_archives_are_removed(self):
        for folder in range(24):
            (self.root / f"stage/{folder}").mkdir(parents=True)
            for name in range(500):
                (self.root / f"stage/{folder}/{name}").touch()
        (self.root / "tar").touch()
        self.assertEqual(self.run_and_stop(f"sleep 2.5; rm -rf {self.root}/stage; rm -f {self.root}/tar"), [])
        self.assertEqual(sorted(path.name for path in self.root.iterdir()), ["builder.sh", "ready"])

    def test_every_patch_is_reversed(self):
        own_repository(self)
        source = self.root / "source"
        git = ["git", "-C", source, "-c", "user.name=t", "-c", "user.email=t@t"]
        source.mkdir()
        subprocess.run([*git, "init", "-q"], check=True)
        for number in range(20):
            (source / f"{number}").write_text("old\n")
        subprocess.run([*git, "add", "-A"], check=True)
        subprocess.run([*git, "commit", "-qm", "a"], check=True)
        for number in range(20):
            (source / f"{number}").write_text("new\n")
            (self.root / f"{number}.patch").write_bytes(subprocess.check_output([*git, "diff", "--", str(number)]))
        killed = self.run_and_stop(f"for i in $(seq 0 19); do sleep 0.15; git -C {source} apply --reverse {self.root}/$i.patch || true; done")
        self.assertEqual(killed, [])
        self.assertEqual(subprocess.check_output([*git, "status", "--short"], text=True), "")

    def test_a_reused_number_is_another_process(self):
        table = {10: (1, "Mon"), 11: (10, "Mon"), 12: (11, "Tue"), 20: (1, "Tue"), 21: (20, "Tue")}
        # 20 ended and its number went to someone's program.
        self.assertEqual(step_inputs.below(table, {10: "Mon", 20: "Mon"}).keys(), {10, 11, 12})

    def test_a_clean_up_that_never_ends_is_killed_and_named(self):
        killed = self.run_and_stop("sleep 47", patience=2)
        self.assertIn("sleep 47", killed)


if __name__ == "__main__":
    unittest.main()
