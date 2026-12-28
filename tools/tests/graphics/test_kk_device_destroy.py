#!/usr/bin/env python3
"""A device can be destroyed while its compile workers are busy, and they stop
before the retire list they release objects through is gone."""
import subprocess

import kk_driver


def main():
    parser = kk_driver.arguments(__doc__)
    parser.add_argument("--rounds", type=int, default=40)
    args = parser.parse_args()
    program = kk_driver.prepare(args, "kk_device_destroy", {
        "vert": ("kk_occlusion_split.vert",), "frag": ("kk_occlusion_split.frag",)})
    shaders = [program.parent / "vert.spv", program.parent / "frag.spv"]
    settings = {"PORTWYN_KK_SHADER_COMPILER": "msc", "PORTWYN_KK_PIPELINE_FUTURES": "1"}
    kk_driver.run(args, "destroy", [program, args.rounds, *shaders], timeout=120,
                  MallocScribble="1", **settings)

    locks = program.parent / "kk_destroyed_locks.dylib"
    subprocess.run(["clang", "-O1", "-arch", "arm64", "-dynamiclib",
                    str(kk_driver.HERE / "kk_destroyed_locks.c"), "-o", str(locks)], check=True)
    kk_driver.run(args, "locks", [program, 3, *shaders], timeout=60,
                  DYLD_INSERT_LIBRARIES=str(locks), **settings)
    log = (program.parent / "locks.log").read_text(errors="replace")
    assert log.count("retire list destroyed") == 3, "the driver has no symbols to stop at"
    print(f"KK_DEVICE_DESTROY_OK rounds={args.rounds}")


if __name__ == "__main__":
    main()
