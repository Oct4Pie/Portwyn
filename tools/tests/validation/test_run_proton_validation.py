
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.lib.guest_test_env import protect_guest_tests

protect_guest_tests()

import importlib.util
import re
from pathlib import Path
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest import mock

MODULE_PATH = Path(__file__).resolve().parents[2] / "validation/run_proton_validation.py"
SPEC = importlib.util.spec_from_file_location("run_proton_validation", MODULE_PATH)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


def workload(**changes):
    return SimpleNamespace(**{
        "mode": "smoke", "backend": "dxvk-moltenvk", "workload_abi": "x86_64", "legacy_d3d9": False,
        "legacy_api": None, "legacy_stream_output_only": False, "dxvk_compat": False,
        "d3d12_candidate": False, "graphics_debug": False, "fex_cache_mode": "disabled",
        "expect_standalone_fex_gpr_tso": None, "window_benchmark": False} | changes)


class RequiredMarkerTests(unittest.TestCase):
    WORKLOADS = {
        "x86-64": workload(),
        "i386": workload(workload_abi="i386"),
        "d3d9": workload(workload_abi="i386", legacy_d3d9=True),
        "d3d12": workload(d3d12_candidate=True),
        "dxvk compat": workload(dxvk_compat=True),
        "ordering": workload(mode="ordering"),
        "window": workload(mode="window"),
        "i386 window": workload(mode="window", workload_abi="i386"),
        "dxmt": workload(backend="dxmt"),
        "dxmt i386": workload(backend="dxmt", workload_abi="i386"),
        "wined3d": workload(mode="window", backend="virgl-cgl", legacy_api="d3d9"),
        "zink i386": workload(mode="window", backend="wined3d-zink-kosmickrisp", legacy_api="d3d10",
                              workload_abi="i386"),
    }

    def test_a_log_of_another_workload_does_not_pass(self):
        logs = {name: "\n".join(MODULE.required_markers(args)) for name, args in self.WORKLOADS.items()}
        for name, args in self.WORKLOADS.items():
            for other, log in logs.items():
                with self.subTest(workload=name, log=other):
                    missing = [marker for marker in MODULE.required_markers(args) if marker not in log]
                    if name == other:
                        self.assertEqual(missing, [])
                    elif (name, other) != ("x86-64", "dxvk compat"):
                        self.assertNotEqual(missing, [])

    def test_every_workload_proves_sync_and_the_fex_that_ran(self):
        for name, args in self.WORKLOADS.items():
            with self.subTest(workload=name):
                markers = MODULE.required_markers(args)
                self.assertIn("PORTWYN_WINE_SYNC_MODE:ntsync", markers)
                self.assertIn("PORTWYN_PROTON_FEX_LOADED:1", markers)
                self.assertIn("PORTWYN_PROTON_FEX_ABI:" + ("wow64" if args.workload_abi == "i386" else "arm64ec"),
                              markers)
                self.assertIn("PORTWYN_FEX_CACHE:disabled", markers)

    def test_the_guest_prints_every_marker(self):
        root = MODULE_PATH.parents[2]
        text = "".join(path.read_text(errors="replace") for folder in ("guest", "crates/portwyn-vmm/src", "tools/tests/probes")
                       for path in sorted((root / folder).rglob("*"))
                       if path.is_file() and path.suffix in ("", ".sh", ".c", ".cpp", ".h", ".py", ".rs"))
        # By name: the guest fills in the values.
        for name, args in self.WORKLOADS.items():
            for marker in MODULE.required_markers(args):
                with self.subTest(workload=name, marker=marker):
                    self.assertIn(re.match(r"PORTWYN_[A-Z0-9_]+|\S+", marker)[0].split("=")[0], text)
        for contract in ("dxvk compat", "d3d12"):
            gate = next(marker for marker in MODULE.required_markers(self.WORKLOADS[contract]) if "GATE_OK" in marker)
            self.assertIn("candidate_contract=" + gate.split(":", 1)[1] + "\n", text)


class ValidationLogTests(unittest.TestCase):
    def test_pe32_mouse_requires_guest_motion_and_both_button_edges(self):
        lines = ["PORTWYN_WINDOW_MOUSE:move x=10 y=20",
                 "PORTWYN_WINDOW_MOUSE:button=down x=10 y=20",
                 "PORTWYN_WINDOW_MOUSE:button=up x=10 y=20"]
        self.assertTrue(MODULE.pe32_mouse_consumed('\n'.join(lines)))
        for omitted in range(3):
            self.assertFalse(MODULE.pe32_mouse_consumed('\n'.join(
                line for index, line in enumerate(lines) if index != omitted)))
        self.assertFalse(MODULE.pe32_mouse_consumed(
            'PORTWYN_INPUT_STAGE:virtio-input-queued:PointerButton pressed=true'))

    def test_all_pe32_window_backends_require_host_input(self):
        for backend in ("dxmt", "dxvk-moltenvk", "dxvk-kosmickrisp", "dxvk-lavapipe"):
            with self.subTest(backend=backend):
                self.assertTrue(MODULE.uses_host_window_fixture(SimpleNamespace(
                    backend=backend, workload_abi="i386", mode="window", legacy_api=None,
                )))

    def test_self_driven_fixtures_do_not_receive_host_window_input(self):
        for abi, mode, legacy in (("x86_64", "window", None),
                                  ("i386", "smoke", None),
                                  ("i386", "window", "d3d10")):
            with self.subTest(abi=abi, mode=mode, legacy=legacy):
                self.assertFalse(MODULE.uses_host_window_fixture(SimpleNamespace(
                    workload_abi=abi, mode=mode, legacy_api=legacy,
                )))

    def test_candidate_runtime_paths_are_isolated_from_the_baseline(self):
        baseline_disk, baseline_venus = MODULE.development_runtime_paths("baseline")
        candidate_disk, candidate_venus = MODULE.development_runtime_paths("mesa-26.2.3")
        vkd3d_disk, vkd3d_venus = MODULE.development_runtime_paths("vkd3d-3.0.1")
        self.assertNotEqual(baseline_disk, candidate_disk)
        self.assertNotEqual(baseline_disk, vkd3d_disk)
        self.assertNotEqual(baseline_venus, candidate_venus)
        self.assertIn("mesa-26.2.3", str(candidate_disk))
        self.assertIn("26.2.3", str(candidate_venus))
        self.assertIn("vkd3d-3.0.1", str(vkd3d_disk))
        self.assertEqual(vkd3d_venus, baseline_venus)

    def test_unknown_runtime_variant_is_rejected(self):
        with self.assertRaises(ValueError):
            MODULE.development_runtime_paths("not-a-runtime")

    def test_bundle_layout_requires_every_immutable_launch_artifact(self):
        with tempfile.TemporaryDirectory() as temporary:
            bundle = Path(temporary) / "Portwyn.app"
            with self.assertRaises(FileNotFoundError):
                MODULE.bundled_host_artifacts(bundle)

    def test_bundle_process_trace_requires_the_vmm_and_render_server(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            artifacts = MODULE.HostLaunchArtifacts(
                label="application-bundle",
                vmm=root / "Contents/MacOS/portwyn-vmm",
                renderer=root / "Contents/MacOS/virgl_render_server",
                kernel=root / "kernel",
                initrd=root / "initrd",
                seed_disk=root / "seed",
                frameworks=root / "Frameworks",
                bundle=root,
            )
            trace = root / "processes.tsv"
            trace.write_text(
                f"101\t{artifacts.vmm}\tMach-O 64-bit executable arm64\n"
            )
            self.assertEqual(
                MODULE.bundle_processes_seen(trace, artifacts),
                [str(artifacts.renderer)],
            )

    def test_host_failures_are_rejected(self):
        text = "\n".join(
            [
                "virtio-gpu renderer fence 24 timed out after five seconds",
                "npt: dispatch error ctx=6",
                "MAP_BLOB failed for resource 7",
                "fatal ring command stream error; terminating worker",
            ]
        )
        self.assertEqual(
            MODULE.host_failure_markers(text),
            [
                "host:renderer-fence-timeout",
                "host:neptune-dispatch-error",
                "host:map-blob-failure",
                "host:fatal-renderer-worker",
            ],
        )

    def test_clean_host_log_has_no_failures(self):
        self.assertEqual(
            MODULE.host_failure_markers(
                "neptune unixlib wsi: initialized for window 0x20001\n"
            ),
            [],
        )

    def test_dxmt_wsi_accepts_swapchain_recreation(self):
        self.assertEqual(
            MODULE.dxmt_wsi_pixmap_count(
                "PORTWYN_DXMT_WSI_READY:pixmaps=6\n"
                "PORTWYN_DXMT_WSI_PRESENTED:1\n"
            ),
            6,
        )

    def test_dxmt_wsi_requires_ready_marker(self):
        self.assertIsNone(MODULE.dxmt_wsi_pixmap_count("unrelated output\n"))

    def test_backend_mapping_keeps_driver_and_translator_identity_separate(self):
        moltenvk = MODULE.validation_backend("dxvk-moltenvk")
        kosmickrisp = MODULE.validation_backend("dxvk-kosmickrisp")
        self.assertEqual(moltenvk.translator, "dxvk")
        self.assertEqual(kosmickrisp.translator, "dxvk")
        self.assertEqual(moltenvk.host_vulkan_lane, "moltenvk")
        self.assertEqual(kosmickrisp.host_vulkan_lane, "kosmickrisp")
        self.assertNotEqual(
            moltenvk.measurement_backend,
            kosmickrisp.measurement_backend,
        )

    def test_wined3d_validation_is_window_only_and_records_apple_opengl(self):
        backend = MODULE.validation_backend("virgl-cgl")
        self.assertEqual(backend.supported_modes, ("window",))
        self.assertEqual(backend.measurement_backend, "virgl-cgl")
        self.assertEqual(backend.translator, "wined3d")
        self.assertIn("PORTWYN_WINED3D_LOADED", backend.extra_markers)

    def test_wined3d_zink_validation_uses_kosmickrisp(self):
        backend = MODULE.validation_backend("wined3d-zink-kosmickrisp")
        self.assertEqual(backend.supported_modes, ("window",))
        self.assertEqual(backend.measurement_backend, "zink-venus-kosmickrisp")
        self.assertEqual(backend.host_vulkan_lane, "kosmickrisp")
        self.assertEqual(backend.graphics_profile, "wined3d-zink-kosmickrisp")
        self.assertTrue(backend.wined3d)

    def test_legacy_vm_lifecycle_uses_read_only_root_marker_not_render_success(self):
        self.assertEqual(
            MODULE.validation_vm_success_marker("d3d10"),
            "PORTWYN_RUNTIME_ROOT_READONLY",
        )
        self.assertEqual(
            MODULE.validation_vm_success_marker(None),
            "PORTWYN_RUNTIME_COMPLETE",
        )

    def test_llvmpipe_wined3d_is_a_software_smoke_control(self):
        backend = MODULE.validation_backend("wined3d-llvmpipe")
        self.assertEqual(backend.supported_modes, ("smoke",))
        self.assertEqual(backend.measurement_backend, "llvmpipe")
        self.assertEqual(backend.graphics_profile, "wined3d-llvmpipe")
        self.assertIn("PORTWYN_WINED3D_LOADED", backend.extra_markers)

    def test_legacy_api_and_bitness_fail_closed_before_launch(self):
        invalid_argv = (
            ["run_proton_validation.py", "--mode", "window", "--backend", "virgl-cgl", "--legacy-api", "d3d7"],
            ["run_proton_validation.py", "--mode", "window", "--backend", "virgl-cgl", "--legacy-api", "d3d9", "--workload-abi", "arm64"],
            ["run_proton_validation.py", "--mode", "window", "--backend", "dxvk-moltenvk", "--legacy-api", "d3d9"],
        )
        for argv in invalid_argv:
            with self.subTest(argv=argv), mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit) as raised:
                    MODULE.main()
                self.assertEqual(raised.exception.code, 2)

    def test_stream_output_only_requires_d3d10_legacy_fixture(self):
        invalid_argv = (
            ["run_proton_validation.py", "--mode", "window", "--backend", "wined3d-zink-kosmickrisp", "--legacy-stream-output-only"],
            ["run_proton_validation.py", "--mode", "window", "--backend", "wined3d-zink-kosmickrisp", "--legacy-api", "d3d9", "--legacy-stream-output-only"],
        )
        for argv in invalid_argv:
            with self.subTest(argv=argv), mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit) as raised:
                    MODULE.main()
                self.assertEqual(raised.exception.code, 2)

    def test_lavapipe_validation_is_smoke_only_and_cannot_be_ranked_as_hardware(self):
        backend = MODULE.validation_backend("dxvk-lavapipe")
        self.assertEqual(backend.supported_modes, ("smoke",))
        self.assertEqual(backend.measurement_backend, "lavapipe")
        self.assertEqual(backend.graphics_profile, "vulkan-software")
        self.assertIn("PORTWYN_VULKAN_SOFTWARE_DEVICE:", backend.extra_markers)

    def test_hardware_backends_can_run_the_non_graphical_fex_ordering_gate(self):
        self.assertIn("ordering", MODULE.validation_backend("dxvk-moltenvk").supported_modes)
        self.assertIn("ordering", MODULE.validation_backend("dxmt").supported_modes)
        self.assertNotIn("ordering", MODULE.validation_backend("dxvk-lavapipe").supported_modes)

    def test_dxmt_keeps_neptune_specific_evidence(self):
        backend = MODULE.validation_backend("dxmt")
        self.assertTrue(backend.dxmt)
        self.assertEqual(backend.measurement_backend, "neptune-dxmt")
        self.assertIn(
            "PORTWYN_DXMT_PREFIX_READY:arm64ec-neptune",
            backend.extra_markers,
        )

    def test_i386_nonlegacy_matrix_includes_kosmickrisp_window(self):
        self.assertTrue(MODULE.supports_i386_nonlegacy("dxvk-moltenvk", "smoke"))
        self.assertTrue(MODULE.supports_i386_nonlegacy("dxvk-moltenvk", "window"))
        self.assertTrue(MODULE.supports_i386_nonlegacy("dxvk-kosmickrisp", "smoke"))
        self.assertTrue(MODULE.supports_i386_nonlegacy("dxvk-kosmickrisp", "window"))
        self.assertTrue(MODULE.supports_i386_nonlegacy("dxmt", "smoke"))
        self.assertTrue(MODULE.supports_i386_nonlegacy("dxmt", "window"))
        self.assertFalse(MODULE.supports_i386_nonlegacy("dxvk-lavapipe", "smoke"))
        self.assertFalse(MODULE.supports_i386_nonlegacy("dxvk-kosmickrisp", "benchmark"))

    def test_i386_ordering_is_supported_on_both_venus_host_drivers(self):
        for backend in ("dxvk-moltenvk", "dxvk-kosmickrisp"):
            with self.subTest(backend=backend):
                self.assertTrue(MODULE.supports_i386_nonlegacy(backend, "ordering"))

    def test_wine_vkd3d_runtime_proof_requires_builtin_d3d12_and_vkd3d(self):
        guest_init = (
            MODULE.Path(MODULE.__file__).resolve().parents[2]
            / "guest/runtime/portwyn-runtime-init"
        ).read_text()
        proof = guest_init.split(
            'if test "$status" = 0 && test "$wine_vkd3d" = 1; then',
            1,
        )[1].split("    fi\n", 1)[0]
        self.assertIn("Loaded .*d3d12\\.dll\".*: builtin$", proof)
        self.assertIn("Loaded .*dxgi\\.dll\".*: builtin$", proof)
        self.assertIn("vkd3d:[0-9a-f]+:(trace|warn|err):", proof)
        self.assertNotIn("d3d12core\\.dll\".*: builtin$' \"$proton_log\" &&", proof)


if __name__ == "__main__":
    unittest.main()
