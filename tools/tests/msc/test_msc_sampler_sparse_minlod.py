#!/usr/bin/env python3
"""Qualify sparse sampler/view LOD ordering using actual mip residency."""
import argparse
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import signal
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.msc.msc_host_common import verify_compiler_selection, verify_loaded_libraries

PHASES = ["both-resident", "forced-only", "original-only", "restored"]
MAPPINGS = [(True, True), (False, True), (True, False), (True, True)]
CASES = ["forced-lod", "forced-grad", "original-lod", "original-grad"]
COLORS = [(0.25, 0.375, 0.5, 0.625), (0.75, 0.625, 0.5, 0.375)]
FEATURE_LINE = ("MSC_SAMPLER_SPARSE_FEATURES minLod=1 sparseBinding=1 "
                "sparseResidencyImage2D=1 shaderResourceResidency=1 all_other_features=0")
STATUS_BOUNDARY = "native sparse residency status unsupported by converter"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def clean_environment():
    return {key: value for key, value in os.environ.items()
            if not key.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_KK_", "PORTWYN_TEST_", "DXIL_"))}


def build_fixture(driver, output):
    root = Path(__file__).resolve().parents[3]
    sources = [root / "tools/tests/msc/msc_sampler_sparse_minlod.c",
               root / "tools/tests/msc/msc_sampler_sparse_minlod.comp", Path(__file__).resolve()]
    output.mkdir(parents=True, exist_ok=False)
    snapshot = output / "sources"
    snapshot.mkdir()
    for path in sources:
        shutil.copyfile(path, snapshot / path.name)
    tools = {name: Path("/opt/homebrew/bin") / name
             for name in ("glslangValidator", "spirv-val", "spirv-dis")}
    tools["clang"] = Path("/usr/bin/clang")
    manifest = {
        "success": False,
        "source_sha256": {str(path): digest(path) for path in sources},
        "tools": {name: {"path": str(path), "sha256": digest(path)}
                  for name, path in tools.items()},
        "commands": [],
        "purpose": "A1b-R2, selected sparse mip residency after sampler then image-view LOD",
        "primary_sources": [
            "https://github.com/KhronosGroup/Vulkan-Docs/blob/193ebe195f47ffc5004683d1659e71c725658c4d/chapters/textures.adoc",
            "https://docs.vulkan.org/spec/latest/chapters/sparsemem.html",
            "https://github.com/KhronosGroup/glslang/blob/e2bb10631198bc9d73daf752d9170608d5e2c8bd/Test/spv.1.4.sparseTexture.frag",
        ],
    }

    def command(arguments):
        arguments = [str(value) for value in arguments]
        result = subprocess.run(arguments, env=clean_environment(), text=True,
                                capture_output=True, timeout=45)
        manifest["commands"].append({"command": arguments, "exit": result.returncode,
                                     "stdout": result.stdout, "stderr": result.stderr})
        save(output / "build-inputs.json", manifest)
        if result.returncode:
            raise RuntimeError(f"Fixture build failed: {arguments}\n{result.stdout}\n{result.stderr}")

    try:
        for name, path in tools.items():
            result = subprocess.run([str(path), "--version"], env=clean_environment(),
                                    capture_output=True, text=True, timeout=15)
            manifest["tools"][name]["version"] = result.stdout + result.stderr
        for variant, status in (("colour", 0), ("status", 1)):
            binary = output / f"{variant}.spv"
            assembly = output / f"{variant}.spvasm"
            command([tools["glslangValidator"], "-V", "--target-env", "vulkan1.2",
                     "-S", "comp", f"-DSTATUS_MODE={status}", sources[1], "-o", binary])
            command([tools["spirv-val"], "--target-env", "vulkan1.2", binary])
            command([tools["spirv-dis"], binary, "-o", assembly])
            text = assembly.read_text()
            expected = "OpImageSparseSampleExplicitLod" if status else "OpImageSampleExplicitLod"
            if len(re.findall(r"\b" + expected + r"\b", text)) != 4:
                raise RuntimeError(f"{variant}: expected four explicit-LOD/Grad sample operations")
            if text.count("OpCapability SparseResidency") != status:
                raise RuntimeError(f"{variant}: unexpected sparse capability count")
            if text.count("OpImageSparseTexelsResident") != 4 * status:
                raise RuntimeError(f"{variant}: unexpected live sparse residency-consumer count")
        command([tools["clang"], "-O2", "-Wall", "-Wextra", "-Werror",
                 "-I/opt/homebrew/include", sources[0],
                 "-L" + str(driver / "loader/lib"), "-lvulkan.1",
                 "-Wl,-rpath," + str(driver / "loader/lib"), "-lm",
                 "-o", output / "msc-sampler-sparse-minlod"])
        outputs = [output / "msc-sampler-sparse-minlod", *sorted(output.glob("*.spv")),
                   *sorted(output.glob("*.spvasm")), *sorted(snapshot.iterdir())]
        manifest["outputs_sha256"] = {str(path): digest(path) for path in outputs}
        manifest["header_sha256"] = {
            str(path): digest(path) for path in sorted(Path("/opt/homebrew/include/vulkan").glob("*.h"))
        }
        manifest["success"] = True
    finally:
        save(output / "build-inputs.json", manifest)
    return output


def validate_build(build):
    manifest = json.loads((build / "build-inputs.json").read_text())
    if manifest.get("success") is not True:
        raise RuntimeError("The supplied fixture build is incomplete")
    for name, expected in manifest["outputs_sha256"].items():
        path = Path(name)
        if not path.is_file() or digest(path) != expected:
            raise RuntimeError(f"Frozen fixture output changed: {path}")


def invoke(command, environment, timeout):
    process = subprocess.Popen(command, env=environment, text=True,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               start_new_session=True)
    timed_out = False
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        stdout, stderr = process.communicate()
    return process.returncode, stdout, stderr, timed_out


def inspect_records(records, status):
    profiles = [row for row in records if row.get("kind") == "profile"]
    pipelines = [row for row in records if row.get("kind") == "pipeline"]
    phases = [row for row in records if row.get("kind") == "phase"]
    summaries = [row for row in records if row.get("kind") == "summary"]
    checks = {
        "exact_records": len(records) == 7 and len(profiles) == 1 and len(pipelines) == 1 and len(summaries) == 1,
        "pipeline_created": len(pipelines) == 1 and pipelines[0] == {
            "kind": "pipeline", "created": True, "vk_result": 0},
        "profile": len(profiles) == 1 and profiles[0].get("status_consumed") == status and
            profiles[0].get("base_mip") == 1 and profiles[0].get("view_min_lod") == 2 and
            profiles[0].get("sampler_max_lod") == 0.25 and profiles[0].get("mip_tail_first", 0) > 2,
        "exact_phases": [row.get("name") for row in phases] == PHASES,
    }
    color_mismatches = residency_mismatches = 0
    expected_colors = [16, 8, 8, 16]
    shapes = len(phases) == 4
    for index, row in enumerate(phases):
        if index >= 4:
            shapes = False
            break
        original, forced = MAPPINGS[index]
        expected = {
            "original_bound": original, "forced_bound": forced,
            "color_checks": expected_colors[index], "residency_checks": 4 if status else 0,
            "guard_checks": 43, "marker_checks": 1, "undefined_color_words": 16 - expected_colors[index],
        }
        shapes &= all(row.get(key) == value for key, value in expected.items())
        samples = row.get("samples", [])
        shapes &= [sample.get("case") for sample in samples] == CASES
        for sample_index, sample in enumerate(samples):
            if sample_index >= 4:
                shapes = False
                break
            bits = sample.get("color_bits", [])
            if len(bits) != 4 or any(type(word) is not int or not 0 <= word <= 0xffffffff for word in bits):
                shapes = False
                continue
            mip = 1 if sample_index < 2 else 0
            resident = MAPPINGS[index][mip]
            if resident:
                values = [struct.unpack("=f", struct.pack("=I", word))[0] for word in bits]
                color_mismatches += sum(not math.isfinite(value) or abs(value - wanted) > 1e-6
                                        for value, wanted in zip(values, COLORS[mip]))
            if status:
                residency_mismatches += sample.get("residency") != int(resident)
            else:
                shapes &= sample.get("residency") == 1
    checks["phase_shapes"] = bool(shapes)
    checks["oracle_reconciliation"] = bool(shapes) and all(
        type(row.get("mismatches")) is int for row in phases) and sum(
            row["mismatches"] for row in phases) == color_mismatches + residency_mismatches
    checks["independent_color_oracle"] = shapes and color_mismatches == 0
    checks["independent_residency_oracle"] = shapes and residency_mismatches == 0
    expected_summary = {
        "kind": "summary", "phases": 4, "pipelines": 1, "descriptor_generations": 1,
        "color_checks": 48, "residency_checks": 16 if status else 0,
        "guard_checks": 172, "marker_checks": 4, "mismatches": 0,
        "output_verified": True, "nonresident_zero_checked": False,
    }
    checks["summary"] = len(summaries) == 1 and summaries[0] == expected_summary
    checks["phase_output"] = len(phases) == 4 and all(row.get("mismatches") == 0 for row in phases)
    return checks, color_mismatches, residency_mismatches


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("driver", "converter", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--build", type=Path, help="Reuse the identical frozen fixture build for a red baseline")
    parser.add_argument("--build-only", action="store_true", help="Build and validate SPIR-V; do not run Vulkan")
    parser.add_argument("--variant", choices=("colour", "status", "all"), default="all")
    parser.add_argument("--mode", choices=("msl", "msc", "both"), default="both")
    parser.add_argument("--timeout", type=int, default=45)
    args = parser.parse_args()
    if not 1 <= args.timeout <= 60:
        parser.error("--timeout must be between 1 and 60 seconds")
    driver, converter, output = [getattr(args, name).resolve() for name in ("driver", "converter", "output")]
    output.mkdir(parents=True, exist_ok=False)
    build = args.build.resolve() if args.build else build_fixture(driver, output / "build")
    validate_build(build)
    if args.build_only:
        print(json.dumps({"built": True, "gpu_run": False, "build": str(build)}))
        return 0

    base = clean_environment()
    base.update(DYLD_LIBRARY_PATH=f"{driver}/lib:{driver}/loader/lib", DYLD_PRINT_LIBRARIES="1",
                VK_DRIVER_FILES=str(driver / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
                PORTWYN_KK_MSC_DYLIB=str(converter), PORTWYN_KK_MSC_COMPARE="1",
                PORTWYN_KK_CACHE_LOG="1", PORTWYN_KK_METAL_CACHE_DIR="0", MESA_SHADER_CACHE_DISABLE="true")
    files = [driver / "lib/libvulkan_kosmickrisp.dylib", driver / "build.lock",
             driver / "lib/libSPIRV-Tools.dylib", driver / "loader/lib/libvulkan.1.dylib",
             converter, build / "build-inputs.json", build / "msc-sampler-sparse-minlod",
             Path(__file__).resolve(), Path(__file__).resolve().parents[2] / "msc/msc_host_common.py",
             *sorted(build.glob("*.spv"))]
    save(output / "inputs.json", {
        "strict_native": True, "fallback_allowed": False, "build": str(build),
        "feature_profile": FEATURE_LINE, "nonresident_zero_required": False,
        "environment": {key: value for key, value in base.items()
                        if key.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_", "DXIL_"))},
        "sha256": {str(path): digest(path) for path in files},
    })
    variants = ("colour", "status") if args.variant == "all" else (args.variant,)
    modes = ("msl", "msc") if args.mode == "both" else (args.mode,)
    results = []
    for variant in variants:
        status = variant == "status"
        for mode in modes:
            tag = f"{mode}-{variant}"
            environment = dict(base, PORTWYN_KK_SHADER_COMPILER=mode)
            command = [str(build / "msc-sampler-sparse-minlod"), str(build / f"{variant}.spv"),
                       "1" if status else "0"]
            code, stdout, stderr, timed_out = invoke(command, environment, args.timeout)
            (output / f"{tag}.stdout").write_text(stdout)
            (output / f"{tag}.stderr").write_text(stderr)
            parse_error = None
            try:
                records = [json.loads(line) for line in stdout.splitlines() if line.strip()]
                if any(not isinstance(row, dict) for row in records):
                    raise ValueError("Non-object output record")
            except (ValueError, TypeError) as error:
                records, parse_error = [], str(error)
            checks, color_mismatches, residency_mismatches = inspect_records(records, status)
            loaded = verify_loaded_libraries(stderr, driver, converter, mode)
            selection = verify_compiler_selection(stderr)
            paths = dict(Counter(re.findall(r"PORTWYN_KK_SHADER_COMPILER path=(\S+)", stderr)))
            compiler_ok = (selection["verified"] and paths == {"msc": 1}) if mode == "msc" else (
                not paths and not loaded["loaded"]["converter"])
            checks.update(
                completed=code == 0 and not timed_out,
                valid_json=parse_error is None,
                loaded_libraries=loaded["verified"],
                compiler_selection=compiler_ok,
                enabled_features=stderr.count(FEATURE_LINE) == 1,
            )
            boundary = (status and mode == "msc" and code != 0 and not timed_out and
                        STATUS_BOUNDARY in stderr and not paths.get("msl") and
                        not any(row.get("kind") == "phase" for row in records))
            unsupported = code == 77 and any(row.get("kind") == "unsupported" for row in records)
            classification = ("pass" if all(checks.values()) else "native-status-boundary" if boundary else
                              "not-supported" if unsupported else "timeout" if timed_out else "fail")
            row = {
                "tag": tag, "mode": mode, "variant": variant, "command": command, "exit": code,
                "timeout": timed_out, "parse_error": parse_error, "classification": classification,
                "native_output_qualified": mode == "msc" and all(checks.values()),
                "actual_residency_checked": status and checks["phase_shapes"],
                "color_mismatches": color_mismatches, "residency_mismatches": residency_mismatches,
                "sensitive_residency_failure": status and checks["phase_shapes"] and checks["profile"] and
                    checks["oracle_reconciliation"] and checks["enabled_features"] and compiler_ok and
                    loaded["verified"] and not timed_out and color_mismatches == 0 and residency_mismatches > 0,
                "checks": checks, "records": records, "loader": loaded, "compiler_paths": paths,
                "success": all(checks.values()),
            }
            results.append(row)
            save(output / "results.json", results)
            print(json.dumps({"tag": tag, "classification": classification,
                              "color_mismatches": color_mismatches,
                              "residency_mismatches": residency_mismatches,
                              "failed_checks": [name for name, passed in checks.items() if not passed]}),
                  flush=True)
    summary = {
        "processes": len(results), "passed": sum(row["success"] for row in results),
        "native_status_blocked": sum(row["classification"] == "native-status-boundary" for row in results),
        "not_supported": sum(row["classification"] == "not-supported" for row in results),
        "sensitive_residency_failures": sum(row["sensitive_residency_failure"] for row in results),
        "actual_residency_output_passes": sum(row["variant"] == "status" and row["success"] for row in results),
        "native_residency_output_passes": sum(row["variant"] == "status" and row["native_output_qualified"]
                                              for row in results),
        "nonresident_zero_checked": False,
        # Strict converter mode can't build the status shader; the driver uses Metal text.
        "skipped": [row["tag"] for row in results if row["classification"] == "native-status-boundary"],
        "success": all(row["success"] or row["classification"] == "native-status-boundary"
                       for row in results),
    }
    save(output / "summary.json", summary)
    print(json.dumps(summary), flush=True)
    return 0 if summary["success"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
