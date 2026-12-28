"""Exercise the actual renderer budget on macOS without consuming the requested GiBs."""
import fcntl
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


@unittest.skipUnless(sys.platform == "darwin", "requires Metal")
class MetalBudget(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.root = Path(tmp.name)
        for name in ("0067-shared-metal-budget.patch", "0068-small-metal-headroom.patch",
                     "0071-metal-budget-busy-lock.patch"):
            patch = ROOT / "patches/virglrenderer" / name
            subprocess.run(["git", "apply", "--include=src/portwyn_metal_budget.*", str(patch)],
                           cwd=cls.root, check=True)
        cls.app = cls.root / "budget"
        subprocess.run(["xcrun", "clang", "-std=c11", "-DENABLE_VENUS=1", "-Wall",
                        "-Wextra", "-Werror", "-I", str(cls.root / "src"),
                        str(ROOT / "tools/tests/probes/metal/renderer_budget.m"),
                        "-framework", "Foundation", "-framework", "Metal", "-o", str(cls.app)],
                       check=True)

    def setUp(self):
        self.ledger = self.root / self._testMethodName
        self.ledger.write_bytes(bytes(256 * 8))
        self.env = dict(os.environ, PORTWYN_METAL_BUDGET_FILE=str(self.ledger),
                        PORTWYN_KK_TEST_WORKING_SET_MIB="5461")

    def call(self, action):
        return subprocess.run([self.app, action], env=self.env, text=True,
                              capture_output=True, check=True, timeout=10)

    def test_limits_failure_retry_and_release(self):
        self.call("limits")

    def test_pending_and_crashed_renderers(self):
        with subprocess.Popen([self.app, "hold"], env=self.env, stdout=subprocess.PIPE,
                              stdin=subprocess.PIPE, text=True) as worker:
            try:
                self.assertEqual(worker.stdout.readline().strip(), "reserved")
                self.assertIn("PORTWYN_METAL_BUDGET_REFUSED:", self.call("other").stderr)
            finally:
                worker.terminate()
                worker.wait(timeout=5)
        # The lease disappears without a cleanup callback.
        self.call("alone")

    def test_held_lock_does_not_refuse_memory(self):
        with self.ledger.open("r+b") as ledger:
            fcntl.lockf(ledger, fcntl.LOCK_EX, 1, 0)
            self.assertIn("PORTWYN_METAL_BUDGET_BUSY", self.call("busy").stderr)

    def test_held_lock_still_counts_other_renderers(self):
        with subprocess.Popen([self.app, "hold"], env=self.env, stdout=subprocess.PIPE,
                              stdin=subprocess.PIPE, text=True) as worker:
            try:
                self.assertEqual(worker.stdout.readline().strip(), "reserved")
                with self.ledger.open("r+b") as ledger:
                    fcntl.lockf(ledger, fcntl.LOCK_EX, 1, 0)
                    self.assertIn("PORTWYN_METAL_BUDGET_BUSY", self.call("other").stderr)
            finally:
                worker.terminate()
                worker.wait(timeout=5)

    def test_cannot_use_malformed_or_linked_ledger(self):
        self.ledger.write_bytes(b"truncated")
        self.call("deny")
        self.assertEqual(self.ledger.read_bytes(), b"truncated")
        target = self.root / "victim"
        target.write_bytes(bytes(2048))
        self.ledger.unlink()
        self.ledger.symlink_to(target)
        self.call("deny")
        self.assertEqual(target.read_bytes(), bytes(2048))

    def test_device_accounting(self):
        self.call("metal")

    def test_startup_reserve_matches_the_driver(self):
        for patch in ("0069-size-metal-startup-reserve.patch", "0078-size-zink-startup-reserve.patch"):
            subprocess.run(["git", "apply", "--include=src/venus/portwyn_kk_reserve.h",
                            str(ROOT / "patches/virglrenderer" / patch)], cwd=self.root, check=True)
        app = self.root / "reserve"
        protocol = self.root / "src/venus/venus-protocol"
        protocol.mkdir()
        (protocol / "vulkan.h").write_text("#include <vulkan/vulkan.h>\n")
        subprocess.run(["xcrun", "clang", "-std=c11", "-Wall", "-Wextra", "-Werror",
                        "-I", str(self.root / "src/venus"),
                        "-I", str(ROOT / "build/upstream/vulkan-headers/include"), "-I/opt/homebrew/include",
                        str(ROOT / "tools/tests/probes/metal/kk_reserve.c"), "-o", str(app)],
                       check=True)
        subprocess.run([app], check=True, timeout=10)
