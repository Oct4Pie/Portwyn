#!/usr/bin/env python3
"""Without a usable converter, compiles fall back to Metal text and give the
right output. Strict mode fails them instead."""
import argparse
import os
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("driver", "fixtures", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    driver, fixtures, output = [x.resolve() for x in (args.driver, args.fixtures, args.output)]
    output.mkdir(parents=True, exist_ok=False)
    damaged = output / "damaged.dylib"
    damaged.write_text("not a library\n")
    command = [str(fixtures / "msc-buffer-address"), str(fixtures / "address-glsl450.spv")]
    base = {k: v for k, v in os.environ.items()
            if not k.startswith(("DYLD_", "VK_", "MESA_", "PORTWYN_"))}
    base.update(DYLD_LIBRARY_PATH=f"{driver}/lib:{driver}/loader/lib", DYLD_PRINT_LIBRARIES="1",
                VK_DRIVER_FILES=str(driver / "icd.d/kosmickrisp_mesa_icd.aarch64.json"),
                PORTWYN_KK_SHADER_COMPILER="msc", PORTWYN_KK_METAL_CACHE_DIR="0",
                MESA_SHADER_CACHE_DISABLE="true")
    for name, converter in (("missing", output / "missing.dylib"), ("damaged", damaged)):
        for strict in (False, True):
            result = subprocess.run(command, text=True, capture_output=True, timeout=60,
                                    env=dict(base, PORTWYN_KK_MSC_DYLIB=str(converter),
                                             PORTWYN_KK_MSC_COMPARE=str(int(strict))))
            tag = name + ("-strict" if strict else "")
            (output / (tag + ".log")).write_text(result.stdout + result.stderr)
            assert str(driver / "lib/libvulkan_kosmickrisp.dylib") in result.stderr, tag
            path = "failed" if strict else "msl"
            assert f"PORTWYN_KK_SHADER_COMPILER path={path} stages=1 reason=" in result.stderr, tag
            assert ("output_test=pass" in result.stdout) == (not strict), tag
            assert result.returncode > 0 if strict else result.returncode == 0, (tag, result.returncode)
    print("MSC_NO_CONVERTER_OK runs=4")


if __name__ == "__main__":
    main()
