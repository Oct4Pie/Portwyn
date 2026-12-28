"""Check repeated shader reads and repair using the worker recovery fixture."""
import argparse
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from tools.msc.msc_host_common import verify_loaded_libraries


def main():
    from tools.tests.msc.test_msc_persistent_cache import change_packet, packets

    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("driver", "fixture", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    if not __debug__:
        parser.error("requires assertions")
    driver, fixture, out = (x.resolve() for x in (args.driver, args.fixture, args.output))
    out.mkdir(parents=True, exist_ok=False)
    converter = driver / "lib/libmetalirconverter.dylib"
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_", "MTL_"))}
    env.update(DYLD_LIBRARY_PATH=f"{driver}/lib:{driver}/loader/lib", DYLD_PRINT_LIBRARIES="1",
               VK_DRIVER_FILES=str(driver / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
               PORTWYN_KK_MSC_DYLIB=str(converter), PORTWYN_KK_SHADER_COMPILER="msc",
               PORTWYN_KK_MSC_COMPARE="1", PORTWYN_KK_MSC_WORKERS="1", PORTWYN_KK_CACHE_LOG="1",
               PORTWYN_KK_CACHE_TIMING="1", PORTWYN_KK_METAL_CACHE_DIR="0",
               MESA_SHADER_CACHE_DIR=str(out / "mesa"))

    def run(tag, repeats, invalid=0, disabled=False, require_warm=False):
        # Mode 3 uses specialization salts A, A, B without injecting a failure.
        proc = subprocess.run([fixture / "msc-worker-recovery", fixture / "worker-recovery.spv",
                               "3", "1"], env=dict(env, MESA_SHADER_CACHE_DISABLE=str(int(disabled))),
                              capture_output=True, text=True, timeout=45)
        (out / (tag + ".log")).write_text(proc.stderr + proc.stdout)
        proc.check_returncode()
        libs = verify_loaded_libraries(proc.stderr, driver, converter, "msc")
        assert libs["verified"], libs
        rows = [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]
        summary = next(r for r in rows if r["kind"] == "summary")
        assert summary["checked_words"] == 816 and summary["mismatches"] == 0, summary
        assert summary["output_verified"] and summary["children_remaining"] == 0, summary
        keys = re.findall(r"PORTWYN_KK_MSC_CACHE kind=air result=(?:hit|miss) key=(\w+)", proc.stderr)
        assert len(keys) == 3 and keys[0] == keys[1] != keys[2], keys
        if require_warm:
            assert proc.stderr.count("kind=air result=hit ") == 3, tag
            assert proc.stderr.count("PORTWYN_KK_SHADER_COMPILER path=msc ") == 3, tag
        hits = re.findall(r"PORTWYN_KK_MSC_CACHE_TIMING .*stage=5 .*reused=(\d+)", proc.stderr)
        assert hits == ["0", str(repeats), "0"], (tag, hits)
        assert proc.stderr.count("kind=record result=invalid") == invalid
        print(tag, summary["checked_words"], "words verified, reuse", hits)
        return keys[0]

    key = run("cold", 0)
    assert run("warm", 1) == key
    # Damage only A's reflection, preserving the disk and record checksums.
    path, raw, offset, packet = next(x for x in packets(out / "mesa") if x[3][48:80].hex() == key)
    struct.pack_into("<I", packet, 32, 129)
    change_packet(path, raw, offset, packet)
    run("repair", 0, invalid=1)
    run("repaired", 1)
    run("disabled", 0, disabled=True)

    # Normal mode computes the fallback key first. Vary the prefix length
    # before NIR to cover all four alignments when borrowing its bytes.
    env.update(PORTWYN_KK_MSC_COMPARE="0", PORTWYN_KK_PIPELINE_FUTURES="1")
    seen = set()
    for n in range(4):
        env.update(PORTWYN_KK_MSC_COMPILE_NONCE="a" * n, PORTWYN_KK_SHARE_KEY_NIR="0")
        reference = run(f"separate-{n}", 0)
        assert reference not in seen
        seen.add(reference)
        env["PORTWYN_KK_SHARE_KEY_NIR"] = "1"
        assert run(f"shared-{n}", 1, require_warm=True) == reference


if __name__ == "__main__":
    main()
