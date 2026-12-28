#!/usr/bin/env python3
"""Run the test programs that need a built KosmicKrisp driver.

They are the `script` lines of tools/validation/allowed_tests.txt and four
check programs. Each one passes, fails, or is named with the reason it can't
run here. Exits 1 on a failure, and when a listed program has no entry below.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from tools.validation.run_all_tests import read_allowed

TESTS = "tools/tests"
KK = "src/kosmickrisp/vulkan"
WLROOTS = "a wlroots release archive (--wlroots)"
BUILD = "a Mesa build folder of this driver (--mesa-build)"


class Missing(Exception):
    """An input this machine doesn't have."""


# Program (below tools/tests): its runs. A {name} is an input or a fixture,
# made on first use.
DRIVER = "--driver {driver} --output {out}"
CONVERTER = f"{DRIVER} --converter {{converter}}"
MESA = "--build {mesa_build} --source {mesa_source} --output {out}"
STRICT = "--driver {driver} --headers {headers} --out {out}"
PROGRAMS = {
    "desktop/test_wlroots_cursor_disable.py": ["{wlroots}/backend/drm/atomic.c"],
    "desktop/test_wlroots_resize_hold.py": ["{wlroots}/xwayland/xwm.c"],
    "graphics/test_kk_depth16_clear.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_descriptor_writes.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_device_destroy.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_emulated_stages.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_converter_results.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_geometry_points.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_geometry_provoking.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_image_copies.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_index_clamp.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_no_attachments.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_occlusion_split.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_pass_restart.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_query_wait.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_root_addresses.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_same_queue_wait.py": ["--source {kk_queue} --out {out}"],
    "graphics/test_kk_shadow_border.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_sparse_freed_memory.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_sparse_residency.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_storage_bounds.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_timestamps.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_kk_wave_gradients.py": [f"{DRIVER} --vulkan-include {{headers}}"],
    "graphics/test_neptune_feedback_pool.py": ["--source-dir {neptune}"],
    "graphics/test_tc_failed_map.py": ["{guest_mesa}"],
    "msc/check_msc_fragment_admission.py": [DRIVER],
    "msc/check_msc_gpl_prewarm.py": [f"{CONVERTER} --fixture {{vertex}}"],
    "msc/check_msc_tess_draw.py": [DRIVER],
    "msc/run_msc_address_creation.py": [f"{CONVERTER} --fixtures {{address}} --execute-output"],
    "msc/test_msc_address_vectors.py": [MESA],
    "msc/test_msc_buffer_pointer_shapes.py": [MESA],
    "msc/test_msc_cache_abi_upgrade.py": [
        f"{CONVERTER} --old-driver {{old_driver}} --old-converter {{old_driver}}/lib/libmetalirconverter.dylib "
        "--fixtures {address}"],
    "msc/test_msc_cache_codec.py": ["--output {out}.txt"],
    "msc/test_msc_cache_outer.py": [
        "--source {mesa_source} --patched {mesa_source} --archives {archives} --output {out}"],
    "msc/test_msc_cache_singleflight.py": [
        f"{CONVERTER} --probe {{cache}}/cache-probe --supported {{shaders}}/msc_cache_clear.comp.spv "
        "--unsupported {address}/address-glsl450.spv --formerly-unsupported-native"],
    "msc/test_msc_cube_gradients.py": [CONVERTER],
    "msc/test_msc_failure_capture.py": [f"{CONVERTER} --fixture {{minlod}}/build"],
    "msc/test_msc_graphics_cache.py": [f"{CONVERTER} --executable {{sample}}/sample --shaders {{sample}}"],
    "msc/test_msc_lean_upgrade.py": [f"{STRICT} --shaders {{border}} --matrix --default-policy",
                                     f"{STRICT} --shaders {{border}} --matrix --default-policy "
                                     "--observed-emulation --prune-emulation"],
    "msc/test_msc_min_lod.py": [CONVERTER, f"{CONVERTER} --separate --filter-pattern --sampler-clamp"],
    "msc/test_msc_no_converter.py": [f"{DRIVER} --fixtures {{address}}"],
    "msc/test_msc_persistent_cache.py": [f"{CONVERTER} --compute-output {{cache}}/compute-output "
                                         "--corpus {shaders}"],
    "msc/test_msc_pipeline_cache_export.py": [STRICT, f"{STRICT} --deferred"],
    "msc/test_msc_push_ranges.py": [f"{MESA} --corpus {{recordings}}"],
    "msc/test_msc_recent_air.py": [f"{DRIVER} --fixture {{recovery}}"],
    "msc/test_msc_sampler_sparse_minlod.py": [CONVERTER],
    "msc/test_msc_sdk.py": ["--source {sdk} --output {out}.json"],
    "msc/test_msc_software_reduction.py": [STRICT + " {apple9}"],
    "msc/test_msc_sparse_texel_rebind.py": [f"{CONVERTER} --build {{texel}}"],
    "msc/test_msc_transform_feedback.py": [CONVERTER],
    "msc/test_msc_vertex_clamp.py": [f"{MESA} --draw {{mesa_source}}/{KK}/kk_cmd_draw.c"],
    "msc/test_msc_vertex_edges.py": [f"{CONVERTER} --fixture {{vertex}}"],
    "msc/test_msc_vertex_input.py": [f"{CONVERTER} --fixture {{vertex}} --signed16 --partial-position",
                                     f"{CONVERTER} --fixture {{vertex}} --gpl-separated --runtime-layout"],
    "msc/test_msc_vertex_packed_float.py": [f"{MESA} --header {{mesa_source}}/{KK}/kk_msc_vertex.h"],
    "msc/test_msc_worker_converter_hash.py": [DRIVER],
    "msc/test_msc_worker_idle.py": ["--after {driver} --fixture {idle} --output {out}"],
    "msc/test_msc_worker_recovery.py": [f"{CONVERTER} --fixture {{recovery}}"],
    "msc/test_msc_worker_survival.py": [f"{CONVERTER} --fixture {{texel}}"],
    "msc/test_msc_worker_transport.py": ["--output {out}"],
    "msc/test_msc_worker_warm.py": [f"--headers {{kk_headers}}/{KK} --output {{out}}"],
}
LINUX = "needs an ARM64 Linux container with a built Fossilize replayer"
ELSEWHERE = dict.fromkeys((
    "msc/test_msc_capture_launch_cpu.py", "msc/test_msc_capture_loader_cpu.py",
    "msc/test_msc_device_import_cpu.py", "msc/test_msc_device_recording_cpu.py",
    "msc/test_msc_runtime_replay_cpu.py"), LINUX)


@dataclass
class Row:
    program: str
    state: str
    seconds: float = 0
    text: str = ""


@dataclass
class Inputs:
    """Values for the {names} above. A method named like one makes it."""
    root: Path
    args: argparse.Namespace
    out: Path
    limit: int
    made: dict = field(default_factory=dict)

    def __getitem__(self, name):
        if name not in self.made:
            try:
                self.made[name] = getattr(self, "make_" + name)(self.out / "fixtures" / name)
            except Exception as error:  # Kept, so the next program that needs it says so too.
                self.made[name] = error
        if isinstance(self.made[name], Exception):
            raise self.made[name]
        return self.made[name]

    def option(self, name, reason):
        value = getattr(self.args, name)
        if not value:
            raise Missing(f"needs {reason}")
        if not value.exists():
            raise Missing(f"no {value}")
        return value.resolve()

    def command(self, *command, cwd=None, env=None):
        code, text = bounded(list(map(str, command)), cwd or self.root, self.limit, env)
        if code:
            raise RuntimeError(f"fixture failed ({code}): {' '.join(map(str, command))[:160]}\n{text[-3000:]}")

    def builder(self, name, out, *arguments):
        if not (self.root / TESTS / "msc" / name).is_file():
            raise Missing(f"no {name} in this checkout")
        self.command(sys.executable, self.root / TESTS / "msc" / name, *arguments, "--output", out)
        return out

    def spirv(self, source, target, *flags):
        target.parent.mkdir(parents=True, exist_ok=True)
        self.command("glslangValidator", "-V", "--target-env", "vulkan1.3", *flags,
                     self.root / TESTS / source, "-o", target)

    def program(self, source, target):
        target.parent.mkdir(parents=True, exist_ok=True)
        loader = self["loader"]
        self.command("clang", "-std=c11", "-O2", "-arch", "arm64", "-I", self["headers"], self.root / TESTS / source,
                     loader / "libvulkan.1.dylib", f"-Wl,-rpath,{loader}", "-o", target)
        return target

    def make_driver(self, _):
        return self.args.driver

    def make_converter(self, _):
        path = self.args.driver / "lib/libmetalirconverter.dylib"
        if not path.is_file():
            raise Missing("the driver was built without the Metal Shader Converter")
        return path

    def make_loader(self, _):
        return self.args.driver / "loader/lib"

    def make_headers(self, _):
        return self.args.driver / "loader"

    def make_old_driver(self, _):
        return self.option("old_driver", "an older driver folder with a converter (--old-driver)")

    def make_recordings(self, _):
        return self.option("recordings", "a folder of game recordings (--recordings)")

    def make_neptune(self, _):
        return self.option("neptune", "a patched Neptune source (--neptune); build-neptune-guest runs it too")

    def make_sdk(self, _):
        return self.option("sdk", "the converter SDK (docs/BUILDING.md)")

    def make_mesa_build(self, _):
        return self.option("mesa_build", BUILD)

    def make_mesa_source(self, _):
        """The source tree the build folder was configured with, relative to it."""
        build = self["mesa_build"]
        found = re.search(r'"file": "([^"]+)/src/kosmickrisp/vulkan/kk_cmd_draw\.c"',
                          (build / "compile_commands.json").read_text())
        if not found:
            raise Missing(f"{build} is no KosmicKrisp build")
        return (build / found[1]).resolve()

    def make_archives(self, out):
        """One flat folder, the way test_msc_cache_outer.py wants it."""
        build = self["mesa_build"]
        out.mkdir(parents=True)
        for name in ("compile_commands.json", "src/util/libmesa_util.a", "src/util/libmesa_util_simd.a",
                     "src/util/blake3/libblake3.a", "src/c11/impl/libmesa_util_c11.a"):
            (out / Path(name).name).symlink_to(build / name)
        return out

    def make_apple9(self, _):
        chip = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout
        found = re.match(r"Apple M(\d+)", chip)
        return "--pre-apple10-hardware" if found and int(found[1]) < 5 else ""

    # Fixtures built by their own scripts.
    def make_address(self, out):
        return self.builder("build_msc_address_probe.py", out, "--loader", self["loader"])

    def make_cache(self, out):
        return self.builder("build_msc_cache_probes.py", out, "--loader", self["loader"])

    def make_vertex(self, out):
        return self.builder("build_msc_vertex_fixture.py", out, "--loader", self["loader"])

    def make_texel(self, out):
        return self.builder("build_msc_sparse_texel_rebind.py", out, "--loader", self["loader"])

    def make_recovery(self, out):
        return self.builder("build_msc_worker_recovery.py", out, "--loader", self["loader"])

    def make_minlod(self, out):
        return self.builder("test_msc_sampler_sparse_minlod.py", out, "--build-only",
                            "--driver", self["driver"], "--converter", self["converter"])

    # Fixtures no script builds.
    def make_idle(self, out):
        return self.program("msc/msc_worker_idle.c", out / "idle")

    def make_shaders(self, out):
        for name in ("msc_cache_clear.comp", "msc_cache_groups.comp"):
            self.spirv(f"msc/{name}", out / f"{name}.spv")
        return out

    def make_border(self, out):
        for kind, name in enumerate(("float", "uint", "sint")):
            for separate, suffix in enumerate(("combined", "separate")):
                self.spirv("msc/msc_custom_border.comp", out / f"{name}-{suffix}.spv",
                           f"-DKIND={kind}", f"-DSEPARATE={separate}")
        return out

    def make_sample(self, out):
        for target, source in {"fullscreen.vert": "probes/vulkan/msc_sample_output.vert",
                               "sample.frag": "probes/vulkan/msc_sample_output.frag",
                               "input.frag": "msc/msc_sample_input.frag",
                               "qualified.frag": "msc/msc_sample_qualified.frag",
                               "constant.frag": "msc/msc_sample_constant.frag"}.items():
            self.spirv(source, out / f"{target}.spv")
        self.program("probes/vulkan/msc_sample_output.c", out / "sample")
        return out

    # Sources with today's patches.
    def make_kk_headers(self, out):
        return self.kosmickrisp(out, [f"{KK}/kk_msc_worker.h", f"{KK}/kk_msc_worker_transport.h",
                                      f"{KK}/kk_pipeline_future.h"])

    def make_kk_queue(self, out):
        name = f"{KK}/kk_queue.c"
        builder = (self.root / "scripts/build/host/build-kosmickrisp-host").read_text()
        self.checkout_file(out, "mesa-kosmickrisp-main", re.search(r"^mesa_revision=(\w+)$", builder, re.M)[1], name)
        return self.kosmickrisp(out, [name])

    def kosmickrisp(self, out, names):
        sys.path.insert(0, str(self.root / TESTS / "graphics"))
        from kk_patched_files import patched_files
        # The builder starts some files from the copy in tools/.
        starts = {name: f"tools/{Path(name).name}" for name in names}
        return patched_files({name: start if (self.root / start).is_file() else None
                              for name, start in starts.items()}, out, self.root)

    def make_guest_mesa(self, out):
        name = "src/gallium/auxiliary/util/u_threaded_context.c"
        settings = (self.root / "config/guest-mesa-stable.env").read_text()
        revision = re.search(r"^guest_mesa_stable_revision=['\"]?(\w+)", settings, re.M)[1]
        self.checkout_file(out, "mesa-guest-stable-20261009", revision, name)
        return self.patch(out, "mesa", [name])

    def make_wlroots(self, out):
        names = ["backend/drm/atomic.c", "xwayland/xwm.c"]
        with tarfile.open(self.option("wlroots", WLROOTS)) as archive:
            for name in names:
                member = next((m for m in archive if m.name.partition("/")[2] == name), None)
                if not member:
                    raise Missing(f"no {name} in {self.args.wlroots}")
                (out / name).parent.mkdir(parents=True, exist_ok=True)
                (out / name).write_bytes(archive.extractfile(member).read())
        return self.patch(out, "wlroots", names)

    def checkout_file(self, out, checkout, revision, name):
        folder = self.root / "build/upstream" / checkout
        shown = subprocess.run(["git", "-C", str(folder), "show", f"{revision}:{name}"], capture_output=True)
        if shown.returncode:
            raise Missing(f"no {name} at {revision[:12]} in build/upstream/{checkout}")
        (out / name).parent.mkdir(parents=True, exist_ok=True)
        (out / name).write_bytes(shown.stdout)

    def patch(self, out, project, names):
        manifest = tomllib.loads((self.root / f"patches/{project}.toml").read_text())
        for patch in (p["file"] for p in manifest["patch"] if p["state"] == "applied"):
            path = self.root / "patches" / project / patch
            if any(f"+++ b/{name}" in path.read_text() for name in names):
                self.command("git", "apply", *(f"--include={name}" for name in names), path, cwd=out,
                             env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(out.parent)))
        return out


def bounded(command, cwd, limit, env=None):
    """Exit code (None at the time limit) and output. Ends the command's process group if it has to stop early."""
    process = subprocess.Popen(command, cwd=cwd, env=env, text=True, errors="replace", stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
    try:
        text = process.communicate(timeout=limit)[0]
        return process.returncode, text
    except subprocess.TimeoutExpired as late:
        os.killpg(process.pid, signal.SIGKILL)
        try:
            return None, process.communicate(timeout=10)[0]
        except subprocess.TimeoutExpired:
            return None, (late.output or b"").decode(errors="replace")
    except KeyboardInterrupt:
        os.killpg(process.pid, signal.SIGKILL)
        raise


def run(program, inputs, limit):
    start = time.monotonic()
    name = Path(program).stem
    texts = []
    try:
        if program in ELSEWHERE:
            raise Missing(ELSEWHERE[program])
        for number, line in enumerate(PROGRAMS[program], 1):
            out = inputs.out / (name if len(PROGRAMS[program]) == 1 else f"{name}-{number}")
            inputs.made["out"] = out
            arguments = [text for text in (word.format_map(inputs) for word in line.split()) if text]
            code, text = bounded([sys.executable, str(inputs.root / TESTS / program), *arguments], inputs.root, limit)
            texts.append(text)
            (inputs.out / "logs" / f"{out.name}.log").write_text(text)
            if code != 0:
                state = "TIMED OUT" if code is None else f"FAILED ({code})"
                return Row(program, state, time.monotonic() - start, text)
    except Missing as reason:
        return Row(program, "not run", time.monotonic() - start, str(reason))
    except Exception as error:
        return Row(program, "FAILED (fixture)", time.monotonic() - start, f"{type(error).__name__}: {error}")
    return Row(program, "ok", time.monotonic() - start, "\n".join(texts))


def last_words(row):
    """The line that says what went wrong."""
    if row.state == "not run":
        return row.text
    errors = re.findall(r"^(?:\w*(?:Error|Exception|Exit)\b.*|fixture failed.*|.*\berror: .*)$", row.text, re.M)
    lines = [line for line in row.text.splitlines() if line.strip()]
    return (errors or lines or ["no output"])[-1].strip()[:200]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("driver", type=Path, help="built driver folder, with lib/, icd.d/ and loader/")
    parser.add_argument("--mesa-build", type=Path, help="Mesa build folder this driver came from, with its source")
    parser.add_argument("--old-driver", type=Path, help="an earlier driver, for the shader cache upgrade")
    parser.add_argument("--recordings", type=Path, help="folder of Fossilize recordings (*.foz)")
    parser.add_argument("--wlroots", type=Path, help="wlroots release archive the guest is built from")
    parser.add_argument("--neptune", type=Path, help="patched Neptune source")
    parser.add_argument("--sdk", type=Path, help="converter SDK (default: the pinned copy)")
    parser.add_argument("--output", type=Path, help="new folder in build/results")
    parser.add_argument("--only", default="", help="run programs whose path contains this")
    parser.add_argument("--timeout", type=int, default=1800, help="seconds for one run of a program")
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        parser.error("needs an Apple-silicon Mac")
    root = args.root.resolve()
    args.driver = args.driver.resolve()
    for name in ("lib/libvulkan_kosmickrisp.dylib", "icd.d/kosmickrisp_mesa_icd.aarch64.json",
                 "loader/lib/libvulkan.1.dylib", "loader/vulkan/vulkan.h"):
        if not (args.driver / name).is_file():
            parser.error(f"{args.driver} has no {name}")
    absent = [tool for tool in ("clang", "glslangValidator", "spirv-val") if not shutil.which(tool)]
    if absent:
        parser.error(f"not installed: {', '.join(absent)}")
    pin = json.loads((root / "config/metal-shader-converter.json").read_text())
    args.sdk = args.sdk or root / pin["stable_path"]
    results = root / "build/results"
    out = (args.output or results / time.strftime("driver-tests-%Y%m%d-%H%M%S")).resolve()
    if not out.is_relative_to(results.resolve()):
        parser.error("--output must be in build/results")
    (out / "logs").mkdir(parents=True)
    os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
    # A program's own git commands must not reach the caller's repository.
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
        os.environ.pop(name, None)

    listed = {name.removeprefix(f"{TESTS}/") for name in read_allowed(root / "tools/validation/allowed_tests.txt").scripts}
    known = PROGRAMS.keys() | ELSEWHERE.keys()
    chosen = sorted(name for name in listed | known if args.only in name)
    if not chosen:
        parser.error("no such program")
    inputs = Inputs(root, args, out, args.timeout)
    rows = []
    for program in chosen:
        if program not in known:
            row = Row(program, "FAILED", text="driver_tests.py doesn't know its arguments")
        elif program not in listed and "/test_" in program:
            row = Row(program, "FAILED", text="not a script in allowed_tests.txt")
        else:
            row = run(program, inputs, args.timeout)
        rows.append(row)
        print(f"{row.state:<17}{row.seconds:6.0f} s  {program}", flush=True)
        if row.state != "ok":
            print(f"    {last_words(row)}", flush=True)
    bad = [row for row in rows if row.state not in ("ok", "not run")]
    skipped = sum(row.state == "not run" for row in rows)
    print(f"{len(rows)} programs: {len(rows) - len(bad) - skipped} ok, {len(bad)} failed, {skipped} not run. Logs: {out}/logs")
    return bool(bad)


if __name__ == "__main__":
    raise SystemExit(main())
