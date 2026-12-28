"""Keeps tools/, tools/tests/ and scripts/ in their category folders."""
import fnmatch
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]

CATEGORIES = {"lib", "build", "containers", "desktop", "graphics", "msc", "media",
              "profiling", "release", "validation"}
# Driver overlay sources stay at tools/: builders hash them by path.
OVERLAY_SOURCES = ("kk_*.h", "portwyn_*.h", "msc_compile_worker.c", "msc_capture_launch.h")
TOOLS_ENTRIES = CATEGORIES | {"AGENTS.md", "fixtures", "tests"}
TEST_FOLDERS = CATEGORIES | {"guest", "probes", "fixtures", "gfxsuite"}
SCRIPT_FOLDERS = {"build", "check", "lib", "run"}
SCRIPT_ENTRY_POINTS = {"portwyn-profile", "portwyn-shaders", "portwyn-ssh", "profile-pathway",
                       "recover-disk", "run-linux", "run-proton-game", "run-vmm", "setup-host",
                       "validate-steam-game"}
# Temporary: these have uncommitted edits elsewhere and move once those land.
# scripts/build-*-guest go to scripts/build/guest/, runtime_release_gate.py to
# tools/release/, and each test to the folder of the code it covers.
PENDING_MOVES = {
    "scripts/build-proton-guest", "scripts/build-runtime-guest",
    "tools/runtime_release_gate.py",
    "tools/tests/test_fex_code_buffer_control.py", "tools/tests/test_gamepads.py",
    "tools/tests/test_graphics_profile_env.py", "tools/tests/test_runtime_release_gate.py",
    "tools/tests/test_steam_policy.py", "tools/tests/test_vkd3d_stage_cache.py",
}


def tracked(prefix):
    try:
        result = subprocess.run(["git", "ls-files", "-z", "--", prefix], cwd=ROOT,
                                capture_output=True, check=True)
    except (OSError, subprocess.CalledProcessError):
        return None
    # A file deleted but not committed is still in the index.
    return [Path(p) for p in result.stdout.decode().split("\0") if p and (ROOT / p).exists()]


class RepoLayoutTests(unittest.TestCase):
    def files(self, prefix):
        paths = tracked(prefix)
        if paths is None:
            self.skipTest("not a git checkout")
        return paths

    def test_tools_top_level(self):
        stray = []
        for path in self.files("tools"):
            name = path.parts[1]
            if len(path.parts) > 2:
                ok = name in TOOLS_ENTRIES
            else:
                ok = name in TOOLS_ENTRIES or any(fnmatch.fnmatch(name, p) for p in OVERLAY_SOURCES)
            if not ok and path.as_posix() not in PENDING_MOVES:
                stray.append(path.as_posix())
        self.assertEqual(stray, [], "put tools in a category folder")

    def test_scripts_top_level(self):
        stray = []
        for path in self.files("scripts"):
            name = path.parts[1]
            ok = name in SCRIPT_FOLDERS if len(path.parts) > 2 else name in SCRIPT_ENTRY_POINTS
            if not ok and path.as_posix() not in PENDING_MOVES:
                stray.append(path.as_posix())
        self.assertEqual(stray, [], "put scripts under build/, check/ or run/")

    def test_tests_live_in_category_folders(self):
        stray = []
        for path in self.files("tools/tests"):
            if path.as_posix() in PENDING_MOVES:
                continue
            if len(path.parts) == 3 or path.parts[2] not in TEST_FOLDERS:
                stray.append(path.as_posix())
            elif path.parts[2] == "probes" and fnmatch.fnmatch(path.name, "test_*.py"):
                stray.append(path.as_posix())
        self.assertEqual(stray, [], "put tests in tools/tests/<category>/")


if __name__ == "__main__":
    unittest.main()
