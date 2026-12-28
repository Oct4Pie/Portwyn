#!/usr/bin/env python3
"""Exercise exact-size application-cache export using real MSC/MSL pipelines.

Compiles native Vulkan fixtures and tiny shaders, but submits no GPU work.
No VM, display or game is involved.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[3]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--deferred", action="store_true",
                        help="Check queued MSL reuse through the MSC cache after draining the workers")
    parser.add_argument("--headers", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.deferred and args.baseline:
        parser.error("the historical false-incomplete baseline predates queued compilation")
    out = args.out.resolve()
    if not out.is_relative_to((ROOT / "build/results").resolve()):
        parser.error("--out must be under build/results")
    out.mkdir(parents=True, exist_ok=False)
    driver = args.driver.resolve()
    shader_paths = []
    for stage in ("comp", "vert", "geom"):
        shader = out / ("cache." + stage + ".spv")
        build = subprocess.run(["glslangValidator", "-V", "--target-env", "vulkan1.3",
                                str(ROOT / "tools/tests/probes/vulkan" / ("msc_pipeline_cache_export." + stage)),
                                "-o", str(shader)], capture_output=True, text=True)
        (out / (stage + ".build.log")).write_text(build.stdout + build.stderr)
        build.check_returncode()
        shader_paths.append(shader)
    binary = out / "msc_pipeline_cache_export"
    build = subprocess.run(["xcrun", "clang", "-std=c11", "-O2", "-Wall", "-Wextra",
                            "-I" + str(args.headers.resolve()),
                            str(ROOT / "tools/tests/probes/vulkan/msc_pipeline_cache_export.c"),
                            "-L" + str(driver / "loader/lib"),
                            "-Wl,-rpath," + str(driver / "loader/lib"), "-lvulkan", "-o", str(binary)],
                           capture_output=True, text=True)
    (out / "build.log").write_text(build.stdout + build.stderr)
    build.check_returncode()
    base = {k: v for k, v in os.environ.items()
            if not k.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_", "MTL_"))}
    rows = []
    selections = ([("baseline", args.baseline.resolve())] if args.baseline else []) + [("candidate", driver)]
    for name, selected in selections:
        env = dict(base, DYLD_LIBRARY_PATH=str(selected / "lib") + ":" + str(selected / "loader/lib"),
                   DYLD_PRINT_LIBRARIES="1",
                   VK_DRIVER_FILES=str(selected / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
                   PORTWYN_KK_METAL_CACHE_DIR="0", MESA_SHADER_CACHE_DISABLE="true",
                   PORTWYN_KK_MSC_LEAN="1", PORTWYN_KK_SHADER_COMPILER="msc",
                   PORTWYN_KK_MSC_COMPARE="0", PORTWYN_KK_CACHE_LOG="1")
        # The original regression used immediate compilation. Pending shader
        # wrappers decline Vulkan export even after their workers finish.
        # Concurrent compiler processes can interleave partial dyld lines on
        # stderr. Keep the loader check strict and launch one helper at a time.
        env.update(PORTWYN_KK_MSC_OBSERVED="0", PORTWYN_KK_PIPELINE_FUTURES="0",
                   PORTWYN_KK_MSC_WORKERS="1")
        argv = [str(binary), *map(str, shader_paths)]
        if args.deferred:
            argv.append("deferred")
            env.update(PORTWYN_KK_MSC_OBSERVED="1", PORTWYN_KK_PIPELINE_FUTURES="1",
                       PORTWYN_KK_FUTURE_WAIT_IDLE="1", MESA_SHADER_CACHE_DISABLE="false",
                       MESA_SHADER_CACHE_DIR=str(out / "mesa"))
        process = subprocess.run(argv, cwd=out, env=env, capture_output=True, text=True, timeout=120)
        (out / (name + ".stdout")).write_text(process.stdout)
        (out / (name + ".stderr")).write_text(process.stderr)
        parsed = [json.loads(line) for line in process.stdout.splitlines() if line.startswith("{")]
        summaries = [row for row in parsed if row.get("kind") == "summary"]
        loaded = {Path(line.split("> ", 1)[1]).resolve() for line in process.stderr.splitlines()
                  if line.startswith("dyld[") and "> " in line and line.endswith("/libvulkan_kosmickrisp.dylib")}
        paths = re.findall(r"PORTWYN_KK_SHADER_COMPILER path=(\S+)", process.stderr)
        passed = len(summaries) == 1 and loaded == {(selected / "lib/libvulkan_kosmickrisp.dylib").resolve()}
        passed = passed and paths.count("msc") == 16 and paths.count("msl") == 1 and "failed" not in paths
        if args.deferred:
            passed = passed and paths.count("msl-cache") == 1 and (
                "PORTWYN_PIPELINE_FUTURES:enabled=1 " in process.stderr and
                "PORTWYN_KK_FUTURE_MSL_CACHE:result=stored stages=2 " in process.stderr and
                process.stderr.count("PORTWYN_PIPELINE_FUTURE_DRAIN:diagnostic=1 result=0 ") >= 2)
        if summaries:
            summary = summaries[0]
            passed = passed and summary["probes"] == 20 and summary["other_failures"] == 0
            if not args.deferred:
                passed = passed and summary["restored_msl_cache_hit"] == 1
            passed = passed and ((name == "baseline" and process.returncode == 1 and summary["false_incomplete"] > 0)
                                 or (name == "candidate" and process.returncode == 0 and summary["false_incomplete"] == 0))
        row = dict(name=name, command=argv, returncode=process.returncode, passed=bool(passed),
                   summaries=summaries, outputs=parsed, loaded_driver=sorted(map(str, loaded)), compiler_paths=paths)
        rows.append(row)
        (out / "results.json").write_text(json.dumps(rows, indent=2) + "\n")
        print(json.dumps({k: row[k] for k in ("name", "returncode", "passed", "summaries")}), flush=True)
        if not passed:
            raise SystemExit(1)


if __name__ == "__main__":
    main()
