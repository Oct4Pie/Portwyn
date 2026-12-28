#!/usr/bin/env python3
"""Verify that a new driver neither reuses nor overwrites an older driver's
MSC cache records. Each driver loads its own converter."""
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.msc.msc_host_common import verify_loaded_libraries
from tools.tests.msc.test_msc_persistent_cache import packets


def main():
    parser = argparse.ArgumentParser()
    for name in ("old-driver", "old-converter", "driver", "converter", "fixtures", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    old_driver, old_converter, driver, converter, fixtures, output = [
        getattr(args, name.replace("-", "_")).resolve()
        for name in ("old-driver", "old-converter", "driver", "converter", "fixtures", "output")
    ]
    output.mkdir(parents=True, exist_ok=False)
    environment = {k: v for k, v in os.environ.items()
                   if not k.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_KK_", "PORTWYN_TEST_"))}
    environment.update(
        DYLD_PRINT_LIBRARIES="1",
        PORTWYN_KK_SHADER_COMPILER="msc", PORTWYN_KK_MSC_COMPARE="1",
        PORTWYN_KK_CACHE_LOG="1", PORTWYN_KK_CACHE_TIMING="1",
        MESA_SHADER_CACHE_DISABLE="false",
        MESA_SHADER_CACHE_DIR=str(output / "shared/mesa"),
        PORTWYN_KK_METAL_CACHE_DIR=str(output / "shared/metal"))
    inputs = [old_converter, converter, fixtures / "msc-buffer-address",
              fixtures / "address-glsl450.spv", Path(__file__).resolve()]
    for bundle in (old_driver, driver):
        inputs += [bundle / "build.lock", bundle / "lib/libvulkan_kosmickrisp.dylib",
                   bundle / "lib/libSPIRV-Tools.dylib", bundle / "loader/lib/libvulkan.1.dylib"]
    (output / "inputs.json").write_text(json.dumps({
        "environment": {k: v for k, v in environment.items()
                        if k.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_"))},
        "sha256": {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in inputs}
    }, indent=2) + "\n")
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    # Pipelines compile in the background; only a dispatch waits for them.
    command = [str(fixtures / "msc-buffer-address"),
               str(fixtures / "address-glsl450.spv")]
    results = []

    def run(tag, bundle, converter):
        env = dict(environment, PORTWYN_KK_MSC_DYLIB=str(converter),
                   DYLD_LIBRARY_PATH=f"{bundle}/lib:{bundle}/loader/lib",
                   VK_DRIVER_FILES=str(bundle / "icd.d/kosmickrisp_mesa_icd.aarch64.json"))
        started = time.monotonic()
        process = subprocess.run(command, env=env, text=True, capture_output=True, timeout=120)
        (output / (tag + ".stdout")).write_text(process.stdout)
        (output / (tag + ".stderr")).write_text(process.stderr)
        cache = re.findall(r"PORTWYN_KK_MSC_CACHE kind=(\S+) result=(\S+) key=(\S+)",
                           process.stderr)
        paths = Counter(re.findall(r"PORTWYN_KK_SHADER_COMPILER path=(\S+)", process.stderr))
        libraries = verify_loaded_libraries(process.stderr, bundle, converter, "msc")
        row = {
            "tag": tag, "exit": process.returncode, "seconds": time.monotonic() - started,
            "cache_events": [{"kind": k, "result": r, "key": key} for k, r, key in cache],
            "cache": dict(Counter(k + "_" + r for k, r, _ in cache)),
            "compiler_paths": dict(paths), "libraries": libraries,
            "output_verified": "output_test=pass" in process.stdout
        }
        row["success"] = libraries["verified"] and (
            process.returncode == 0 and row["output_verified"] and paths.get("msc") == 1
            and not paths.get("msl") and not paths.get("failed"))
        results.append(row)
        (output / "results.json").write_text(json.dumps(results, indent=2) + "\n")
        print(json.dumps(row), flush=True)
        assert row["success"], row
        return row

    old = run("old-cold", old_driver, old_converter)
    old_files = {str(p): hashlib.sha256(p.read_bytes()).hexdigest()
                 for p, *_ in packets(output / "shared/mesa")}
    assert old_files, "The old driver stored no record; upgrade not exercised"

    cold = run("new-cold", driver, converter)
    assert cold["cache"] == {"air_miss": 1}, cold
    old_keys = {event["key"] for event in old["cache_events"]}
    new_keys = {event["key"] for event in cold["cache_events"]}
    assert old_keys.isdisjoint(new_keys), (old_keys, new_keys)
    assert all(hashlib.sha256(Path(p).read_bytes()).hexdigest() == h
               for p, h in old_files.items()), "Old cache records were overwritten"

    warm = run("new-warm", driver, converter)
    assert warm["cache"] == {"air_hit": 1}, warm
    removed = 0
    for path, *_ in list(packets(output / "shared/mesa")):
        if str(path) not in old_files:
            path.unlink()
            removed += 1
    assert removed == 1, removed
    again = run("new-removed", driver, converter)
    assert again["cache"] == {"air_miss": 1}, again
    final = run("new-final-warm", driver, converter)
    assert final["cache"] == {"air_hit": 1}, final
    back = run("old-warm", old_driver, old_converter)
    assert back["cache"] == {"air_hit": 1}, back
    (output / "summary.json").write_text(json.dumps({
        "success": True, "processes": len(results),
        "old_records": old_files, "old_stage_keys": sorted(old_keys),
        "new_stage_keys": sorted(new_keys), "same_cache_directory": True,
        "output_verified": True
    }, indent=2) + "\n")
    print("MSC_CACHE_ABI_UPGRADE_OK processes=" + str(len(results)))


if __name__ == "__main__":
    main()
